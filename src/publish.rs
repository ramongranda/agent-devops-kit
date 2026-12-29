use crate::{
    archive,
    config::{Connection, Result, ask},
    drafts, markdown,
};
use amk_vault::Secret;
use reqwest::{
    Client, Method,
    multipart::{Form, Part},
    redirect::Policy,
};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

const SERVICE: &str = "confluence";
pub(crate) const UNKNOWN: &str =
    "publication incomplete or uncertain, inspect the page and attachments before retrying";

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    target: Target,
    /// Markdown with optional fenced mermaid blocks. No raw HTML.
    markdown: String,
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Target {
    Create {
        space: String,
        title: String,
        parent: Option<u64>,
    },
    Append {
        page: u64,
        version: u64,
    },
    Replace {
        page: u64,
        version: u64,
    },
}
#[derive(Serialize, Deserialize)]
struct Draft {
    created: u64,
    proposal: Proposal,
    binding: Value,
}
struct Site {
    c: Connection,
    token: Secret,
}
struct Snapshot {
    binding: Value,
    existing: String,
    previous: String,
}

impl Site {
    fn connect() -> Result<Self> {
        let c = Connection::load(SERVICE)?.ok_or("configure Confluence first")?;
        let token = tokio::task::block_in_place(|| c.token(SERVICE))?;
        Ok(Self { c, token })
    }
    async fn snapshot(&self, target: &Target) -> Result<Snapshot> {
        let user = self
            .c
            .get(SERVICE, &self.token, "rest/api/user/current", &[])
            .await?;
        let account = user["userKey"]
            .as_str()
            .or_else(|| user["username"].as_str())
            .filter(|s| !s.is_empty())
            .ok_or("unknown account")?;
        let mut existing = String::new();
        let mut previous = String::new();
        let (space, title) = match target {
            Target::Create {
                space,
                title,
                parent,
            } => {
                if space.is_empty()
                    || space.len() > 128
                    || !space
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.~-".contains(&b))
                    || title.trim().is_empty()
                    || title.len() > 255
                    || title.chars().any(char::is_control)
                {
                    return Err("invalid title or space");
                }
                if let Some(id) = parent {
                    let v = self
                        .c
                        .get(
                            SERVICE,
                            &self.token,
                            &format!("rest/api/content/{id}"),
                            &[("expand", "space")],
                        )
                        .await?;
                    if v["space"]["key"] != *space || v["type"] != "page" {
                        return Err("invalid parent page");
                    }
                }
                (space.clone(), title.clone())
            }
            Target::Append { page, version } | Target::Replace { page, version } => {
                let expand = if matches!(target, Target::Append { .. }) {
                    "space,ancestors,version,body.storage,body.view"
                } else {
                    "space,ancestors,version,body.view"
                };
                let v = self
                    .c
                    .get(
                        SERVICE,
                        &self.token,
                        &format!("rest/api/content/{page}"),
                        &[("expand", expand)],
                    )
                    .await?;
                if v["type"] != "page"
                    || v["version"]["number"] != *version
                    || *version >= u32::MAX as u64
                {
                    return Err("page changed or invalid, refresh version");
                }
                let id = archive::capture(&self.c.base, &self.token, *page, &v).await?;
                if matches!(target, Target::Append { .. }) {
                    previous = archive::previous(&id).await?;
                    existing = v["body"]["storage"]["value"]
                        .as_str()
                        .ok_or("missing storage body")?
                        .into();
                }
                (
                    v["space"]["key"].as_str().ok_or("missing space")?.into(),
                    v["title"].as_str().ok_or("missing title")?.into(),
                )
            }
        };
        Ok(Snapshot {
            binding: json!({"host":self.c.base,"account":account,"space":space,"title":title,"target":target}),
            existing,
            previous,
        })
    }
    fn request(&self, method: Method, path: &str) -> Result<reqwest::RequestBuilder> {
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| "HTTP client unavailable")?;
        Ok(client
            .request(method, format!("{}/rest/api/content{path}", self.c.base))
            .bearer_auth(self.token.as_str()))
    }
}

async fn send(req: reqwest::RequestBuilder) -> Result<Value> {
    let response = req.send().await.map_err(|_| UNKNOWN)?;
    if !response.status().is_success() {
        return Err(UNKNOWN);
    }
    Connection::decode(response).await.map_err(|_| UNKNOWN)
}

impl Proposal {
    fn validate(&self) -> Result<()> {
        if self.markdown.trim().is_empty() || self.markdown.len() > 65536 {
            return Err("expected Markdown up to 64 KiB");
        }
        Ok(())
    }
    pub async fn run(self) -> Result<String> {
        crate::policy::require(SERVICE)?;
        self.validate()?;
        let binding = Site::connect()?.snapshot(&self.target).await?.binding;
        let doc = markdown::convert(&self.markdown, "preview")?;
        let draft = Draft {
            created: drafts::now()?,
            proposal: self,
            binding,
        };
        let id = drafts::save(SERVICE, &draft)?;
        Ok(json!({"profile":crate::profile::current(),"preview":draft.binding,"markdown_bytes":draft.proposal.markdown.len(),"png_count":doc.images.len(),"approval_id":id,"expires_seconds":drafts::TTL}).to_string())
    }
}

fn storage(text: &str) -> Value {
    json!({"storage":{"value":text,"representation":"storage"}})
}

pub async fn approve(id: &str) -> Result<()> {
    let draft: Draft = drafts::consume(SERVICE, id)?;
    drafts::fresh(draft.created)?;
    let p = draft.proposal;
    p.validate()?;
    let site = Site::connect()?;
    if site.c.base != draft.binding["host"] {
        return Err("host changed");
    }
    let doc = markdown::convert(&p.markdown, id)?;
    eprintln!(
        "Confluence publication {}",
        draft.binding.to_string().escape_debug()
    );
    if matches!(p.target, Target::Replace { .. }) {
        eprintln!("REPLACE entire page body, including existing macros")
    }
    for line in p.markdown.lines() {
        eprintln!("| {}", line.escape_debug())
    }
    eprintln!("PNG attachments: {}", doc.images.len());
    if ask("Type PUBLISH to approve:")? != "PUBLISH" {
        return Err("cancelled");
    }
    let snapshot = site.snapshot(&p.target).await?;
    if snapshot.binding != draft.binding {
        return Err("publication target changed");
    }
    drafts::fresh(draft.created)?;
    archive::root().await?;
    let md = if snapshot.previous.is_empty() {
        p.markdown
    } else {
        format!("{}\n\n{}", snapshot.previous, p.markdown)
    };
    let title = &snapshot.binding["title"];
    let _guard = crate::policy::permit(SERVICE)?;
    let (page, version) = match p.target {
        Target::Create { space, parent, .. } => {
            // A page ID is required before uploading any attachments.
            let initial = if doc.images.is_empty() {
                &doc.storage
            } else {
                "<p>Publishing diagrams…</p>"
            };
            let mut payload =
                json!({"type":"page","title":title,"space":{"key":space},"body":storage(initial)});
            if let Some(parent) = parent {
                payload["ancestors"] = json!([{"id":parent.to_string()}])
            }
            let v = send(site.request(Method::POST, "")?.json(&payload)).await?;
            let page = v["id"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or(UNKNOWN)?;
            eprintln!("Created page {page}");
            if doc.images.is_empty() {
                return archive::published(
                    &site.c,
                    &site.token,
                    page,
                    v["version"]["number"].as_u64().ok_or(UNKNOWN)?,
                    &md,
                )
                .await;
            }
            (page, v["version"]["number"].as_u64().ok_or(UNKNOWN)?)
        }
        Target::Append { page, version } | Target::Replace { page, version } => (page, version),
    };
    let next = version.checked_add(1).ok_or(UNKNOWN)?;
    for (name, bytes) in doc.images {
        let file = Part::bytes(bytes)
            .file_name(name.clone())
            .mime_str("image/png")
            .map_err(|_| "invalid PNG type")?;
        let req = site
            .request(Method::POST, &format!("/{page}/child/attachment"))?
            .header("X-Atlassian-Token", "nocheck")
            .multipart(Form::new().part("file", file));
        let v = send(req).await?;
        if v["results"][0]["title"] != name {
            return Err(UNKNOWN);
        }
    }
    let text = snapshot.existing + &doc.storage;
    let payload = json!({"type":"page","id":page.to_string(),"title":title,"version":{"number":next},"body":storage(&text)});
    let v = send(
        site.request(Method::PUT, &format!("/{page}"))?
            .json(&payload),
    )
    .await?;
    if v["version"]["number"] != next
        || v["id"].as_str().and_then(|s| s.parse::<u64>().ok()) != Some(page)
    {
        return Err(UNKNOWN);
    }
    archive::published(&site.c, &site.token, page, next, &md).await?;
    eprintln!("Published page {page} version {next}");
    Ok(())
}

pub async fn from_file(path: &str, args: &[String]) -> Result<String> {
    crate::policy::require(SERVICE)?;
    use std::io::Read;
    let target = match args {
        [action, space, title, rest @ ..] if action == "create" && rest.len() <= 1 => {
            Target::Create {
                space: space.clone(),
                title: title.clone(),
                parent: rest
                    .first()
                    .map(|n| n.parse())
                    .transpose()
                    .map_err(|_| "invalid parent ID")?,
            }
        }
        [action, page, version] if action == "append" || action == "replace" => {
            let page = page.parse().map_err(|_| "invalid page ID")?;
            let version = version.parse().map_err(|_| "invalid version")?;
            if action == "append" {
                Target::Append { page, version }
            } else {
                Target::Replace { page, version }
            }
        }
        _ => return Err("expected create SPACE TITLE [PARENT] or append|replace PAGE VERSION"),
    };
    let mut markdown = String::new();
    let file = std::fs::File::open(path).map_err(|_| "cannot open Markdown file")?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("expected a regular file");
    }
    file.take(65537)
        .read_to_string(&mut markdown)
        .map_err(|_| "expected UTF-8 Markdown up to 64 KiB")?;
    Proposal { target, markdown }.run().await
}

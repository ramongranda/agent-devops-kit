use crate::config::{Connection, Result, ask, directory};
use amk_vault::Secret;
use reqwest::{Client, Method, redirect::Policy};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, IsTerminal},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const TTL: u64 = 600;
const UNKNOWN: &str = "write outcome uncertain, inspect Jira before any retry";

struct Jira {
    c: Connection,
    token: Secret,
}
impl Jira {
    fn connect() -> Result<Self> {
        let c = Connection::load("jira")?.ok_or("configure Jira first")?;
        let token = tokio::task::block_in_place(|| c.token("jira"))?;
        Ok(Self { c, token })
    }
    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        self.c
            .get("jira", &self.token, &format!("rest/api/2/{path}"), query)
            .await
    }
    async fn transitions(&self, key: &str) -> Result<Vec<Value>> {
        let v = self.get(&format!("issue/{key}/transitions"), &[]).await?;
        Ok(v["transitions"].as_array().ok_or("invalid workflow response")?.iter()
            .map(|t|json!({"id":t["id"],"name":t["name"],"to":t["to"]["name"],"status_id":t["to"]["id"]})).collect())
    }
    async fn snapshot(&self, p: &Proposal) -> Result<Value> {
        let key = &p.issue;
        let user = self.get("myself", &[]).await?;
        let issue = self
            .get(
                &format!("issue/{key}"),
                &[("fields", "updated,summary,description,status")],
            )
            .await?;
        let f = &issue["fields"];
        if issue["key"] != *key
            || !f["updated"].is_string()
            || !issue["id"].is_string()
            || !user["name"].is_string()
        {
            return Err("cannot verify issue or user");
        }
        let (before, after) = match &p.change {
            Change::Edit {
                summary,
                description,
            } => {
                let mut old = json!({});
                let new = fields(summary, description);
                for k in new.as_object().unwrap().keys() {
                    old[k] = f.get(k).ok_or("field unavailable")?.clone();
                }
                if old == new {
                    return Err("no changes");
                }
                (old, new)
            }
            Change::Comment { body } => (Value::Null, json!({"comment":body})),
            Change::Transition { id } => {
                let t = self
                    .transitions(key)
                    .await?
                    .into_iter()
                    .find(|t| t["id"] == *id && t["status_id"].is_string())
                    .ok_or("transition unavailable")?;
                (f["status"]["name"].clone(), t)
            }
        };
        Ok(
            json!({"host":self.c.base,"user":user["name"],"issue":key,"id":issue["id"],"updated":f["updated"],"before":before,"after":after}),
        )
    }
}

fn valid_key(key: &str) -> Result<()> {
    if key.len() > 64
        || !regex::Regex::new(r"^[A-Z][A-Z0-9_]*-[1-9][0-9]*$")
            .unwrap()
            .is_match(key)
    {
        return Err("expected issue key like APP-42");
    }
    Ok(())
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Search {
    jql: String,
    start: Option<u32>,
    limit: Option<u8>,
}
impl Search {
    pub async fn run(self) -> Result<String> {
        let start = self.start.unwrap_or(0);
        let limit = self.limit.unwrap_or(10);
        if !(1..=25).contains(&limit) || self.jql.trim().is_empty() || self.jql.len() > 2048 {
            return Err("expected JQL up to 2048 bytes and limit 1..25");
        }
        let j = Jira::connect()?;
        let v = j
            .get(
                "search",
                &[
                    ("jql", &self.jql),
                    ("startAt", &start.to_string()),
                    ("maxResults", &limit.to_string()),
                    ("fields", "summary,status,assignee"),
                ],
            )
            .await?;
        let issues:Vec<_>=v["issues"].as_array().ok_or("invalid search response")?.iter().take(limit.into()).map(|i|{
            let f=&i["fields"];
            let summary:String=f["summary"].as_str().unwrap_or("").chars().take(180).collect();
            json!({"key":i["key"],"summary":summary,"status":f["status"]["name"],"assignee":f["assignee"]["displayName"]})
        }).collect();
        let total = v["total"].as_u64().ok_or("missing total")?;
        let next = u64::from(start) + issues.len() as u64;
        Ok(json!({"issues":issues,"total":total,"next_start":(!issues.is_empty()&&next<total).then_some(next)}).to_string())
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Issue {
    issue: String,
}
impl Issue {
    pub async fn run(self) -> Result<String> {
        valid_key(&self.issue)?;
        Ok(json!(Jira::connect()?.transitions(&self.issue).await?).to_string())
    }
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    issue: String,
    change: Change,
}
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Change {
    Edit {
        summary: Option<String>,
        description: Option<String>,
    },
    Comment {
        body: String,
    },
    Transition {
        id: String,
    },
}

fn fields(summary: &Option<String>, description: &Option<String>) -> Value {
    let mut f = json!({});
    if let Some(s) = summary {
        f["summary"] = json!(s)
    }
    if let Some(d) = description {
        f["description"] = json!(d)
    }
    f
}
fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "invalid clock")?
        .as_secs())
}
#[derive(Serialize, Deserialize)]
struct Draft {
    created: u64,
    proposal: Proposal,
    binding: Value,
}

fn binding(snapshot: &Value) -> Value {
    json!([
        snapshot["host"],
        snapshot["user"],
        snapshot["id"],
        snapshot["updated"]
    ])
}

impl Proposal {
    fn validate(&self) -> Result<()> {
        valid_key(&self.issue)?;
        let valid = match &self.change {
            Change::Edit {
                summary,
                description,
            } => {
                (summary.is_some() || description.is_some())
                    && summary.as_ref().is_none_or(|s| {
                        !s.trim().is_empty() && s.len() <= 255 && !s.chars().any(char::is_control)
                    })
                    && description.as_ref().is_none_or(|d| d.len() <= 16000)
            }
            Change::Comment { body } => !body.trim().is_empty() && body.len() <= 16000,
            Change::Transition { id } => {
                !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())
            }
        };
        if !valid {
            return Err("invalid or empty Jira change");
        }
        Ok(())
    }

    pub async fn run(self) -> Result<String> {
        self.validate()?;
        let snapshot = Jira::connect()?.snapshot(&self).await?;
        let dir = directory()?.join("jira-drafts");
        fs::create_dir_all(&dir).map_err(|_| "draft directory unavailable")?;
        for entry in fs::read_dir(&dir)
            .map_err(|_| "cannot list drafts")?
            .flatten()
        {
            if valid_id(&entry.file_name().to_string_lossy())
                && entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|m| m.elapsed().ok())
                    .is_some_and(|age| age.as_secs() >= TTL)
            {
                let _ = fs::remove_file(entry.path());
            }
        }
        let mut file = tempfile::Builder::new()
            .prefix("jira-")
            .rand_bytes(24)
            .tempfile_in(&dir)
            .map_err(|_| "cannot create draft")?;
        let draft = Draft {
            created: now()?,
            proposal: self,
            binding: binding(&snapshot),
        };
        serde_json::to_writer(&mut file, &draft).map_err(|_| "cannot write draft")?;
        let (_, path) = file.keep().map_err(|_| "cannot keep draft")?;
        let id = path.file_name().unwrap().to_string_lossy();
        Ok(json!({"preview":snapshot,"expires_seconds":TTL,"approval_id":id}).to_string())
    }
}

fn fresh(created: u64) -> Result<()> {
    if now()?.checked_sub(created).is_some_and(|age| age < TTL) {
        Ok(())
    } else {
        Err("draft expired")
    }
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix("jira-")
        .is_some_and(|s| s.len() == 24 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

pub async fn approve(id: &str) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err("interactive terminal required");
    }
    if !valid_id(id) {
        return Err("invalid draft ID");
    }
    let path = directory()?.join("jira-drafts").join(id);
    let bytes = fs::read(&path).map_err(|_| "draft missing or consumed")?;
    // Only one reviewer can successfully consume the file. Cancellation also consumes it.
    fs::remove_file(path).map_err(|_| "cannot consume draft")?;
    let draft: Draft = serde_json::from_slice(&bytes).map_err(|_| "invalid draft")?;
    fresh(draft.created)?;
    let p = draft.proposal;
    p.validate()?;
    let j = Jira::connect()?;
    if draft.binding[0] != j.c.base {
        return Err("Jira host changed");
    }
    let preview = j.snapshot(&p).await?;
    if binding(&preview) != draft.binding {
        return Err("issue or account changed");
    }
    eprintln!("Jira change (untrusted issue text)");
    for key in ["host", "user", "issue", "before", "after"] {
        let text = preview[key].to_string();
        eprintln!("{key} = {}", text.escape_debug());
    }
    if ask(&format!("Type {} to approve:", p.issue))? != p.issue {
        return Err("cancelled");
    }
    if j.snapshot(&p).await? != preview {
        return Err("issue or account changed");
    }
    fresh(draft.created)?;
    j.apply(&p, &preview).await?;
    eprintln!("Jira change verified");
    Ok(())
}

impl Jira {
    async fn apply(&self, p: &Proposal, preview: &Value) -> Result<()> {
        let path = format!("issue/{}", p.issue);
        let (method, suffix, body, status) = match &p.change {
            Change::Edit {
                summary,
                description,
            } => (
                Method::PUT,
                "",
                json!({"fields":fields(summary,description)}),
                204,
            ),
            Change::Comment { body } => (Method::POST, "/comment", json!({"body":body}), 201),
            Change::Transition { id } => (
                Method::POST,
                "/transitions",
                json!({"transition":{"id":id}}),
                204,
            ),
        };
        let response = Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| "client unavailable")?
            .request(method, format!("{}/rest/api/2/{path}{suffix}", self.c.base))
            .bearer_auth(self.token.as_str())
            .json(&body)
            .send()
            .await
            .map_err(|_| UNKNOWN)?;
        if response.status().is_client_error() {
            return Err("Jira rejected change, check permissions and workflow fields");
        }
        if response.status().as_u16() != status {
            return Err(UNKNOWN);
        }
        if let Change::Comment { body } = &p.change {
            let created = Connection::decode(response).await.map_err(|_| UNKNOWN)?;
            if created["body"] != *body || !created["id"].is_string() {
                return Err(UNKNOWN);
            }
        } else {
            let updated = self
                .get(&path, &[("fields", "status,summary,description")])
                .await
                .map_err(|_| UNKNOWN)?;
            let f = &updated["fields"];
            let verified = match &p.change {
                Change::Edit { .. } => body["fields"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .all(|(k, v)| f.get(k) == Some(v)),
                Change::Transition { .. } => f["status"]["id"] == preview["after"]["status_id"],
                _ => false,
            };
            if !verified || updated["id"] != preview["id"] {
                return Err(UNKNOWN);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restrict_changes() {
        for key in ["../ABC-1", "A-1?", "A-0", "A-1/comment"] {
            assert!(valid_key(key).is_err())
        }
        let parse = |change: Value| {
            serde_json::from_value::<Proposal>(json!({"issue":"ABC-1","change":change}))
        };
        assert!(parse(json!({"action":"edit","priority":"high"})).is_err());
        assert!(
            parse(json!({"action":"comment","body":" "}))
                .unwrap()
                .validate()
                .is_err()
        );
        assert!(parse(json!({"action":"edit"})).unwrap().validate().is_err());
        assert!(
            parse(json!({"action":"transition","id":"31"}))
                .unwrap()
                .validate()
                .is_ok()
        );
    }
    #[test]
    fn expiry() {
        assert!(fresh(now().unwrap() - TTL).is_err());
        assert!(fresh(now().unwrap() + 1000).is_err());
    }
}

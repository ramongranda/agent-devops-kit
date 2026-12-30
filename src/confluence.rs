use crate::config::{Connection, Result};
use ego_tree::iter::Edge;
use rmcp::schemars;
use scraper::{Html, Node};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Search {
    cql: String,
    #[serde(default)]
    start: u32,
    /// 1 to 25, default 10.
    limit: Option<u8>,
}

async fn get(path: &str, query: &[(&str, &str)]) -> Result<Value> {
    let c = Connection::load("confluence")?.ok_or("configure Confluence first")?;
    let token = tokio::task::block_in_place(|| c.token("confluence"))?;
    c.get("confluence", &token, path, query).await
}

fn short(text: &str) -> String {
    text.chars().take(160).collect()
}

impl Search {
    pub(crate) fn space(key: &str, start: u32) -> Self {
        Self {
            cql: format!("type=page AND space=\"{key}\" ORDER BY lastmodified DESC"),
            start,
            limit: Some(5),
        }
    }
    pub async fn run(self) -> Result<String> {
        let limit = self.limit.unwrap_or(10);
        if self.cql.trim().is_empty() || self.cql.len() > 2048 || !(1..=25).contains(&limit) {
            return Err("expected CQL up to 2048 bytes and limit 1..25");
        }
        let v = get(
            "rest/api/content/search",
            &[
                ("cql", &self.cql),
                ("start", &self.start.to_string()),
                ("limit", &limit.to_string()),
                ("expand", "space,version"),
            ],
        )
        .await?;
        let results = v["results"]
            .as_array()
            .ok_or("invalid Confluence search response")?;
        let items:Vec<_>=results.iter().take(limit.into()).map(|r|json!({
            "id":r["id"],"type":r["type"],"space":r["space"]["key"],
            "title":short(r["title"].as_str().unwrap_or("")),"version":r["version"]["number"]
        })).collect();
        let more = results.len() > items.len()
            || v["_links"]["next"].as_str().is_some_and(|s| !s.is_empty());
        let next = (more && !items.is_empty())
            .then(|| self.start.checked_add(items.len() as u32))
            .flatten();
        Ok(json!({"results":items,"next_start":next}).to_string())
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Page {
    #[serde(flatten)]
    options: crate::cache::Options,
    page: u64,
    /// Omit for the outline. Section 0 is the introduction.
    section: Option<usize>,
    /// Required for section reads and continuation. Use the version from the outline.
    version: Option<u64>,
    /// next_start from the same outline or section.
    #[serde(default)]
    start: usize,
    /// Section size in characters, default 2000, maximum 6000.
    chars: Option<usize>,
}

#[derive(Default)]
struct Section {
    level: u8,
    title: String,
    text: String,
}

fn split(html: &str) -> Vec<Section> {
    let doc = Html::parse_fragment(html);
    let mut sections = Vec::new();
    let mut current = Section::default();
    let mut heading = false;
    let mut skipped = None;
    let mut pre = false;
    for edge in doc.tree.root().traverse() {
        let (node, open) = match edge {
            Edge::Open(n) => (n, true),
            Edge::Close(n) => (n, false),
        };
        if let Some(id) = skipped {
            if !open && id == node.id() {
                skipped = None
            }
            continue;
        }
        let out = if heading {
            &mut current.title
        } else {
            &mut current.text
        };
        match node.value() {
            Node::Element(el) => {
                let tag = el.name();
                if open
                    && (matches!(
                        tag,
                        "script"
                            | "style"
                            | "template"
                            | "iframe"
                            | "noscript"
                            | "svg"
                            | "object"
                            | "nav"
                    ) || el.attr("hidden").is_some()
                        || el.attr("aria-hidden") == Some("true"))
                {
                    skipped = Some(node.id());
                    continue;
                }
                match tag {
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        if open {
                            sections.push(current);
                            current = Section {
                                level: tag.as_bytes()[1] - b'0',
                                ..Default::default()
                            };
                        }
                        heading = open;
                    }
                    "br" if open => out.push('\n'),
                    "td" | "th" if !open => out.push('\t'),
                    "p" | "div" | "li" | "tr" | "blockquote" | "pre" | "section" => {
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n')
                        }
                        if tag == "pre" {
                            pre = open
                        }
                        if tag == "li" && open {
                            out.push_str("- ")
                        }
                    }
                    _ => (),
                }
            }
            Node::Text(t) if open => {
                if pre {
                    out.push_str(t)
                } else {
                    for ch in t.chars() {
                        if !ch.is_whitespace() {
                            out.push(ch)
                        } else if !out.is_empty() && !out.ends_with(char::is_whitespace) {
                            out.push(' ')
                        }
                    }
                }
            }
            _ => (),
        }
    }
    sections.push(current);
    sections
}

pub async fn fetch_page(
    c: &Connection,
    token: &str,
    page: u64,
    max_age: Option<u64>,
) -> Result<(Value, String, Option<u64>)> {
    if page == 0 {
        return Err("expected positive page ID");
    }
    let page_id = page.to_string();
    let path = format!("rest/api/content/{page}");
    let slot = crate::cache::Slot::new(c, "confluence", token, &path);
    if let Some((cached, age)) = slot.get(max_age.unwrap_or(60)) {
        // Always recheck access, page version and hierarchy. A move can leave
        // the page version unchanged. Never reuse a body after a failed check.
        let response = c
            .get(
                "confluence",
                token,
                &path,
                &[("expand", "version,space,ancestors")],
            )
            .await;
        let mut v = match response {
            Ok(v) => v,
            Err(e) => {
                slot.remove();
                return Err(e);
            }
        };
        if v["id"].as_str() == Some(page_id.as_str())
            && v["version"]["number"].as_u64().is_some()
            && v["version"]["number"] == cached["version"]
        {
            v["body"] = json!({"view":{"value":cached["html"]}});
            let id = crate::archive::capture(&c.base, token, page, &v).await?;
            return Ok((v, id, Some(age)));
        }
        slot.remove();
    }
    let v = c
        .get(
            "confluence",
            token,
            &path,
            &[("expand", "version,body.view,space,ancestors")],
        )
        .await?;
    if v["id"].as_str() != Some(page_id.as_str()) {
        return Err("unexpected Confluence page");
    }
    let id = crate::archive::capture(&c.base, token, page, &v).await?;
    if let Some(html) = v["body"]["view"]["value"].as_str() {
        slot.put(
            &json!({"version":v["version"]["number"],"html":html}),
            token,
        );
    }
    Ok((v, id, None))
}

impl Page {
    pub async fn run(self) -> Result<String> {
        self.options.validate()?;
        if self.page == 0 || !(1..=6000).contains(&self.chars.unwrap_or(2000)) {
            return Err("expected positive page ID and chars 1..6000");
        }
        if (self.start > 0 || self.section.is_some()) && self.version.is_none() {
            return Err("supply the outline version");
        }
        let c = Connection::load("confluence")?.ok_or("configure Confluence first")?;
        let token = tokio::task::block_in_place(|| c.token("confluence"))?;
        let (v, id, age) = fetch_page(&c, &token, self.page, self.options.max_age_seconds).await?;
        let mut result = self.render(&v)?;
        result["amk"] = json!(id);
        Ok(self.options.reply(result, age))
    }
    fn render(&self, v: &Value) -> Result<Value> {
        let version = v["version"]["number"]
            .as_u64()
            .ok_or("missing page version")?;
        if self.version.is_some_and(|n| n != version) {
            return Err("page changed, reload outline");
        }
        let html = v["body"]["view"]["value"]
            .as_str()
            .ok_or("missing rendered content")?;
        let sections = split(html);
        let mut result = json!({"page":self.page,"title":short(v["title"].as_str().unwrap_or("")),"version":version});
        let next = if let Some(index) = self.section {
            let s = sections.get(index).ok_or("unknown section")?;
            let text = s.text.trim_end();
            let mut chars = text.chars().skip(self.start);
            let part: String = chars.by_ref().take(self.chars.unwrap_or(2000)).collect();
            if part.is_empty() && self.start != 0 {
                return Err("invalid section offset");
            }
            result["section"] = json!(index);
            result["heading"] = json!(short(&s.title));
            result["text"] = json!(part);
            chars.next().map(|_| self.start + part.chars().count())
        } else {
            if self.start >= sections.len() {
                return Err("invalid outline offset");
            }
            let end = (self.start + 25).min(sections.len());
            let outline:Vec<_>=sections[self.start..end].iter().enumerate().map(|(i,s)|json!({
                "section":self.start+i,"level":s.level,"heading":short(&s.title),"chars":s.text.trim_end().chars().count()
            })).collect();
            result["outline"] = json!(outline);
            (end < sections.len()).then_some(end)
        };
        result["next_start"] = json!(next);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn headings_and_hidden_content() {
        let v = split(
            "<p>Intro</p><h2>A &amp; B</h2><p>x <b>y</b></p><script>hidden</script><div hidden><h1>hidden</h1></div><h3>A &amp; B</h3><pre>a\n  b</pre>",
        );
        assert_eq!(v.len(), 3);
        assert_eq!(v[1].title, "A & B");
        assert_eq!(v[1].text.trim(), "x y");
        assert_eq!(v[2].text.trim(), "a\n  b");
    }
    #[test]
    fn unicode_and_stale_version() {
        let mut page = Page {
            options: Default::default(),
            page: 7,
            section: Some(0),
            start: 0,
            version: Some(4),
            chars: Some(2),
        };
        let v = json!({"version":{"number":4},"body":{"view":{"value":"á🦀Z"}}});
        let first = page.render(&v).unwrap();
        assert_eq!(first["text"], "á🦀");
        assert_eq!(first["next_start"], 2);
        page.start = 2;
        assert_eq!(page.render(&v).unwrap()["text"], "Z");
        page.version = Some(3);
        assert!(page.render(&v).is_err());
    }
}

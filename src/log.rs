use crate::config::{Connection, Result};
use regex::Regex;
use rmcp::schemars;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{LazyLock, Mutex},
};

// Accept only raw offsets issued by Jenkins for this build in this MCP process.
// Arbitrary mid-line offsets could bypass whole-line secret filtering.
#[derive(PartialEq)]
struct Cursor(String, String, u64, u64);
static CURSORS: Mutex<VecDeque<Cursor>> = Mutex::new(VecDeque::new());

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct Search {
    job: String,
    build: u64,
    /// Jenkins next_start from the preceding response. Defaults to zero.
    #[serde(default)]
    start: u64,
    #[serde(flatten)]
    options: Filter,
}

#[derive(Default, serde::Deserialize, schemars::JsonSchema)]
pub struct Filter {
    /// Optional literal ASCII case-insensitive substring.
    contains: Option<String>,
    /// Number of distinct matches to skip in this chunk.
    #[serde(default)]
    skip: usize,
    /// Include the preceding and following line for each first occurrence.
    #[serde(default)]
    context: bool,
}

static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").unwrap());
static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)authorization|bearer\s+|basic\s+[a-z0-9+/]{8}|password|passwd|secret|token|api[_-]?key|cookie|private key|gh[pousr]_|github_pat_|AKIA[A-Z0-9]{16}|https?://[^/\s]+@|[a-z0-9_+/=-]{40,}"
).unwrap()
});

enum Omission {
    Sensitive,
    Long,
}
fn clean(line: &str, token: &str) -> (String, Option<Omission>) {
    if line.len() > 8192 {
        return ("[long line omitted]".into(), Some(Omission::Long));
    }
    let stripped = ANSI.replace_all(line, "");
    let plain: String = stripped.chars().filter(|c| !c.is_control()).collect();
    if plain.contains(token) || SENSITIVE.is_match(&plain) {
        return ("[redacted]".into(), Some(Omission::Sensitive));
    }
    (plain, None)
}

fn excerpt(plain: &str) -> String {
    if plain.len() > 240 {
        format!("{}…", &plain[..plain.floor_char_boundary(237)])
    } else {
        plain.to_owned()
    }
}

impl Filter {
    pub fn validate(&self) -> Result<()> {
        if self
            .contains
            .as_ref()
            .is_some_and(|s| s.trim().is_empty() || s.len() > 128)
        {
            return Err("filter must contain 1 to 128 bytes");
        }
        Ok(())
    }
}
impl Search {
    pub async fn run(self) -> Result<String> {
        self.options.validate()?;
        let c = Connection::load("jenkins")?.ok_or("configure Jenkins first")?;
        if self.job.len() > 1024 {
            return Err("job path too long");
        }
        let cursor = |offset| Cursor(c.base.clone(), self.job.clone(), self.build, offset);
        if self.start != 0
            && !CURSORS
                .lock()
                .map_err(|_| "cursor unavailable")?
                .contains(&cursor(self.start))
        {
            return Err("unknown log offset, restart at zero");
        }
        let token = tokio::task::block_in_place(|| c.token("jenkins"))?;
        let chunk = agent_devops_kit::progressive_log(
            &c.base, &c.user, &token, &self.job, self.build, self.start,
        )
        .await?;
        if chunk.more && chunk.next != self.start {
            let mut offsets = CURSORS.lock().map_err(|_| "cursor unavailable")?;
            if offsets.len() >= 128 {
                offsets.pop_front();
            }
            offsets.push_back(cursor(chunk.next));
        }
        let mut result = self.options.summary(&chunk.text, &token, false);
        result["start"] = json!(self.start);
        result["next_start"] = json!(chunk.next);
        result["more_data"] = json!(chunk.more);
        Ok(result.to_string())
    }
}
impl Filter {
    pub fn summary(&self, text: &str, token: &str, actions: bool) -> Value {
        static TIME: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z ").unwrap()
        });
        let filter = self.contains.as_ref().map(|s| s.to_ascii_lowercase());
        let mut seen = HashMap::new();
        let mut groups = Vec::<Value>::new();
        let mut counts = [0usize; 6];
        let mut lines = text
            .lines()
            .map(|s| {
                clean(
                    if actions {
                        TIME.find(s).map_or(s, |m| &s[m.end()..])
                    } else {
                        s
                    },
                    token,
                )
            })
            .peekable();
        let mut previous = None;
        let mut scanned = 0;
        let mut truncated = false;
        let mut redacted = 0;
        let mut oversized = 0;
        while let Some((line, omitted)) = lines.next() {
            scanned += 1;
            if let Some(reason) = omitted {
                match reason {
                    Omission::Sensitive => redacted += 1,
                    Omission::Long => oversized += 1,
                }
                previous = self.context.then_some(line);
                continue;
            }
            let lower = line.to_ascii_lowercase();
            let matches = filter.as_ref().map_or_else(
                || {
                    ["error", "fail", "exception", "fatal", "panic"]
                        .iter()
                        .any(|k| lower.contains(k))
                },
                |s| lower.contains(s),
            );
            if matches {
                let id = seen.len();
                if id >= 4096 && !seen.contains_key(&line) {
                    truncated = true;
                    break;
                }
                let index = *seen.entry(line.clone()).or_insert(id);
                if let Some(slot) = index.checked_sub(self.skip).filter(|i| *i < 6) {
                    counts[slot] += 1;
                    if counts[slot] == 1 {
                        let mut item = json!({"line":scanned,"text":excerpt(&line)});
                        if self.context {
                            item["before"] = json!(previous);
                            item["after"] = json!(lines.peek().map(|(s, _)| excerpt(s)));
                        }
                        groups.push(item);
                    }
                }
            }
            previous = self.context.then(|| excerpt(&line));
        }
        for (item, count) in groups.iter_mut().zip(counts) {
            item["count"] = json!(count)
        }
        let next = self.skip.saturating_add(groups.len());
        let mut result = json!({"scanned":scanned,"groups":groups,"truncated":truncated,
            "next_skip":(next<seen.len()).then_some(next)});
        if redacted > 0 {
            result["redacted_lines"] = json!(redacted);
        }
        if oversized > 0 {
            result["oversized_lines"] = json!(oversized);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn search() -> Filter {
        Filter {
            contains: None,
            skip: 0,
            context: true,
        }
    }
    #[test]
    fn filter_before_context() {
        let result = search().summary(
            "password=hidden\n\x1b[31mERROR build\x1b[0m\nabc123\nERROR build",
            "abc123",
            false,
        );
        assert_eq!(
            result["groups"][0],
            json!({"line":2,"text":"ERROR build","before":"[redacted]","after":"[redacted]","count":2})
        );
    }
    #[test]
    fn omissions_are_not_matches() {
        let mut q = search();
        q.contains = Some("redacted".into());
        let text = format!("password=x\n{}\n[redacted]\nsecret=x", "x".repeat(8193));
        let result = q.summary(&text, "dummy", false);
        assert_eq!(result["oversized_lines"], 1);
        assert_eq!(result["redacted_lines"], 2);
        assert_eq!(
            result["groups"],
            json!([{"line":3,"text":"[redacted]","before":"[long line omitted]","after":"[redacted]","count":1}])
        );
    }
    #[test]
    fn pages() {
        let text = (0..8).map(|i| format!("Warning {i}\n")).collect::<String>();
        let mut q = search();
        q.contains = Some("warn".into());
        assert_eq!(q.summary(&text, "dummy", false)["next_skip"], 6);
        q.skip = 6;
        let v = q.summary(&text, "dummy", false);
        assert_eq!(v["groups"][0]["line"], 7);
        assert!(v["next_skip"].is_null());
    }
}

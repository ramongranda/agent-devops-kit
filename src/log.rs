use crate::cache::Slot;
use crate::config::{Connection, Result};
use regex::Regex;
use rmcp::schemars;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{LazyLock, Mutex},
};

const PAGE: usize = 6;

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
    /// Reuse filtered groups on subsequent pages for 0-60 seconds (default 30). Zero disables caching.
    max_age_seconds: Option<u64>,
    /// Include the preceding and following line for each first occurrence.
    #[serde(default)]
    context: bool,
}

static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").unwrap());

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
    if plain.contains(token) || crate::sensitive::contains(&plain) {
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
        if self.max_age_seconds.is_some_and(|n| n > 60) {
            return Err("max_age_seconds must be 0..60");
        }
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
    pub fn first(job: String, build: u64) -> Self {
        Self {
            job,
            build,
            start: 0,
            options: Filter::default(),
        }
    }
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
        let slot = self.options.slot(
            &c,
            "jenkins",
            &token,
            json!([self.job, self.build, self.start]),
        );
        if let Some(page) = self.options.cached(&slot) {
            return Ok(page);
        }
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
        Ok(self.options.finish(&slot, result, &token))
    }
}
impl Filter {
    pub fn slot(&self, c: &Connection, service: &str, token: &str, resource: Value) -> Slot {
        let key = json!(["log", resource, self.contains, self.context]);
        Slot::new(c, service, token, &key.to_string())
    }

    pub fn cached(&self, slot: &Slot) -> Option<String> {
        // Always invalidate before refreshing, including on an upstream error.
        let age = if self.skip == 0 {
            0
        } else {
            self.max_age_seconds.unwrap_or(30)
        };
        let (mut summary, seconds) = slot.get(age)?;
        summary["age_seconds"] = json!(seconds);
        Some(self.page(summary).to_string())
    }

    pub fn finish(&self, slot: &Slot, summary: Value, token: &str) -> String {
        if self.max_age_seconds != Some(0)
            && summary["groups"].as_array().is_some_and(|g| g.len() > PAGE)
        {
            slot.put(&summary, token);
        }
        self.page(summary).to_string()
    }

    fn page(&self, mut summary: Value) -> Value {
        let groups = summary["groups"].as_array_mut().expect("grouped log");
        let total = groups.len();
        let start = self.skip.min(total);
        let end = (start + PAGE).min(total);
        groups.truncate(end);
        groups.drain(..start);
        summary["next_skip"] = json!((end < total).then_some(end));
        summary
    }
    pub fn summary(&self, text: &str, token: &str, actions: bool) -> Value {
        static TIME: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z ").unwrap()
        });
        let filter = self.contains.as_ref().map(|s| s.to_ascii_lowercase());
        let mut seen = HashMap::new();
        let mut groups = Vec::<Value>::new();
        let mut counts = Vec::<usize>::new();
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
                if index == groups.len() {
                    counts.push(1);
                    let mut item = json!({"line":scanned,"text":excerpt(&line)});
                    if self.context {
                        item["before"] = json!(previous);
                        item["after"] = json!(lines.peek().map(|(s, _)| excerpt(s)));
                    }
                    groups.push(item);
                } else {
                    counts[index] += 1;
                }
            }
            previous = self.context.then(|| excerpt(&line));
        }
        for (item, count) in groups.iter_mut().zip(counts) {
            item["count"] = json!(count)
        }
        let mut result = json!({"scanned":scanned,"groups":groups,"truncated":truncated});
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
            max_age_seconds: None,
            context: true,
        }
    }
    #[test]
    fn preserves_ci_diagnostics_without_exposing_credentials() {
        let sha = "0123456789abcdef".repeat(4);
        let path = "/home/runner/work/agent-devops-kit/agent-devops-kit/src/main.rs";
        let message = format!(
            "SyntaxError: unexpected token '}}' in {path} at commit {}",
            &sha[..40]
        );
        let text = format!(
            "Authorization: Bearer hidden\n{message}\nERROR password=x at {path}\n{message}\nERROR GITHUB_SHA={sha}"
        );
        for actions in [false, true] {
            let result = search().summary(&text, "fixture", actions);
            assert_eq!(result["redacted_lines"], 2);
            assert_eq!(
                result["groups"][0],
                json!({"line":2,"text":message,"before":"[redacted]","after":"[redacted]","count":2})
            );
            assert_eq!(
                result["groups"][1]["text"],
                format!("ERROR GITHUB_SHA={sha}")
            );
        }
        assert_eq!(clean(&message, &sha[..40]).0, "[redacted]");
        for line in [
            format!("ERROR {sha}"),
            format!("ERROR opaque={sha}"),
            format!("ERROR token={sha}"),
            format!("ERROR /home/runner/{}", "Z".repeat(40)),
            format!("ERROR commit {sha} {}", "X".repeat(48)),
            "ERROR unexpected token '}' xoxb-example".into(),
            "ERROR unexpected token '}' eyJabc.abc.def".into(),
            format!("ERROR {path} {}", "Z".repeat(40)),
            format!("ERROR commit {sha} ghp_example"),
            format!("ERROR key={sha}"),
            format!("ERROR {sha} password=x"),
            "ERROR unexpected token=bad".into(),
            "ERROR unexpected token: } ACCESS_TOKEN=hidden".into(),
            "ERROR unexpected token '}' bearer hidden".into(),
            "ERROR to\x1b[31mken=bad".into(),
            "ERROR https://user:pass@example.org".into(),
            "ERROR glpat-example".into(),
        ] {
            assert_eq!(clean(&line, "fixture").0, "[redacted]");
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
    fn bounds_and_large_offsets() {
        let mut f = search();
        f.max_age_seconds = Some(61);
        assert!(f.validate().is_err());
        f.max_age_seconds = Some(60);
        f.validate().unwrap();
        f.skip = usize::MAX;
        let page = f.page(f.summary("ERROR test", "dummy", false));
        assert_eq!(page["groups"], json!([]));
        assert!(page["next_skip"].is_null());
    }
    #[test]
    fn pages() {
        let text = (0..8).map(|i| format!("Warning {i}\n")).collect::<String>();
        let mut q = search();
        q.contains = Some("warn".into());
        assert_eq!(q.page(q.summary(&text, "dummy", false))["next_skip"], 6);
        q.skip = 6;
        let v = q.page(q.summary(&text, "dummy", false));
        assert_eq!(v["groups"][0]["line"], 7);
        assert!(v["next_skip"].is_null());
    }
}

//! Per-profile metadata only. Never persist free-form client input or response text.
use crate::{
    config::{Result, SERVICES},
    profile,
};
use chrono::{DateTime, Utc};
use rmcp::model::{CallToolRequestParam, CallToolResult};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime},
};

const CURRENT: &str = "audit.jsonl";
const PREVIOUS: &str = "audit.previous.jsonl";
const MAX: u64 = 1024 * 1024;
const IO: &str = "audit unavailable";
const USAGE: &str = "audit [--json] [--summary] [--limit 1..500] [--service NAME] [--agent NAME]";
const TOOLS: &[&str] = &[
    "devops_diagnose",
    "devops_project",
    "devops_read",
    "preview_log",
    "jenkins_log",
    "jira_metadata",
    "jira_search",
    "jira_preview",
    "jira_transitions",
    "confluence_search",
    "confluence_page",
    "confluence_preview",
    "github_jobs",
    "github_log",
    "github_runs",
    "sonar_metrics",
    "sonar_issues",
    "sonar_files",
];
const AGENTS: &[&str] = &["codex", "copilot", "opencode", "other", "cli"];

fn client(name: &str) -> &'static str {
    if name.len() > 64 {
        return "other";
    }
    match name.to_ascii_lowercase().as_str() {
        "codex" | "codex_cli_rs" | "codex-cli" | "codex-mcp-client" | "codex_mcp_client"
        | "codex app server" => "codex",
        "copilot" | "copilot-cli" | "github copilot" | "github copilot cli" | "github-copilot"
        | "github-copilot-cli" => "copilot",
        "opencode" | "opencode-ai" | "opencode-cli" => "opencode",
        _ => "other",
    }
}

fn service(input: &str) -> &'static str {
    SERVICES
        .iter()
        .copied()
        .find(|&s| s == input)
        .unwrap_or("local")
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Event {
    at: DateTime<Utc>,
    profile: String,
    agent: String,
    service: String,
    operation: String,
    result: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    estimated_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    estimated_output_tokens: Option<u64>,
}

// Count compact JSON bytes without allocating a second copy of the arguments.
#[derive(Default)]
struct Count(u64);
impl Write for Count {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len() as u64;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub struct Call {
    agent: &'static str,
    service: &'static str,
    operation: &'static str,
    input: u64,
}

impl Call {
    pub fn start(name: &str, request: &CallToolRequestParam) -> Self {
        let operation = TOOLS
            .iter()
            .copied()
            .find(|&t| t == request.name.as_ref())
            .unwrap_or("unknown");
        let target = if operation == "devops_diagnose"
            && request
                .arguments
                .as_ref()
                .and_then(|a| a.get("jira_draft"))
                .is_some_and(|v| v.is_object())
        {
            "jira"
        } else if operation == "devops_project" {
            match request
                .arguments
                .as_ref()
                .and_then(|a| a.get("view"))
                .and_then(|v| v.as_str())
            {
                Some("issues") => "jira",
                Some("pages") => "confluence",
                _ => "local",
            }
        } else if operation == "devops_read" {
            request
                .arguments
                .as_ref()
                .and_then(|a| a.get("request"))
                .and_then(|v| v.get("service"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
        } else {
            operation.split('_').next().unwrap_or("")
        };
        let mut bytes = Count::default();
        if let Some(args) = &request.arguments {
            let _ = serde_json::to_writer(&mut bytes, args);
        }
        Self {
            agent: client(name),
            service: service(target),
            operation,
            input: bytes.0.div_ceil(4),
        }
    }
    pub fn finish(self, response: &std::result::Result<CallToolResult, rmcp::ErrorData>) {
        let (status, size) = match response {
            Ok(result) => {
                let text = || {
                    result
                        .content
                        .iter()
                        .filter_map(|c| c.as_text())
                        .map(|t| t.text.as_str())
                };
                let status = if result.is_error == Some(true) {
                    outcome(text().next().unwrap_or(""))
                } else {
                    "ok"
                };
                (status, text().map(|t| t.len() as u64).sum::<u64>())
            }
            Err(e) => ("error", e.message.len() as u64),
        };
        record(
            self.agent,
            self.service,
            self.operation,
            status,
            Some((self.input, size.div_ceil(4))),
        )
    }
}

fn outcome(error: &str) -> &'static str {
    match error {
        crate::policy::DENIED => "denied",
        "cancelled" => "cancelled",
        crate::jira::UNKNOWN | crate::publish::UNKNOWN => "uncertain",
        crate::archive::AFTER_WRITE => "published_archive_failed",
        _ => "error",
    }
}

pub fn diagnostic(target: &str, ok: bool) {
    record(
        "cli",
        service(target),
        "doctor",
        if ok { "ok" } else { "error" },
        None,
    )
}

pub fn cli<T>(operation: &'static str, target: &str, result: Result<T>) -> Result<T> {
    let status = match &result {
        Ok(_) => "ok",
        Err(e) => outcome(e),
    };
    record("cli", service(target), operation, status, None);
    result
}

fn record(
    agent: &'static str,
    service: &'static str,
    operation: &'static str,
    result: &'static str,
    tokens: Option<(u64, u64)>,
) {
    let event = Event {
        at: SystemTime::now().into(),
        profile: profile::current().into(),
        agent: agent.into(),
        service: service.into(),
        operation: operation.into(),
        result: result.into(),
        estimated_input_tokens: tokens.map(|p| p.0),
        estimated_output_tokens: tokens.map(|p| p.1),
    };
    if profile::directory()
        .and_then(|d| append(&d, &event, MAX))
        .is_err()
    {
        eprintln!("Warning: audit event could not be saved");
    }
}

fn size(path: &Path) -> Result<u64> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => Ok(meta.len()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        _ => Err(IO),
    }
}

fn open(path: &Path, append: bool) -> Result<File> {
    size(path)?;
    let mut options = OpenOptions::new();
    options
        .create(true)
        .write(true)
        .append(append)
        .read(true)
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map_err(|_| IO)
}

// Drop the file before admitting the next thread to the OS lock.
struct AuditLock {
    _file: File,
    _local: MutexGuard<'static, ()>,
}

fn lock(dir: &Path) -> Result<AuditLock> {
    // Threads in one MCP server should not compete for the inter-process lock.
    static LOCAL: Mutex<()> = Mutex::new(());
    let local = LOCAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let file = open(&dir.join("audit.lock"), false)?;
    let start = Instant::now();
    loop {
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => {
                return Ok(AuditLock {
                    _file: file,
                    _local: local,
                });
            }
            Err(e)
                if e.raw_os_error() == fs2::lock_contended_error().raw_os_error()
                    && start.elapsed() < Duration::from_secs(1) =>
            {
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(_) => return Err(IO),
        }
    }
}

fn append(dir: &Path, event: &Event, limit: u64) -> Result<()> {
    let mut line = serde_json::to_vec(event).map_err(|_| IO)?;
    line.push(b'\n');
    fs::create_dir_all(dir).map_err(|_| IO)?;
    let _guard = lock(dir)?;
    let path = dir.join(CURRENT);
    let len = size(&path)?;
    if len > 0 && len.saturating_add(line.len() as u64) > limit {
        let old = dir.join(PREVIOUS);
        size(&old)?;
        fs::rename(&path, old).map_err(|_| IO)?;
    }
    open(&path, true)?.write_all(&line).map_err(|_| IO)
}

#[derive(Default)]
struct Filter<'a> {
    limit: usize,
    agent: Option<&'a str>,
    service: Option<&'a str>,
    json: bool,
    summary: bool,
}
impl<'a> Filter<'a> {
    fn parse(args: &'a [String]) -> Result<Self> {
        let mut f = Self {
            limit: 20,
            ..Self::default()
        };
        let mut iter = args.iter().map(String::as_str);
        while let Some(flag) = iter.next() {
            match flag {
                "--json" => f.json = true,
                "--summary" => f.summary = true,
                "--limit" => {
                    f.limit = iter
                        .next()
                        .and_then(|n| n.parse().ok())
                        .filter(|n| (1..=500).contains(n))
                        .ok_or(USAGE)?
                }
                "--agent" => {
                    f.agent = Some(iter.next().filter(|v| AGENTS.contains(v)).ok_or(USAGE)?)
                }
                "--service" => {
                    f.service = Some(
                        iter.next()
                            .filter(|v| *v == "local" || SERVICES.contains(v))
                            .ok_or(USAGE)?,
                    )
                }
                _ => return Err(USAGE),
            }
        }
        Ok(f)
    }
}

fn recent(dir: &Path, profile: &str, filter: &Filter<'_>) -> Result<Vec<Event>> {
    let mut events = vec![];
    if !dir.try_exists().map_err(|_| IO)? {
        return Ok(events);
    }
    let _guard = lock(dir)?;
    for name in [CURRENT, PREVIOUS] {
        let path = dir.join(name);
        if size(&path)? == 0 {
            continue;
        }
        let mut data = vec![];
        File::open(path)
            .map_err(|_| IO)?
            .take(MAX + 1)
            .read_to_end(&mut data)
            .map_err(|_| IO)?;
        if data.len() as u64 > MAX {
            return Err(IO);
        }
        for line in data.split(|b| *b == b'\n').rev().filter(|s| !s.is_empty()) {
            let e: Event = serde_json::from_slice(line).map_err(|_| "invalid audit record")?;
            if e.profile != profile
                || filter.service.is_some_and(|s| s != e.service)
                || filter.agent.is_some_and(|a| a != e.agent)
            {
                continue;
            }
            events.push(e);
            if events.len() >= filter.limit {
                return Ok(events);
            }
        }
    }
    Ok(events)
}

pub fn run(args: &[String]) -> Result<()> {
    let f = Filter::parse(args)?;
    let events = recent(&profile::directory()?, profile::current(), &f)?;
    if f.summary {
        let mut input = 0u64;
        let mut output = 0u64;
        let mut ok = 0;
        let mut denied = 0;
        for e in &events {
            input = input.saturating_add(e.estimated_input_tokens.unwrap_or(0));
            output = output.saturating_add(e.estimated_output_tokens.unwrap_or(0));
            ok += usize::from(e.result == "ok");
            denied += usize::from(e.result == "denied");
        }
        let count = events.len();
        if f.json {
            println!(
                "{}",
                serde_json::json!({"profile":profile::current(),"events":count,"ok":ok,"denied":denied,"estimated_input_tokens":input,"estimated_output_tokens":output})
            );
        } else {
            println!(
                "{} events={count} ok={ok} denied={denied} ~tokens(in/out)={input}/{output}",
                profile::current()
            );
        }
        return Ok(());
    }
    if f.json {
        println!("{}", serde_json::to_string(&events).map_err(|_| IO)?);
    } else {
        println!("UTC profile agent service operation result ~tokens(in/out)");
        for e in events {
            let tokens = match (e.estimated_input_tokens, e.estimated_output_tokens) {
                (Some(i), Some(o)) => format!("{i}/{o}"),
                _ => "-".into(),
            };
            println!(
                "{} {} {} {} {} {} {}",
                e.at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                e.profile,
                e.agent.escape_debug(),
                e.service.escape_debug(),
                e.operation.escape_debug(),
                e.result.escape_debug(),
                tokens
            )
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Event {
        Event {
            at: SystemTime::now().into(),
            profile: "dev".into(),
            agent: "codex".into(),
            operation: "jira_search".into(),
            service: "jira".into(),
            result: "ok".into(),
            estimated_input_tokens: Some(4),
            estimated_output_tokens: Some(8),
        }
    }
    #[test]
    fn bounded_rotation_and_filtering() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let mut event = sample();
        for agent in ["other", "codex", "copilot"] {
            event.agent = agent.into();
            append(path, &event, 1).unwrap();
        }
        let mut f = Filter::parse(&[]).unwrap();
        let events = recent(path, "dev", &f).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].agent, "copilot");
        f.agent = Some("codex");
        assert_eq!(recent(path, "dev", &f).unwrap().len(), 1);
        assert!(recent(path, "prod", &f).unwrap().is_empty());
        assert!(Filter::parse(&["--limit".into(), "501".into()]).is_err());
    }
    #[test]
    fn only_known_metadata() {
        let tools = crate::Kit::tool_router().list_all();
        assert_eq!(tools.len(), TOOLS.len());
        assert!(tools.iter().all(|tool| TOOLS.contains(&tool.name.as_ref())));
        assert_eq!(client("GitHub Copilot"), "copilot");
        assert_eq!(client("OpenCode"), "opencode");
        assert_eq!(client("codex-secret"), "other");
        assert_eq!(outcome(crate::jira::UNKNOWN), "uncertain");
        let req: CallToolRequestParam =
            serde_json::from_str(r#"{"name":"exposed-input","arguments":{"service":"input"}}"#)
                .unwrap();
        let call = Call::start("sensitive-name", &req);
        assert_eq!(
            (call.agent, call.service, call.operation),
            ("other", "local", "unknown")
        );
    }
    #[test]
    fn concurrent_writers() {
        let dir = tempfile::tempdir().unwrap();
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..25 {
                        append(dir.path(), &sample(), MAX).unwrap();
                    }
                });
            }
        });
        let f = Filter {
            limit: 100,
            ..Default::default()
        };
        assert_eq!(recent(dir.path(), "dev", &f).unwrap().len(), 100);
    }
    #[cfg(unix)]
    #[test]
    fn refuses_link() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("unrelated");
        fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, dir.path().join(CURRENT)).unwrap();
        assert!(append(dir.path(), &sample(), MAX).is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "keep");
    }
}

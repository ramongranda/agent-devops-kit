//! Shared AMK failure memory. Only fingerprints, timestamps and local resolutions persist.
use crate::{
    archive,
    config::{self, Connection, Result},
    profile,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, io::IsTerminal, path::Path};

const ERROR: &str = "diagnostic history unavailable or externally modified";
const LIMIT: usize = 32;
pub fn enabled() -> bool {
    std::env::var_os("ADK_DIAGNOSTIC_HISTORY").is_none_or(|v| v != "0")
}

pub(crate) fn digest(value: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(value))[..24].to_owned()
}

pub(crate) fn fingerprint(
    profile: &str,
    c: &Connection,
    service: &str,
    resource: &Value,
    e: &Value,
) -> Option<(String, String)> {
    let (signal, run) = match service {
        "jenkins" | "github" => {
            let (status, n) = if service == "jenkins" {
                (&e["result"], e["build"].as_u64()?)
            } else {
                (&e["conclusion"], e["run"].as_u64()?)
            };
            let mut messages: Vec<_> = e["errors"]
                .as_array()?
                .iter()
                .filter_map(|g| g["text"].as_str())
                .filter(|s| !s.is_empty())
                .collect();
            if messages.is_empty() {
                return None;
            }
            messages.sort_unstable();
            (json!([status, messages]), json!(n))
        }
        "sonar" if e["status"] == "ERROR" => {
            let mut metrics: Vec<_> = e["failed"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .collect();
            if metrics.is_empty() {
                return None;
            }
            metrics.sort_unstable();
            (json!(metrics), json!(e["sha"].as_str()?))
        }
        _ => return None,
    };
    let scope = json!([
        profile,
        c.base,
        c.user,
        service,
        resource,
        e["branch"],
        signal
    ]);
    let id = format!("{service}-{}", digest(scope.to_string()));
    let occurrence = digest(json!([id, run]).to_string());
    Some((id, occurrence))
}

fn valid_hash(s: &str) -> bool {
    s.len() == 24
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn path(root: &Path, profile: &str, id: &str) -> Result<std::path::PathBuf> {
    if !id
        .split_once('-')
        .is_some_and(|(s, h)| matches!(s, "jenkins" | "github" | "sonar") && valid_hash(h))
    {
        return Err("invalid diagnosis ID");
    }
    archive::checked(
        root,
        &format!("Projects/Agent DevOps Kit/Diagnostics/{profile}/{id}.md"),
    )
}
fn safe(text: &str) -> bool {
    !text.trim().is_empty()
        && text.len() <= 480
        && !text.chars().any(char::is_control)
        && !crate::sensitive::contains(text)
}
#[derive(Default)]
struct Note {
    events: Vec<(DateTime<Utc>, String)>,
    solution: String,
}
impl Note {
    fn render(&self, id: &str) -> String {
        let mut body = format!(
            "# Diagnóstico {id}\n\n## Solución confirmada\n\n{}\n\n## Apariciones UTC\n\n",
            self.solution
        );
        for (at, key) in &self.events {
            body.push_str(&format!("- {} {key}\n", at.to_rfc3339()));
        }
        format!("{body}\n<!-- adk-v1 {} -->\n", digest(&body))
    }
    fn parse(raw: &str, id: &str) -> Result<Self> {
        let (_, rest) = raw.split_once("## Solución confirmada\n\n").ok_or(ERROR)?;
        let (solution, events) = rest.split_once("\n\n## Apariciones UTC\n\n").ok_or(ERROR)?;
        if !solution.is_empty() && !safe(solution) {
            return Err(ERROR);
        }
        let mut note = Self {
            solution: solution.into(),
            ..Default::default()
        };
        for line in events.lines().take_while(|s| s.starts_with("- ")) {
            let (at, key) = line[2..].split_once(' ').ok_or(ERROR)?;
            if !valid_hash(key) || note.events.len() >= LIMIT {
                return Err(ERROR);
            }
            note.events
                .push((at.parse().map_err(|_| ERROR)?, key.into()));
        }
        if note.events.is_empty() || note.render(id) != raw {
            return Err(ERROR);
        }
        Ok(note)
    }
    fn observe(&mut self, occurrence: String) -> bool {
        if self.events.iter().any(|(_, key)| key == &occurrence) {
            return false;
        }
        self.events.insert(0, (Utc::now(), occurrence));
        self.events.truncate(LIMIT);
        true
    }
}

fn load(target: &Path, id: &str) -> Result<Option<Note>> {
    match target.symlink_metadata() {
        Ok(m) if m.is_file() && m.len() <= 8192 => {
            Note::parse(&fs::read_to_string(target).map_err(|_| ERROR)?, id).map(Some)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(ERROR),
    }
}
fn save(target: &Path, id: &str, prior: Option<&str>, note: &Note) -> Result<()> {
    let file = archive::stage(target, note.render(id).as_bytes())?;
    if let Some(old) = prior {
        if fs::read_to_string(target).map_err(|_| ERROR)? != old {
            return Err(ERROR);
        }
        file.persist(target).map_err(|_| ERROR)?;
    } else {
        file.persist_noclobber(target).map_err(|_| ERROR)?;
    }
    Ok(())
}
fn update(root: &Path, profile: &str, id: &str, occurrence: String) -> Result<Value> {
    let target = path(root, profile, id)?;
    let old = load(&target, id)?;
    let prior = old.as_ref().map(|n| n.render(id));
    let mut note = old.unwrap_or_default();
    if note.observe(occurrence) {
        save(&target, id, prior.as_deref(), &note)?;
    }
    let mut result = json!({"id":id,"occurrences":note.events.len()});
    if !note.solution.is_empty() {
        result["solution"] = json!(note.solution);
    }
    Ok(result)
}
pub async fn record(report: &mut Value, resources: &Value, evidence: &Value) {
    let profile = profile::current();
    for service in ["jenkins", "github", "sonar"] {
        let e = &evidence[service];
        if e.is_null() {
            continue;
        }
        let Ok(Some(c)) = Connection::load(service) else {
            continue;
        };
        let Some((id, run)) = fingerprint(profile, &c, service, &resources[service], e) else {
            continue;
        };
        let result = async {
            let root = archive::root().await?;
            let _guard = archive::LOCK.lock().await;
            let _file = archive::lock_file(root)?;
            update(root, profile, &id, run)
        }
        .await;
        report["history"][service] = result.unwrap_or_else(|_| json!({"unavailable":true}));
    }
}

pub async fn resolve(id: &str) -> Result<()> {
    if !enabled() {
        return Err("diagnostic history disabled");
    }
    if !std::io::stdin().is_terminal() {
        return Err("use a private terminal");
    }
    let root = archive::root().await?;
    let target = path(root, profile::current(), id)?;
    let mut note = load(&target, id)?.ok_or("unknown diagnosis")?;
    let prior = note.render(id);
    eprintln!(
        "Profile {} | {id} | occurrences {}",
        profile::current(),
        note.events.len()
    );
    if !note.solution.is_empty() {
        eprintln!("Previous solution: {}", note.solution);
    }
    let solution = config::ask("Verified solution (no secrets, '-' clears):")?;
    let service = id.split_once('-').ok_or(ERROR)?.0;
    let c = Connection::load(service)?.ok_or("service disabled")?;
    let token = c.token(service)?;
    if !safe(&solution) || solution.contains(&*token) {
        return Err("expected 1-480 bytes without sensitive data");
    }
    if config::ask("Type yes to share in AMK:")? != "yes" {
        return Err("cancelled");
    }
    let _file = archive::lock_file(root)?;
    note.solution = if solution == "-" {
        String::new()
    } else {
        solution
    };
    save(&target, id, Some(&prior), &note)?;
    println!("AMK updated");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separate_scopes_and_deduplicate_executions() {
        let c = Connection {
            base: "https://ci.example".into(),
            user: "ci".into(),
        };
        let mut data = json!({"result":"FAILURE","build":4,"branch":"main","errors":[{"text":"ERROR compile","count":1}]});
        let key = |profile: &str, job: &str, v: &Value| {
            fingerprint(profile, &c, "jenkins", &json!(job), v).unwrap()
        };
        let first = key("dev", "app", &data);
        data["errors"][0]["count"] = json!(4);
        assert_eq!(first, key("dev", "app", &data));
        data["build"] = json!(5);
        let next = key("dev", "app", &data);
        assert_eq!(first.0, next.0);
        assert_ne!(first.1, next.1);
        assert_ne!(first.0, key("other", "app", &data).0);
        assert_ne!(first.0, key("dev", "other", &data).0);
        data["branch"] = json!("release");
        assert_ne!(first.0, key("dev", "app", &data).0);
        assert!(
            fingerprint(
                "dev",
                &c,
                "jenkins",
                &json!("app"),
                &json!({"build":3,"result":"SUCCESS"})
            )
            .is_none()
        );
    }

    #[test]
    fn bounded_and_preserves_user_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let id = format!("jenkins-{}", digest("id"));
        let target = path(tmp.path(), "default", &id).unwrap();
        for n in 0..35 {
            update(tmp.path(), "default", &id, digest(n.to_string())).unwrap();
        }
        let raw = fs::read_to_string(&target).unwrap();
        let note = Note::parse(&raw, &id).unwrap();
        assert_eq!(note.events.len(), LIMIT);
        assert_eq!(note.events[0].1, digest("34"));
        let changed = format!("{raw}manual edit");
        fs::write(&target, &changed).unwrap();
        assert!(save(&target, &id, Some(&raw), &note).is_err());
        assert!(update(tmp.path(), "default", &id, digest("new")).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), changed);
        assert!(path(tmp.path(), "default", "jenkins-../a").is_err());
        assert!(safe(
            "Revert commit 0123456789abcdef0123456789abcdef01234567"
        ));
        assert!(safe(
            "Fix unexpected token in /home/runner/work/agent-devops-kit/agent-devops-kit/src/main.rs"
        ));
        assert!(!safe("Fix unexpected token in config with token=bad"));
        assert!(!safe("password=bad"));
        assert!(!safe("first\nsecond"));
    }
}

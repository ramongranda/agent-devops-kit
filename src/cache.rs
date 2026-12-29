//! Bounded per-process reads. Nothing from the upstream payload is written to a cache file.
use crate::{
    config::{Connection, Result},
    profile,
};
use rmcp::schemars;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    fs,
    io::Write,
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

const MAX_AGE: u64 = 60;
const MAX_ENTRIES: usize = 32;
const MAX_BYTES: usize = 4 * 1024 * 1024;
type Key = [u8; 32];

#[derive(Default, Deserialize, schemars::JsonSchema)]
pub struct Options {
    /// Accept up to 60 seconds of cached data. 0 forces a fresh read and returns an etag.
    pub max_age_seconds: Option<u64>,
    /// Previous etag for this same request. Returns just unchanged=true if identical.
    pub if_none_match: Option<String>,
}

impl Options {
    pub fn validate(&self) -> Result<()> {
        if self.max_age_seconds.is_some_and(|s| s > MAX_AGE) {
            return Err("max_age_seconds must be 0..60");
        }
        if self
            .if_none_match
            .as_deref()
            .is_some_and(|t| t.len() != 24 || !t.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("invalid etag");
        }
        Ok(())
    }

    pub fn reply(&self, mut value: Value, age: Option<u64>) -> String {
        if self.max_age_seconds.is_none() && self.if_none_match.is_none() {
            return value.to_string();
        }
        // Hash only the visible result, never the token-dependent memory key.
        let tag = format!("{:x}", Sha256::digest(value.to_string()))[..24].to_owned();
        if self.if_none_match.as_ref() == Some(&tag) {
            value = json!({"unchanged":true});
        } else {
            value["etag"] = json!(tag)
        }
        if let Some(seconds) = age {
            value["age_seconds"] = json!(seconds)
        }
        value.to_string()
    }
}

fn contains_token(value: &Value, token: &str) -> bool {
    match value {
        Value::String(s) => s.contains(token),
        Value::Array(values) => values.iter().any(|v| contains_token(v, token)),
        Value::Object(values) => values
            .iter()
            .any(|(key, v)| key.contains(token) || contains_token(v, token)),
        _ => false,
    }
}

struct Entry {
    key: Key,
    at: Instant,
    data: String,
}
static ENTRIES: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

pub struct Slot {
    key: Key,
    start: Instant,
    enabled: bool,
}
impl Slot {
    pub fn new(c: &Connection, service: &str, token: &str, resource: &str) -> Self {
        let mut hash = Sha256::new();
        for part in [
            profile::current(),
            service,
            &c.base,
            &c.user,
            resource,
            token,
        ] {
            hash.update(part.len().to_le_bytes());
            hash.update(part.as_bytes());
        }
        let mut enabled = true;
        if service == "jira" {
            match generation() {
                Ok(bytes) => hash.update(bytes),
                Err(_) => enabled = false,
            }
        }
        Self {
            key: hash.finalize().into(),
            start: Instant::now(),
            enabled,
        }
    }

    pub fn get(&self, seconds: u64) -> Option<(Value, u64)> {
        if !self.enabled {
            return None;
        }
        let mut entries = ENTRIES.lock().ok()?;
        entries.retain(|e| e.at.elapsed() < Duration::from_secs(MAX_AGE));
        let index = entries.iter().position(|e| e.key == self.key)?;
        let item = entries.remove(index)?;
        let elapsed = item.at.elapsed();
        if elapsed >= Duration::from_secs(seconds) {
            return None;
        }
        let data = serde_json::from_str(&item.data).ok()?;
        entries.push_back(item);
        Some((data, elapsed.as_secs()))
    }

    pub fn remove(&self) {
        if let Ok(mut entries) = ENTRIES.lock() {
            entries.retain(|e| e.key != self.key)
        }
    }

    pub fn put(&self, value: &Value, token: &str) {
        if !self.enabled {
            return;
        }
        if contains_token(value, token) {
            return;
        }
        let data = value.to_string();
        if data.len() > 1024 * 1024 {
            return;
        }
        let Ok(mut entries) = ENTRIES.lock() else {
            return;
        };
        if entries
            .iter()
            .any(|e| e.key == self.key && e.at > self.start)
        {
            return;
        }
        entries.retain(|e| e.key != self.key && e.at.elapsed() < Duration::from_secs(MAX_AGE));
        let mut size = data.len() + entries.iter().map(|e| e.data.len()).sum::<usize>();
        while entries.len() >= MAX_ENTRIES || size > MAX_BYTES {
            if let Some(old) = entries.pop_front() {
                size -= old.data.len()
            } else {
                return;
            }
        }
        entries.push_back(Entry {
            key: self.key,
            at: self.start,
            data,
        });
    }
}

// Jira approval runs in a separate CLI process. A generation change invalidates
// earlier snapshots in all clients of this profile, including uncertain writes.
fn generation() -> Result<Vec<u8>> {
    let path = profile::directory()?.join("jira-cache-generation");
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() && meta.len() <= 32 => {
            fs::read(path).map_err(|_| "cache marker unavailable")
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        _ => Err("invalid cache marker"),
    }
}

pub fn invalidate_jira() {
    let save = || -> std::io::Result<()> {
        let dir = profile::directory().map_err(std::io::Error::other)?;
        let mut file = tempfile::NamedTempFile::new_in(&dir)?;
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(std::io::Error::other)?;
        write!(file, "{}", now.as_nanos())?;
        file.persist(dir.join("jira-cache-generation"))?;
        Ok(())
    };
    if save().is_err() {
        eprintln!("Warning: refresh cached Jira reads with max_age_seconds=0")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_result_tags_and_bounded_age() {
        let mut options = Options {
            max_age_seconds: Some(0),
            ..Default::default()
        };
        let content = json!({"key":"abc","value":2});
        let first: Value = serde_json::from_str(&options.reply(content.clone(), None)).unwrap();
        options.if_none_match = Some(first["etag"].as_str().unwrap().to_owned());
        options.validate().unwrap();
        assert_eq!(options.reply(content, None), r#"{"unchanged":true}"#);
        assert!(options.reply(json!({"value":3}), None).contains("etag"));
        options.max_age_seconds = Some(61);
        assert!(options.validate().is_err());
    }
    #[test]
    fn stale_and_forced_entries_are_evicted() {
        let slot = Slot {
            key: [7; 32],
            start: Instant::now() - Duration::from_secs(5),
            enabled: true,
        };
        slot.put(&json!({"id":1}), "redacted");
        assert!(slot.get(10).is_some());
        assert!(slot.get(3).is_none());
        assert!(slot.get(10).is_none());
        slot.put(&json!({"id":1}), "redacted");
        assert!(slot.get(0).is_none());
        slot.put(&json!({"text":"redacted"}), "redacted");
        assert!(slot.get(10).is_none());
    }
}

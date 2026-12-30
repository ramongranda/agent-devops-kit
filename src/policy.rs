//! Local per-profile write controls. The MCP interface cannot edit policy.
use crate::{config::Result, profile};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    fs::{self, File},
    io::ErrorKind,
    path::Path,
};

const INVALID: &str = "invalid policy.json, writes blocked";
pub(crate) const DENIED: &str = "read-only profile policy blocks this operation";
const BUSY: &str = "profile policy busy, retry after the current operation";
const USAGE: &str = "policy show | policy set read-only|approval [jira|confluence]";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Mode {
    #[default]
    ReadOnly,
    Approval,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::Approval => "approval",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    jira: Mode,
    confluence: Mode,
}

impl fmt::Display for Policy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "jira={} confluence={}",
            self.jira.label(),
            self.confluence.label()
        )
    }
}

impl Policy {
    fn read(dir: &Path) -> Result<Self> {
        let path = dir.join("policy.json");
        match path.symlink_metadata() {
            Ok(meta) if meta.is_file() && meta.len() <= 1024 => {
                let bytes = fs::read(path).map_err(|_| INVALID)?;
                serde_json::from_slice(&bytes).map_err(|_| INVALID)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            _ => Err(INVALID),
        }
    }

    fn require(self, service: &str) -> Result<()> {
        match service {
            "jira" if self.jira == Mode::Approval => Ok(()),
            "confluence" if self.confluence == Mode::Approval => Ok(()),
            _ => Err(DENIED),
        }
    }
}

pub fn current() -> Result<Policy> {
    Policy::read(&profile::directory()?)
}

pub fn require(service: &str) -> Result<()> {
    current()?.require(service)
}

fn lock(dir: &Path, exclusive: bool) -> Result<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("policy.lock"))
        .map_err(|_| "cannot open policy lock")?;
    if exclusive {
        fs2::FileExt::try_lock_exclusive(&file)
    } else {
        fs2::FileExt::try_lock_shared(&file)
    }
    .map_err(|_| BUSY)?;
    Ok(file)
}

// A setter cannot race draft creation, consumption or a publication with several requests.
// No lock is held while a human reviews a draft.
pub fn permit(service: &str) -> Result<File> {
    let dir = profile::directory()?;
    Policy::read(&dir)?.require(service)?;
    let guard = lock(&dir, false)?;
    Policy::read(&dir)?.require(service)?;
    Ok(guard)
}

pub fn exclusive_jira_create() -> Result<File> {
    let dir = profile::directory()?;
    let guard = lock(&dir, true)?;
    Policy::read(&dir)?.require("jira")?;
    Ok(guard)
}

fn set(dir: &Path, mode: Mode, service: Option<&str>) -> Result<Policy> {
    if !matches!(service, None | Some("jira" | "confluence")) {
        return Err(USAGE);
    }
    let error = "cannot save profile policy";
    fs::create_dir_all(dir).map_err(|_| error)?;
    let _guard = lock(dir, true)?;
    let mut policy = if service.is_none() {
        Policy::default()
    } else {
        Policy::read(dir)?
    };
    match service {
        None => {
            policy.jira = mode;
            policy.confluence = mode;
        }
        Some("jira") => policy.jira = mode,
        Some("confluence") => policy.confluence = mode,
        _ => return Err(USAGE),
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| error)?;
    serde_json::to_writer(&mut tmp, &policy).map_err(|_| error)?;
    tmp.as_file().sync_all().map_err(|_| error)?;
    tmp.persist(dir.join("policy.json")).map_err(|_| error)?;
    Ok(policy)
}

pub fn run(args: &[String]) -> Result<()> {
    let policy = match args {
        [] => current()?,
        [cmd] if cmd == "show" => current()?,
        [cmd, mode, rest @ ..] if cmd == "set" && rest.len() <= 1 => {
            let mode = match mode.as_str() {
                "read-only" => Mode::ReadOnly,
                "approval" => Mode::Approval,
                _ => return Err(USAGE),
            };
            set(
                &profile::directory()?,
                mode,
                rest.first().map(String::as_str),
            )?
        }
        _ => return Err(USAGE),
    };
    println!("Profile {} {policy}", profile::current());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_invalid_and_partial_policies_deny_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        for service in ["jira", "confluence", "jenkins"] {
            assert_eq!(Policy::read(path).unwrap().require(service), Err(DENIED));
        }
        for content in [
            "",
            r#"{"jira":"approval"}"#,
            r#"{"jira":"approval","confluence":"write"}"#,
            r#"{"jira":"approval","confluence":"approval","other":true}"#,
        ] {
            fs::write(path.join("policy.json"), content).unwrap();
            assert_eq!(Policy::read(path), Err(INVALID));
            assert_eq!(set(path, Mode::Approval, Some("jira")), Err(INVALID));
        }
        assert_eq!(set(path, Mode::ReadOnly, None).unwrap(), Policy::default());
    }

    #[test]
    fn independent_modes_and_busy_policy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let policy = set(path, Mode::Approval, Some("jira")).unwrap();
        assert_eq!(policy.require("jira"), Ok(()));
        assert_eq!(policy.require("confluence"), Err(DENIED));
        let guard = lock(path, false).unwrap();
        assert_eq!(set(path, Mode::ReadOnly, None), Err(BUSY));
        assert_eq!(Policy::read(path).unwrap(), policy);
        drop(guard);
        set(path, Mode::Approval, Some("confluence")).unwrap();
        let policy = set(path, Mode::ReadOnly, Some("jira")).unwrap();
        assert_eq!(policy.require("jira"), Err(DENIED));
        assert_eq!(policy.require("confluence"), Ok(()));
        assert_eq!(policy.require("other"), Err(DENIED));
    }
}

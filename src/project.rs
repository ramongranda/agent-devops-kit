//! Local resource aliases, independent of credentials and write policies.
mod discovery;
use crate::{
    config::{Connection, Result},
    profile,
    read::segment,
};
pub(crate) use discovery::discover;
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Write},
    path::Path,
};

const USAGE: &str = "project discover NAME | list | show NAME | remove NAME | set NAME [--github OWNER/REPO] [--branch BRANCH] [--jenkins JOB] [--jira KEY] [--confluence SPACE] [--sonar KEY]";
const INVALID: &str = "invalid project mapping";
const IO: &str = "project configuration unavailable";
type Catalog = BTreeMap<String, Mapping>;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Mapping {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jenkins: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sonar: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jira: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    confluence: Option<String>,
}
fn name(value: &str) -> Result<()> {
    profile::validate(value).map_err(|_|"invalid project name, use 1-32 lowercase letters, digits, _ or - starting with a letter")
}

impl Mapping {
    fn parse(args: &[String]) -> Result<Self> {
        let mut map = Self::default();
        for pair in args.chunks(2) {
            let [flag, value] = pair else {
                return Err(USAGE);
            };
            let field = match flag.as_str() {
                "--jenkins" => &mut map.jenkins,
                "--github" => &mut map.github,
                "--branch" => &mut map.branch,
                "--sonar" => &mut map.sonar,
                "--jira" => &mut map.jira,
                "--confluence" => &mut map.confluence,
                _ => return Err(USAGE),
            };
            if field.replace(value.clone()).is_some() {
                return Err("duplicate project option");
            }
        }
        map.validate()?;
        Ok(map)
    }
    fn validate(&self) -> Result<()> {
        if self.jenkins.is_none()
            && self.github.is_none()
            && self.sonar.is_none()
            && self.jira.is_none()
            && self.confluence.is_none()
        {
            return Err(INVALID);
        }
        for value in [
            &self.jenkins,
            &self.github,
            &self.branch,
            &self.sonar,
            &self.jira,
            &self.confluence,
        ]
        .into_iter()
        .flatten()
        {
            if value.trim() != value
                || value.is_empty()
                || value.len() > 1024
                || value.chars().any(char::is_control)
                || value.contains("://")
                || value.starts_with("--")
            {
                return Err(INVALID);
            }
        }
        if let Some(repo) = &self.github {
            let (owner, repo) = repo.split_once('/').ok_or(INVALID)?;
            segment(owner)?;
            segment(repo)?;
            if owner.len() > 100 || repo.len() > 256 {
                return Err(INVALID);
            }
        }
        if self.branch.as_ref().is_some_and(|s| {
            s.len() > 255 || s.contains([' ', ',']) || self.github.is_none() && self.sonar.is_none()
        }) || self.jenkins.as_ref().is_some_and(|s| {
            s.contains(['%', '?', '#', '\\']) || s.split('/').any(|p| matches!(p, "" | "." | ".."))
        }) || self.sonar.as_ref().is_some_and(|s| s.contains(','))
            || self
                .jira
                .as_ref()
                .is_some_and(|s| crate::jira::valid_key(&format!("{s}-1")).is_err())
            || self.confluence.as_ref().is_some_and(|s| {
                s.len() > 128
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"~_.-".contains(&b))
            })
        {
            return Err(INVALID);
        }
        Ok(())
    }
}

fn read(dir: &Path) -> Result<Catalog> {
    let file = dir.join("projects.json");
    match file.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Catalog::new()),
        Ok(m) if m.is_file() && m.len() <= 256 * 1024 => {}
        _ => return Err(IO),
    }
    let catalog: Catalog =
        serde_json::from_slice(&fs::read(file).map_err(|_| IO)?).map_err(|_| INVALID)?;
    for (key, mapping) in &catalog {
        name(key)?;
        mapping.validate()?;
    }
    Ok(catalog)
}
pub(crate) fn load(key: &str) -> Result<Mapping> {
    name(key)?;
    read(&profile::directory()?)?
        .remove(key)
        .ok_or("unknown project in this profile")
}
fn change(dir: &Path, key: &str, mapping: Option<Mapping>) -> Result<()> {
    update_catalog(dir, key, mapping, false)
}
fn update_catalog(
    dir: &Path,
    key: &str,
    mapping: Option<Mapping>,
    create_only: bool,
) -> Result<()> {
    name(key)?;
    fs::create_dir_all(dir).map_err(|_| IO)?;
    let guard = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("projects.lock"))
        .map_err(|_| IO)?;
    fs2::FileExt::try_lock_exclusive(&guard).map_err(|_| "project configuration busy")?;
    let mut catalog = read(dir)?;
    if create_only && catalog.contains_key(key) {
        return Err("project already exists");
    }
    match mapping {
        Some(value) => {
            catalog.insert(key.into(), value);
        }
        None => {
            catalog
                .remove(key)
                .ok_or("unknown project in this profile")?;
        }
    }
    let data = serde_json::to_vec_pretty(&catalog).map_err(|_| IO)?;
    if data.len() > 256 * 1024 {
        return Err("project configuration too large");
    }
    let mut staged = tempfile::NamedTempFile::new_in(dir).map_err(|_| IO)?;
    staged.write_all(&data).map_err(|_| IO)?;
    staged.as_file().sync_all().map_err(|_| IO)?;
    staged.persist(dir.join("projects.json")).map_err(|_| IO)?;
    Ok(())
}
pub(crate) fn manage(args: &[String]) -> Result<()> {
    let dir = profile::directory()?;
    match args {
        [cmd] if cmd == "list" => {
            for key in read(&dir)?.keys() {
                println!("{key}");
            }
        }
        [cmd, key] if cmd == "show" => {
            println!("{}", serde_json::to_string(&load(key)?).map_err(|_| IO)?)
        }
        [cmd, key] if cmd == "remove" => change(&dir, key, None)?,
        [cmd, key, rest @ ..] if cmd == "set" => change(&dir, key, Some(Mapping::parse(rest)?))?,
        _ => return Err(USAGE),
    }
    Ok(())
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum View {
    Config,
    Issues,
    Pages,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Query {
    project: Option<String>,
    view: Option<View>,
    start: Option<u32>,
}
impl Query {
    pub async fn run(self) -> Result<String> {
        let start = self.start.unwrap_or(0);
        let view = self.view.unwrap_or(View::Config);
        let Some(key) = self.project else {
            if !matches!(view, View::Config) {
                return Err("project name required");
            }
            let catalog = read(&profile::directory()?)?;
            let next = start.saturating_add(25);
            let projects = catalog
                .keys()
                .skip(start as usize)
                .take(25)
                .collect::<Vec<_>>();
            let next_start = ((next as usize) < catalog.len()).then_some(next);
            return Ok(
                serde_json::json!({"projects":projects,"next_start":next_start}).to_string(),
            );
        };
        let m = load(&key)?;
        match view {
            View::Config => serde_json::to_string(&m).map_err(|_| IO),
            View::Issues => {
                crate::jira::Search::open_project(
                    m.jira.as_deref().ok_or("no Jira project mapped")?,
                    start,
                )
                .run()
                .await
            }
            View::Pages => {
                crate::confluence::Search::space(
                    m.confluence
                        .as_deref()
                        .ok_or("no Confluence space mapped")?,
                    start,
                )
                .run()
                .await
            }
        }
    }
}

pub(crate) async fn latest_build(job: &str) -> Result<u64> {
    let c = Connection::load("jenkins")?.ok_or("configure Jenkins first")?;
    let token = tokio::task::block_in_place(|| c.token("jenkins"))?;
    agent_devops_kit::latest_build(&c.base, &c.user, &token, job).await
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(args: &str) -> Result<Mapping> {
        Mapping::parse(
            &args
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        )
    }
    #[test]
    fn rejects_unsafe_or_ambiguous_mappings() {
        for input in [
            "",
            "--token secret",
            "--jira ABC --jira XYZ",
            "--jira ABC-1",
            "--jira A\"",
            "--confluence DOC\"",
            "--github org/repo/other",
            "--jenkins team/../job",
            "--jenkins https://host",
            "--branch main",
            "--jira ABC --branch main",
            "--sonar",
        ] {
            assert!(parse(input).is_err(), "{input}");
        }
    }
    #[test]
    fn replacement_and_removal_preserve_other_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        change(path, "app", Some(parse("--jira ABC").unwrap())).unwrap();
        change(path, "lib", Some(parse("--github org/lib").unwrap())).unwrap();
        change(path, "app", Some(parse("--confluence DOC").unwrap())).unwrap();
        let entries = read(path).unwrap();
        assert_eq!(entries["app"].confluence.as_deref(), Some("DOC"));
        assert!(entries["app"].jira.is_none());
        change(path, "app", None).unwrap();
        assert!(change(path, "app", None).is_err());
        assert_eq!(
            read(path).unwrap()["lib"].github.as_deref(),
            Some("org/lib")
        );
    }
    #[test]
    fn invalid_catalog_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("projects.json");
        let bad = r#"{"app":{"jira":"ABC","token":"unexpected"}}"#;
        fs::write(&file, bad).unwrap();
        assert!(change(dir.path(), "app", None).is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), bad);
    }
}

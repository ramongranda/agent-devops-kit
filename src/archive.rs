//! Markdown tree and version history in the local AMK Basic Memory project.
use crate::config::Result;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command, sync::OnceCell};

const ERROR: &str = "AMK unavailable: check basic-memory and its local global project";
pub const AFTER_WRITE: &str = "Confluence page published but AMK save failed. Do not republish. Read the page again to archive it.";
const MARKER: &str = "<!-- confluence-content -->";
static ROOT: OnceCell<PathBuf> = OnceCell::const_new();

async fn tool(args: &[&str], input: Option<String>) -> Result<Value> {
    let mut child = Command::new("basic-memory")
        .args(["tool"])
        .args(args)
        .args(["--local", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| ERROR)?;
    let output = tokio::time::timeout(Duration::from_secs(60), async move {
        if let Some(text) = input {
            child
                .stdin
                .take()
                .ok_or(ERROR)?
                .write_all(text.as_bytes())
                .await
                .map_err(|_| ERROR)?;
        }
        child.wait_with_output().await.map_err(|_| ERROR)
    })
    .await
    .map_err(|_| ERROR)??;
    if !output.status.success() {
        return Err(ERROR);
    }
    serde_json::from_slice(&output.stdout).map_err(|_| ERROR)
}

pub async fn root() -> Result<&'static PathBuf> {
    ROOT.get_or_try_init(|| async {
        let list = tool(&["project-list"], None).await?;
        let project = list["projects"]
            .as_array()
            .ok_or(ERROR)?
            .iter()
            .find(|p| p["name"] == "global" && p["source"] == "local")
            .ok_or(ERROR)?;
        let path = PathBuf::from(project["local_path"].as_str().ok_or(ERROR)?);
        if !path.is_absolute() || !path.is_dir() {
            return Err(ERROR);
        }
        Ok(path)
    })
    .await
}

fn component(title: &str, id: &str) -> String {
    let mut name: String = title
        .chars()
        .map(|c| {
            if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    name = name.trim_matches([' ', '.']).to_string();
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    if name.is_empty()
        || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
    {
        name.insert(0, '_')
    }
    name.truncate(name.floor_char_boundary(145));
    if name != title {
        format!("{name} [{id}]")
    } else {
        name
    }
}

fn page_path(v: &Value, page: u64) -> Result<String> {
    let key = v["space"]["key"].as_str().ok_or("missing space")?;
    if key.is_empty()
        || !key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"~_.-".contains(&c))
    {
        return Err("invalid space key");
    }
    let mut parts = vec![component(v["space"]["name"].as_str().unwrap_or(key), key)];
    for a in v["ancestors"].as_array().ok_or("missing ancestor list")? {
        let id = a["id"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or("invalid ancestor")?;
        parts.push(component(
            a["title"].as_str().ok_or("missing ancestor title")?,
            &id.to_string(),
        ));
    }
    parts.push(format!(
        "{}.md",
        component(
            v["title"].as_str().ok_or("missing title")?,
            &page.to_string()
        )
    ));
    Ok(parts.join("/"))
}

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn locate(
    root: &std::path::Path,
    tree: &str,
    dest: &str,
    marker: &str,
) -> Result<Option<(String, u64)>> {
    use std::io::Read;
    let inspect = |path: &std::path::Path| -> Option<u64> {
        let mut head = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(4096)
            .read_to_end(&mut head)
            .ok()?;
        let text = String::from_utf8_lossy(&head);
        let mut lines = text.lines();
        if lines.next() != Some("---") {
            return None;
        }
        lines
            .take_while(|line| *line != "---")
            .find_map(|line| line.strip_prefix(marker)?.parse().ok())
    };
    let path = root.join(dest);
    if path.exists() {
        return inspect(&path)
            .map(|rev| Some((dest.into(), rev)))
            .ok_or("AMK path already occupied");
    }
    if !root.join(tree).exists() {
        return Ok(None);
    }
    for entry in walkdir::WalkDir::new(root.join(tree)) {
        let entry = entry.map_err(|_| ERROR)?;
        if entry.file_type().is_file()
            && entry.path().extension().is_some_and(|s| s == "md")
            && let Some(rev) = inspect(entry.path())
        {
            return Ok(Some((
                entry
                    .path()
                    .strip_prefix(root)
                    .map_err(|_| ERROR)?
                    .to_string_lossy()
                    .replace('\\', "/"),
                rev,
            )));
        }
    }
    Ok(None)
}

async fn relocate(old: &str, new: &str) -> Result<()> {
    let existing = tool(&["read", old, "--project", "global"], None).await?;
    let checksum = existing["checksum"].as_str().ok_or(ERROR)?;
    let v = tool(
        &[
            "move",
            "--project",
            "global",
            "--identifier",
            old,
            "--destination",
            new,
            "--expected-checksum",
            checksum,
        ],
        None,
    )
    .await?;
    if v["file_path"] != new {
        return Err(ERROR);
    }
    Ok(())
}

async fn mirror(
    base: &str,
    token: &str,
    page: u64,
    v: &Value,
    source: Option<&str>,
) -> Result<String> {
    let root = root().await?;
    let version = v["version"]["number"].as_u64().ok_or("missing version")?;
    let hash = format!("{:x}", Sha256::digest(base.as_bytes()));
    let site = &hash[..16];
    let tree = format!("Projects/Confluence/{site}");
    let dest = format!("{tree}/{}", page_path(v, page)?);
    let marker = format!("confluence_id: {site}-{page}-v");
    if dest.contains(token) {
        return Err("unsafe page title");
    }
    let _guard = LOCK.lock().await;
    let mut previous = None;
    if let Some((old, rev)) = locate(root, &tree, &dest, &marker)? {
        if rev > version {
            return Err("newer AMK revision exists");
        }
        if rev == version {
            if old != dest {
                relocate(&old, &dest).await?
            }
            return Ok(dest);
        }
        let history = format!("Projects/Confluence History/{site}/{page}/v{rev}.md");
        if root.join(&history).exists() {
            return Err("AMK history conflict");
        }
        previous = Some((old, history));
    }
    let text = match source {
        Some(md) => md.to_owned(),
        None => {
            let html = v["body"]["view"]["value"]
                .as_str()
                .ok_or("missing rendered body")?;
            htmd::HtmlToMarkdown::builder()
                .skip_tags(vec![
                    "script", "style", "iframe", "object", "template", "noscript",
                ])
                .build()
                .convert(html)
                .map_err(|_| "cannot convert HTML to Markdown")?
        }
    };
    let title = serde_json::to_string(
        &v["title"]
            .as_str()
            .ok_or(ERROR)?
            .replace(token, "[redacted]"),
    )
    .map_err(|_| ERROR)?;
    let text = text.replace(token, "[redacted]");
    let note = format!(
        "---\ntitle: {title}\n{marker}{version}\npermalink: global/confluence/{site}/{page}/v{version}\ntags: [confluence]\n---\n\n[Confluence · {page} v{version}]({base}/pages/viewpage.action?pageId={page})\n\n{MARKER}\n{text}\n"
    );
    if let Some((old, history)) = previous {
        relocate(&old, &history).await?
    }
    let result = tool(
        &["write", "--project", "global", "--identifier", &dest],
        Some(note),
    )
    .await?;
    if !root.join(&dest).is_file() || result["file_path"] != dest {
        return Err(ERROR);
    }
    Ok(dest)
}

pub async fn capture(base: &str, token: &str, page: u64, v: &Value) -> Result<String> {
    mirror(base, token, page, v, None).await
}

pub async fn previous(id: &str) -> Result<String> {
    let text = tokio::fs::read_to_string(root().await?.join(id))
        .await
        .map_err(|_| ERROR)?;
    Ok(text
        .split_once(MARKER)
        .ok_or("missing AMK content marker")?
        .1
        .trim_end()
        .to_owned())
}

pub async fn published(
    c: &crate::config::Connection,
    token: &str,
    page: u64,
    version: u64,
    text: &str,
) -> Result<()> {
    let v = c
        .get(
            "confluence",
            token,
            &format!("rest/api/content/{page}"),
            &[("expand", "version,space,ancestors")],
        )
        .await
        .map_err(|_| AFTER_WRITE)?;
    if v["version"]["number"] != version {
        return Err(AFTER_WRITE);
    }
    let id = mirror(&c.base, token, page, &v, Some(text))
        .await
        .map_err(|_| AFTER_WRITE)?;
    eprintln!("AMK global: {}", id.escape_debug());
    Ok(())
}
#[test]
fn hierarchy() {
    let v = serde_json::json!({"space":{"key":"DOC","name":"Ingeniería"},"ancestors":[{"title":"Plataforma","id":"4"},{"title":"Operaciones","id":"8"}],"title":"Despliegue"});
    assert_eq!(
        page_path(&v, 9).unwrap(),
        "Ingeniería/Plataforma/Operaciones/Despliegue.md"
    );
    for title in ["..", "/etc", "CON", "a:b"] {
        let name = component(title, "9");
        assert_ne!(name, title);
        assert!(!name.contains('/'))
    }
}

#[test]
fn locate_moved_page_without_matching_body_text() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("tree");
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("old.md");
    let key = "confluence_id: site-7-v";
    std::fs::write(&path, format!("---\ntitle: Guide\n---\n{key}3")).unwrap();
    assert_eq!(
        locate(tmp.path(), "tree", "tree/new.md", key).unwrap(),
        None
    );
    std::fs::write(&path, format!("---\n{key}3\n---\nbody")).unwrap();
    assert_eq!(
        locate(tmp.path(), "tree", "tree/new.md", key).unwrap(),
        Some(("tree/old.md".into(), 3))
    );
    assert!(locate(tmp.path(), "tree", "tree/old.md", "different").is_err());
}

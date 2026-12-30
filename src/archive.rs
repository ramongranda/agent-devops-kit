//! Local AMK Markdown vault. No interpreter or external indexing process required.
use crate::config::Result;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use tokio::sync::OnceCell;

const ERROR: &str = "AMK vault unavailable: check AMK_VAULT or the local global project";
pub const AFTER_WRITE: &str = "Confluence page published but AMK save failed. Do not republish. Read the page again to archive it.";
const MARKER: &str = "<!-- confluence-content -->";
static ROOT: OnceCell<PathBuf> = OnceCell::const_new();

fn configured_root(home: &Path, config: &Path) -> Result<PathBuf> {
    for path in [
        home.join(".basic-memory/config.json"),
        config.join("basic-memory/config.json"),
    ] {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(ERROR),
        };
        let settings: Value = serde_json::from_slice(&bytes).map_err(|_| ERROR)?;
        let global = &settings["projects"]["global"];
        if global.is_null() {
            continue;
        }
        if global["mode"].as_str().is_some_and(|mode| mode != "local") {
            return Err(ERROR);
        }
        let raw = global
            .as_str()
            .or_else(|| global["path"].as_str())
            .ok_or(ERROR)?;
        return Ok(match raw.strip_prefix("~/") {
            Some(p) => home.join(p),
            None => PathBuf::from(raw),
        });
    }
    Ok(home.join("Obsidian/SharedAgentMemory"))
}

pub async fn root() -> Result<&'static PathBuf> {
    ROOT.get_or_try_init(|| async {
        let path = match std::env::var_os("AMK_VAULT") {
            Some(path) => PathBuf::from(path),
            None => configured_root(
                &dirs::home_dir().ok_or(ERROR)?,
                &dirs::config_dir().ok_or(ERROR)?,
            )?,
        };
        if !path.is_absolute() || !path.is_dir() {
            return Err(ERROR);
        }
        path.canonicalize().map_err(|_| ERROR)
    })
    .await
}

// Reject links and path traversal inside the vault, including existing leaf files.
pub(crate) fn checked(root: &Path, relative: &str) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for component in Path::new(relative).components() {
        let std::path::Component::Normal(name) = component else {
            return Err(ERROR);
        };
        path.push(name);
        match path.symlink_metadata() {
            Ok(meta) if meta.is_symlink() => return Err("AMK symlink refused"),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(ERROR),
            _ => (),
        }
    }
    Ok(path)
}

pub(crate) fn stage(path: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    let parent = path.parent().ok_or(ERROR)?;
    fs::create_dir_all(parent).map_err(|_| ERROR)?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|_| ERROR)?;
    file.write_all(bytes).map_err(|_| ERROR)?;
    file.as_file().sync_all().map_err(|_| ERROR)?;
    Ok(file)
}

fn relocate(root: &Path, old: &str, new: &str) -> Result<()> {
    let src = checked(root, old)?;
    let dest = checked(root, new)?;
    let bytes = fs::read(&src).map_err(|_| ERROR)?;
    let staged = stage(&dest, &bytes)?;
    if fs::read(&src).map_err(|_| ERROR)? != bytes {
        return Err("AMK file changed");
    }
    staged
        .persist_noclobber(&dest)
        .map_err(|_| "AMK destination conflict")?;
    fs::remove_file(src).map_err(|_| ERROR)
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

pub(crate) static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
pub(crate) fn lock_file(root: &Path) -> Result<fs::File> {
    let file_lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(checked(root, ".agent-devops-kit.lock")?)
        .map_err(|_| ERROR)?;
    fs2::FileExt::try_lock_exclusive(&file_lock).map_err(|_| "AMK busy, retry later")?;
    Ok(file_lock)
}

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
    let site = match crate::profile::current() {
        crate::profile::DEFAULT => hash[..16].to_owned(),
        name => format!("{name}-{}", &hash[..16]),
    };
    let tree = format!("Projects/Confluence/{site}");
    let dest = format!("{tree}/{}", page_path(v, page)?);
    let marker = format!("confluence_id: {site}-{page}-v");
    if dest.contains(token) {
        return Err("unsafe page title");
    }
    let _guard = LOCK.lock().await;
    let target = checked(root, &dest)?;
    let _file_lock = lock_file(root)?;
    let mut previous = None;
    if let Some((old, rev)) = locate(root, &tree, &dest, &marker)? {
        if rev > version {
            return Err("newer AMK revision exists");
        }
        if rev == version {
            if old != dest {
                relocate(root, &old, &dest)?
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
    let staged = stage(&target, note.as_bytes())?;
    if let Some((old, history)) = &previous {
        relocate(root, old, history)?;
    }
    if staged.persist_noclobber(&target).is_err() {
        if let Some((old, history)) = previous
            && !root.join(&old).exists()
        {
            relocate(root, &history, &old)?;
        }
        return Err("AMK destination conflict");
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

#[test]
fn config_and_history() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join(".basic-memory")).unwrap();
    fs::write(
        root.join(".basic-memory/config.json"),
        r#"{"projects":{"global":{"mode":"local","path":"~/notes"}}}"#,
    )
    .unwrap();
    assert_eq!(configured_root(root, root).unwrap(), root.join("notes"));
    fs::write(root.join("current.md"), "v1").unwrap();
    relocate(root, "current.md", "history/v1.md").unwrap();
    fs::write(root.join("current.md"), "v2").unwrap();
    assert!(relocate(root, "current.md", "history/v1.md").is_err());
    assert_eq!(fs::read_to_string(root.join("current.md")).unwrap(), "v2");
    assert_eq!(
        fs::read_to_string(root.join("history/v1.md")).unwrap(),
        "v1"
    );
    assert!(checked(root, "../bad").is_err());
}
#[cfg(unix)]
#[test]
fn reject_links() {
    let tmp = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("/tmp", tmp.path().join("link")).unwrap();
    assert!(checked(tmp.path(), "link/file.md").is_err());
}

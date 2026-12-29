//! Per-user installation and MCP client registration. No shell or client CLI required.
use crate::config::{self, Result, ask};
use jsonc_parser::cst::{CstObject, CstRootNode};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};
use toml_edit::{Array, DocumentMut, Item, Table, value};

const NAME: &str = "agent-devops-kit";
const CONFLICT: &str = "existing agent-devops-kit registration differs; review it manually";
const INVALID: &str = "invalid or ambiguous client configuration";
const USAGE: &str = "install | unregister [--dry-run] [--all | codex copilot opencode]";
pub const CLIENTS: [&str; 3] = ["codex", "copilot", "opencode"];

// A running Windows executable can be renamed, but cannot be overwritten.
// Keep the original in the same directory until the new file is in place.
#[cfg(windows)]
fn replace_windows(tmp: tempfile::NamedTempFile, dest: &Path) -> Result<()> {
    let old = tempfile::Builder::new()
        .prefix("adk-previous-")
        .suffix(".old")
        .tempfile_in(dest.parent().ok_or(INVALID)?)
        .map_err(|_| "cannot reserve rollback path")?
        .into_temp_path()
        .keep()
        .map_err(|_| "cannot retain rollback path")?;
    if fs::rename(dest, &old).is_err() {
        let _ = fs::remove_file(&old);
        return Err("cannot move previous binary, close clients");
    }
    if tmp.persist_noclobber(dest).is_err() {
        if dest.exists() || fs::rename(&old, dest).is_err() {
            eprintln!("Previous executable saved at {}", old.display());
            return Err("cannot restore previous binary");
        }
        return Err("cannot install new binary");
    }
    let display = old.display();
    if fs::remove_file(&old).is_err() {
        eprintln!("After closing running clients remove {display}");
    }
    Ok(())
}

pub fn managed_digest(dest: &Path) -> Result<String> {
    let bytes = snapshot(dest)?.ok_or("run install first")?;
    let hash = format!("{:x}", Sha256::digest(bytes));
    if snapshot(&dest.with_extension("sha256"))?.as_deref() != Some(hash.as_bytes()) {
        return Err("installed binary does not match installation receipt");
    }
    Ok(hash)
}

pub fn upgrade(dest: &Path, expected: &str, after: Vec<u8>) -> Result<()> {
    let before = snapshot(dest)?.ok_or("installed binary missing")?;
    if format!("{:x}", Sha256::digest(&before)) != expected {
        return Err("installed binary changed during update");
    }
    let mut changes = vec![];
    plan_replacement(dest, Some(before), after, &mut changes)?;
    // Replace the receipt first, so the final operation commits the executable.
    changes.reverse();
    commit(&changes)
}
pub fn destination() -> Result<PathBuf> {
    let dest = dirs::data_local_dir()
        .ok_or("local application directory unavailable")?
        .join(NAME)
        .join("bin")
        .join(format!("{NAME}{}", env::consts::EXE_SUFFIX));
    if !dest.is_absolute() {
        return Err("installation path must be absolute");
    }
    Ok(dest)
}

// Compare with the installer plan in memory. Never launch a command from a client file.
pub fn registered(client: &str) -> Result<bool> {
    let path = client_path(client, &dirs::home_dir().ok_or(INVALID)?)?;
    let Some(bytes) = snapshot(&path)? else {
        return Ok(false);
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| INVALID)?;
    let dest = destination()?;
    let cmd = dest.to_str().ok_or(INVALID)?;
    let planned = match client {
        "codex" => codex(text, cmd, false)?,
        _ => json_client(text, cmd, client == "copilot", false)?,
    };
    if text != planned {
        return Ok(false);
    }
    let metadata = dest
        .symlink_metadata()
        .map_err(|_| "missing binary, run install")?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err("invalid binary, check install");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err("binary is not executable");
        }
    }
    Ok(true)
}

fn home_or(var: &str, fallback: PathBuf) -> PathBuf {
    env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or(fallback)
}

fn client_path(name: &str, home: &Path) -> Result<PathBuf> {
    let path = match name {
        "codex" => home_or("CODEX_HOME", home.join(".codex")).join("config.toml"),
        "copilot" => home_or("COPILOT_HOME", home.join(".copilot")).join("mcp-config.json"),
        "opencode" => {
            let base = home_or("XDG_CONFIG_HOME", home.join(".config")).join("opencode");
            let json = base.join("opencode.json");
            let jsonc = base.join("opencode.jsonc");
            if let Some(path) = env::var_os("OPENCODE_CONFIG").filter(|p| !p.is_empty()) {
                PathBuf::from(path)
            } else if json.exists() && jsonc.exists() {
                return Err("select one OpenCode file with OPENCODE_CONFIG");
            } else if jsonc.exists() {
                jsonc
            } else {
                json
            }
        }
        _ => return Err(USAGE),
    };
    if !path.is_absolute() {
        return Err("client configuration path must be absolute");
    }
    Ok(path)
}

fn codex(text: &str, command: &str, remove: bool) -> Result<String> {
    let mut doc = text.parse::<DocumentMut>().map_err(|_| INVALID)?;
    if !doc.contains_key("mcp_servers") {
        if remove {
            return Ok(text.into());
        }
        let mut table = Table::new();
        table.set_implicit(true);
        doc["mcp_servers"] = Item::Table(table);
    }
    const ENV_KEYS: [&str; 5] = [
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "AMK_VAULT",
        "ADK_ACTIONS_LOG_ORIGINS",
    ];
    let servers = doc["mcp_servers"].as_table_mut().ok_or(INVALID)?;
    if let Some(existing) = servers.get(NAME) {
        let t = existing.as_table_like().ok_or(CONFLICT)?;
        if t.len() != 2
            || t.get("command").and_then(Item::as_str) != Some(command)
            || !t
                .get("env_vars")
                .and_then(Item::as_array)
                .is_some_and(|vars| vars.iter().map(|v| v.as_str()).eq(ENV_KEYS.map(Some)))
        {
            return Err(CONFLICT);
        }
        if !remove {
            return Ok(text.into());
        }
        servers.remove(NAME);
    } else if remove {
        return Ok(text.into());
    } else {
        let mut server = Table::new();
        server["command"] = value(command);
        let mut vars = Array::new();
        for key in ENV_KEYS {
            vars.push(key)
        }
        server["env_vars"] = value(vars);
        servers.insert(NAME, Item::Table(server));
    }
    Ok(doc.to_string())
}

fn unique(object: &CstObject, key: &str) -> Result<()> {
    if object
        .properties()
        .iter()
        .filter(|p| p.decoded_name().as_deref() == Some(key))
        .count()
        > 1
    {
        return Err(INVALID);
    }
    Ok(())
}

fn json_client(text: &str, cmd: &str, copilot: bool, remove: bool) -> Result<String> {
    let key = if copilot { "mcpServers" } else { "mcp" };
    let input = if text.trim().is_empty() { "{}" } else { text };
    if copilot {
        serde_json::from_str::<serde_json::Value>(input).map_err(|_| INVALID)?;
    }
    let doc = CstRootNode::parse(input, &Default::default()).map_err(|_| INVALID)?;
    let root = doc.object_value().ok_or(INVALID)?;
    unique(&root, key)?;
    if remove && root.get(key).is_none() {
        return Ok(text.into());
    }
    let servers = root.object_value_or_create(key).ok_or(INVALID)?;
    unique(&servers, NAME)?;
    let expected = if copilot {
        json!({"type":"local","command":cmd,"args":[],"tools":["*"]})
    } else {
        json!({"type":"local","command":[cmd],"enabled":true})
    };
    if let Some(entry) = servers.get(NAME) {
        if entry.value().and_then(|v| v.to_serde_value()).as_ref() != Some(&expected) {
            return Err(CONFLICT);
        }
        if !remove {
            return Ok(text.into());
        }
        entry.remove();
    } else if remove {
        return Ok(text.into());
    } else {
        let data = if copilot {
            jsonc_parser::json!({"type":"local","command":cmd,"args":[],"tools":["*"]})
        } else {
            jsonc_parser::json!({"type":"local","command":[cmd],"enabled":true})
        };
        servers.append(NAME, data);
    }
    let output = doc.to_string();
    if copilot {
        serde_json::from_str::<serde_json::Value>(&output).map_err(|_| INVALID)?;
    }
    Ok(output)
}

fn snapshot(path: &Path) -> Result<Option<Vec<u8>>> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => fs::read(path)
            .map(Some)
            .map_err(|_| "cannot read existing file"),
        Ok(_) => Err("refusing symlink or non-file destination"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("cannot inspect destination"),
    }
}

struct Change {
    path: PathBuf,
    before: Option<Vec<u8>>,
    after: Vec<u8>,
    #[cfg_attr(not(unix), allow(dead_code))]
    executable: bool,
}

impl Change {
    fn apply(&self, rollback: bool) -> Result<()> {
        let (expected, desired) = if rollback {
            (Some(self.after.as_slice()), self.before.as_deref())
        } else {
            (self.before.as_deref(), Some(self.after.as_slice()))
        };
        let parent = self.path.parent().ok_or(INVALID)?;
        fs::create_dir_all(parent).map_err(|_| "cannot create installation directory")?;
        if let Some(data) = desired {
            let mut tmp =
                tempfile::NamedTempFile::new_in(parent).map_err(|_| "cannot stage file")?;
            tmp.write_all(data).map_err(|_| "cannot stage contents")?;
            #[cfg(unix)]
            if self.executable {
                use std::os::unix::fs::PermissionsExt;
                tmp.as_file()
                    .set_permissions(fs::Permissions::from_mode(0o700))
                    .map_err(|_| "cannot set executable permissions")?;
            }
            tmp.as_file().sync_all().map_err(|_| "cannot flush file")?;
            if snapshot(&self.path)?.as_deref() != expected {
                return Err("destination changed during installation");
            }
            if expected.is_some() {
                #[cfg(windows)]
                if self.executable {
                    return replace_windows(tmp, &self.path);
                }
                tmp.persist(&self.path)
                    .map_err(|_| "cannot replace destination; close running clients")?;
            } else {
                tmp.persist_noclobber(&self.path)
                    .map_err(|_| "destination already exists")?;
            }
        } else {
            if snapshot(&self.path)?.as_deref() != expected {
                return Err("rollback conflict");
            }
            fs::remove_file(&self.path).map_err(|_| "cannot roll back new file")?;
        }
        Ok(())
    }
}

fn commit(changes: &[Change]) -> Result<()> {
    for (index, change) in changes.iter().enumerate() {
        if let Err(e) = change.apply(false) {
            let mut conflict = false;
            for old in changes[..index].iter().rev() {
                if old.apply(true).is_err() {
                    conflict = true
                }
            }
            return Err(if conflict {
                "incomplete rollback, check client files"
            } else {
                e
            });
        }
    }
    Ok(())
}

fn binary_plan(dest: &Path, changes: &mut Vec<Change>) -> Result<()> {
    let source = env::current_exe().map_err(|_| "cannot locate executable")?;
    if source == dest {
        return Ok(());
    }
    let before = snapshot(dest)?;
    let after = fs::read(source).map_err(|_| "cannot read executable")?;
    plan_replacement(dest, before, after, changes)
}

fn plan_replacement(
    dest: &Path,
    before: Option<Vec<u8>>,
    after: Vec<u8>,
    changes: &mut Vec<Change>,
) -> Result<()> {
    if before.as_ref() == Some(&after) {
        return Ok(());
    }
    let receipt = dest.with_extension("sha256");
    let prior = snapshot(&receipt)?;
    if let Some(bytes) = &before {
        let digest = format!("{:x}", Sha256::digest(bytes));
        if prior.as_deref() != Some(digest.as_bytes()) {
            return Err("unmanaged executable at install path");
        }
    } else if prior.is_some() {
        return Err("orphan installation receipt");
    }
    let digest = format!("{:x}", Sha256::digest(&after)).into_bytes();
    changes.push(Change {
        path: dest.to_owned(),
        before,
        after,
        executable: true,
    });
    changes.push(Change {
        path: receipt,
        before: prior,
        after: digest,
        executable: false,
    });
    Ok(())
}

pub async fn run(args: &[String], remove: bool) -> Result<()> {
    let dry = args.iter().any(|arg| arg == "--dry-run");
    let all = args.iter().any(|arg| arg == "--all");
    let mut clients = Vec::new();
    for arg in args {
        if matches!(arg.as_str(), "--all" | "--dry-run") {
            continue;
        }
        if all || !CLIENTS.contains(&arg.as_str()) || clients.contains(&arg.as_str()) {
            return Err(USAGE);
        }
        clients.push(arg.as_str());
    }
    let interactive = !dry && !all && clients.is_empty();
    if interactive {
        if !io::stdin().is_terminal() {
            return Err(USAGE);
        }
        for client in CLIENTS {
            if ask(&format!(
                "{} {client}? [y/N]",
                if remove {
                    "Unregister from"
                } else {
                    "Register in"
                }
            ))? == "y"
            {
                clients.push(client)
            }
        }
        if clients.is_empty() {
            return Err("no clients selected");
        }
    } else if clients.is_empty() {
        clients.extend(CLIENTS)
    }
    let home = dirs::home_dir().ok_or("home directory unavailable")?;
    let dest = destination()?;
    let cmd = dest.to_str().ok_or("installation path must be UTF-8")?;
    let mut changes = Vec::new();
    if !remove {
        binary_plan(&dest, &mut changes)?
    }
    println!("MCP executable: {cmd}");
    let mut paths = Vec::new();
    for client in clients {
        let path = client_path(client, &home)?;
        if paths.contains(&path) || path == dest || path == dest.with_extension("sha256") {
            return Err("conflicting destinations");
        }
        paths.push(path.clone());
        println!("{client}: {}", path.display());
        let before = snapshot(&path)?;
        let text =
            std::str::from_utf8(before.as_deref().unwrap_or_default()).map_err(|_| INVALID)?;
        let after = match client {
            "codex" => codex(text, cmd, remove)?,
            _ => json_client(text, cmd, client == "copilot", remove)?,
        };
        if text != after {
            changes.push(Change {
                path,
                before,
                after: after.into_bytes(),
                executable: false,
            });
        }
    }
    if dry {
        println!("Dry run: {} file(s) would change", changes.len());
        return Ok(());
    }
    if interactive && ask("Apply these changes? [y/N]")? != "y" {
        return Err("cancelled");
    }
    commit(&changes)?;
    println!(
        "Updated {} file(s). Restart the selected clients.",
        changes.len()
    );
    if interactive && !remove && ask("Configure DevOps services with AMK now? [y/N]")? == "y" {
        config::setup(None).await?
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const CMD: &str = r"C:\Users\Jane Doe\adk.exe";

    #[test]
    fn codex_preserves_other_servers_and_rejects_customizations() {
        let input = "# keep\n[mcp_servers.memory]\ncommand = 'mem'\n";
        let installed = codex(input, CMD, false).unwrap();
        assert_eq!(codex(&installed, CMD, false).unwrap(), installed);
        assert!(codex(&installed, CMD, true).unwrap().contains(input));
        for remove in [false, true] {
            assert_eq!(
                codex(&installed.replace("AMK_VAULT", "CUSTOM"), CMD, remove),
                Err(CONFLICT)
            );
            assert_eq!(codex(&installed, "other", remove), Err(CONFLICT));
        }
    }

    #[test]
    fn json_clients_preserve_existing_servers_and_comments() {
        for (copilot, input) in [
            (true, r#"{"mcpServers":{"memory":{"command":"mem"}}}"#),
            (
                false,
                "{ // keep\n \"mcp\":{\"memory\":{\"command\":[\"mem\"]},},}",
            ),
        ] {
            let installed = json_client(input, CMD, copilot, false).unwrap();
            assert_eq!(
                json_client(&installed, CMD, copilot, false).unwrap(),
                installed
            );
            assert_eq!(
                json_client(&installed, "other", copilot, true),
                Err(CONFLICT)
            );
            let removed = json_client(&installed, CMD, copilot, true).unwrap();
            assert!(removed.contains("memory") && !removed.contains(NAME));
            assert!(copilot || removed.contains("// keep"));
            assert_eq!(json_client(&removed, CMD, copilot, true).unwrap(), removed);
        }
    }

    #[test]
    fn malformed_configs_are_rejected() {
        assert!(codex("[bad", CMD, false).is_err());
        for input in ["{", "[]", r#"{"mcp":false}"#, r#"{"mcp":{},"mcp":{}}"#] {
            assert!(json_client(input, CMD, false, false).is_err(), "{input}");
        }
        assert!(json_client("{ /* comment */ }", CMD, true, false).is_err());
    }

    #[test]
    fn concurrent_change_triggers_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let changes = ["one", "two"].map(|file| Change {
            path: dir.path().join(file),
            before: Some(b"original".to_vec()),
            after: b"updated".to_vec(),
            executable: false,
        });
        fs::write(&changes[0].path, "original").unwrap();
        fs::write(&changes[1].path, "external").unwrap();
        assert!(commit(&changes).is_err());
        assert_eq!(fs::read(&changes[0].path).unwrap(), b"original");
        assert_eq!(fs::read(&changes[1].path).unwrap(), b"external");
    }
}

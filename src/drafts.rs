use crate::config::{Result, directory};
use std::{
    fs,
    io::{self, IsTerminal},
    time::{SystemTime, UNIX_EPOCH},
};
pub const TTL: u64 = 600;
pub fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "invalid clock")?
        .as_secs())
}
pub fn fresh(created: u64) -> Result<()> {
    if now()?.checked_sub(created).is_some_and(|age| age < TTL) {
        Ok(())
    } else {
        Err("draft expired")
    }
}

fn valid_id(service: &str, id: &str) -> bool {
    id.strip_prefix(&format!("{service}-"))
        .is_some_and(|s| s.len() == 24 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

pub fn save(service: &str, draft: &impl serde::Serialize) -> Result<String> {
    let _guard = crate::policy::permit(service)?;
    let dir = directory()?.join(format!("{service}-drafts"));
    fs::create_dir_all(&dir).map_err(|_| "draft directory unavailable")?;
    for entry in fs::read_dir(&dir)
        .map_err(|_| "cannot list drafts")?
        .flatten()
    {
        if valid_id(service, &entry.file_name().to_string_lossy())
            && entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| m.elapsed().ok())
                .is_some_and(|age| age.as_secs() >= TTL)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    let mut file = tempfile::Builder::new()
        .prefix(&format!("{service}-"))
        .rand_bytes(24)
        .tempfile_in(&dir)
        .map_err(|_| "cannot create draft")?;
    let mut draft = serde_json::to_value(draft).map_err(|_| "invalid draft")?;
    draft["profile"] = serde_json::json!(crate::profile::current());
    serde_json::to_writer(&mut file, &draft).map_err(|_| "cannot write draft")?;
    let (_, path) = file.keep().map_err(|_| "cannot keep draft")?;
    let id = path.file_name().unwrap().to_string_lossy();
    Ok(id.into_owned())
}
pub fn consume<T: serde::de::DeserializeOwned>(service: &str, id: &str) -> Result<T> {
    let _guard = crate::policy::permit(service)?;
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err("interactive terminal required");
    }
    if !valid_id(service, id) {
        return Err("invalid draft ID");
    }
    let path = directory()?.join(format!("{service}-drafts")).join(id);
    let bytes = fs::read(&path).map_err(|_| "draft missing or consumed")?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "invalid draft")?;
    let profile = match value.get("profile") {
        None => crate::profile::DEFAULT,
        Some(p) => p.as_str().ok_or("invalid draft profile")?,
    };
    if profile != crate::profile::current() {
        return Err("draft belongs to another profile");
    }
    eprintln!("Profile {profile}");
    // Only one reviewer can successfully consume the file. Cancellation also consumes it.
    fs::remove_file(path).map_err(|_| "cannot consume draft")?;
    serde_json::from_value(value).map_err(|_| "invalid draft")
}

//! Select once at startup. An already running MCP must never change environment.
use crate::config::Result;
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub const DEFAULT: &str = "default";
static CURRENT: OnceLock<String> = OnceLock::new();
const UNKNOWN: &str = "unknown profile, configure it with --profile NAME setup";
const INVALID: &str =
    "invalid profile name, use 1-32 lowercase ASCII letters, digits, _ or - starting with a letter";
const USAGE: &str = "profile list | profile current | profile use NAME";
const IO: &str = "cannot read profile configuration";

pub(crate) fn validate(name: &str) -> Result<()> {
    if name.len() > 32
        || !name.starts_with(|c: char| c.is_ascii_lowercase())
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
        || matches!(name, "con" | "prn" | "aux" | "nul")
        || (name.len() == 4
            && (name.starts_with("com") || name.starts_with("lpt"))
            && name.as_bytes()[3].is_ascii_digit())
    {
        return Err(INVALID);
    }
    Ok(())
}

pub fn current() -> &'static str {
    CURRENT.get().expect("profile selected before dispatch")
}

fn root() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .ok_or("config directory unavailable")?
        .join("agent-devops-kit"))
}

fn active(root: &Path) -> Result<String> {
    let path = root.join("active-profile");
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() && meta.len() <= 32 => {
            let value = fs::read_to_string(path).map_err(|_| IO)?;
            validate(&value)?;
            Ok(value)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(DEFAULT.into()),
        _ => Err(IO),
    }
}

fn plain_dir(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() && !meta.is_symlink() => Ok(true),
        Ok(_) => Err("profile path must be a directory without links"),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(IO),
    }
}

fn resolve(root: &Path, name: &str, allow_new: bool) -> Result<PathBuf> {
    validate(name)?;
    if name == DEFAULT {
        return Ok(root.to_owned());
    }
    let profiles = root.join("profiles");
    let path = profiles.join(name);
    let exists = plain_dir(&profiles)? && plain_dir(&path)?;
    if !exists && !allow_new {
        return Err(UNKNOWN);
    }
    Ok(path)
}

pub fn directory() -> Result<PathBuf> {
    resolve(&root()?, current(), true)
}

fn switch(root: &Path, name: &str) -> Result<()> {
    resolve(root, name, false)?;
    let error = "cannot save active profile";
    fs::create_dir_all(root).map_err(|_| error)?;
    let mut tmp = tempfile::NamedTempFile::new_in(root).map_err(|_| error)?;
    tmp.write_all(name.as_bytes()).map_err(|_| error)?;
    tmp.as_file().sync_all().map_err(|_| error)?;
    tmp.persist(root.join("active-profile"))
        .map_err(|_| error)?;
    Ok(())
}

pub fn manage(args: &[String]) -> Result<()> {
    let root = root()?;
    match args {
        [cmd] if cmd == "current" => println!("{}", active(&root)?),
        [cmd, name] if cmd == "use" => {
            switch(&root, name)?;
            println!("Active profile {name}. Restart MCP clients to switch.");
        }
        [cmd] if cmd == "list" => {
            let selected = active(&root)?;
            let dir = root.join("profiles");
            let mut names = vec![DEFAULT.to_owned()];
            if plain_dir(&dir)? {
                for entry in fs::read_dir(dir).map_err(|_| IO)? {
                    let entry = entry.map_err(|_| IO)?;
                    let Ok(name) = entry.file_name().into_string() else {
                        continue;
                    };
                    if name != DEFAULT
                        && validate(&name).is_ok()
                        && entry.file_type().map_err(|_| IO)?.is_dir()
                    {
                        names.push(name)
                    }
                }
            }
            names.sort();
            for name in names {
                println!("{} {name}", if selected == name { "*" } else { " " })
            }
        }
        _ => return Err(USAGE),
    }
    Ok(())
}

pub fn select(args: &[String]) -> Result<&[String]> {
    let (name, rest) = match args {
        [flag, name, rest @ ..] if flag == "--profile" => {
            if matches!(
                rest.first().map(String::as_str),
                Some("profile" | "install" | "unregister" | "update" | "--version" | "-V")
            ) {
                return Err("this command is shared between profiles; omit --profile");
            }
            (name.clone(), rest)
        }
        [flag] if flag == "--profile" => return Err("expected --profile NAME"),
        _ => (active(&root()?)?, args),
    };
    resolve(&root()?, &name, matches!(rest,[cmd] if cmd=="setup"))?;
    CURRENT.set(name).map_err(|_| "profile already selected")?;
    Ok(rest)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portable_names() {
        for n in [
            "",
            "..",
            "Prod",
            "test/dev",
            "a\\b",
            "aux",
            "com1",
            "nul",
            "-flag",
            "$",
            "a.b",
            "un nombre",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert!(validate(n).is_err(), "{n}")
        }
        for n in ["default", "dev", "pre-01", "corp_2"] {
            validate(n).unwrap()
        }
    }

    #[test]
    fn existing_layout_and_no_silent_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(active(root).unwrap(), "default");
        assert_eq!(resolve(root, DEFAULT, false).unwrap(), root);
        assert!(switch(root, "prod").is_err());
        let target = resolve(root, "prod", true).unwrap();
        fs::create_dir_all(&target).unwrap();
        switch(root, "prod").unwrap();
        assert_eq!(active(root).unwrap(), "prod");
        fs::remove_dir(target).unwrap();
        assert!(resolve(root, &active(root).unwrap(), false).is_err());
        fs::write(root.join("active-profile"), "../bad").unwrap();
        assert!(active(root).is_err());
        switch(root, DEFAULT).unwrap();
        assert_eq!(active(root).unwrap(), DEFAULT);
    }
}

//! Update only the per-user executable registered by install. No AMK credentials.
use crate::{config::Result, install};
use reqwest::{Client, Url, redirect::Policy};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};

const API: &str = "https://api.github.com/repos/ramongranda/agent-devops-kit/releases/latest";
const DOWNLOAD: &str = "https://github.com/ramongranda/agent-devops-kit/releases/download";
const BAD: &str = "invalid GitHub release metadata";
const HASH: &str = "release checksum mismatch";
const LIMIT: usize = 128 * 1024 * 1024;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    size: usize,
    digest: Option<String>,
}
impl Release {
    fn version(&self) -> Result<Version> {
        let v = Version::parse(self.tag_name.strip_prefix('v').ok_or(BAD)?).map_err(|_| BAD)?;
        if self.draft || self.prerelease || !v.pre.is_empty() || !v.build.is_empty() {
            return Err(BAD);
        }
        Ok(v)
    }
    fn asset(&self, name: &str, limit: usize) -> Result<&Asset> {
        let mut found = self.assets.iter().filter(|a| a.name == name);
        let a = found.next().ok_or("release asset missing")?;
        if found.next().is_some() || a.size == 0 || a.size > limit {
            return Err(BAD);
        }
        a.hash()?;
        Ok(a)
    }
}
impl Asset {
    fn hash(&self) -> Result<&str> {
        self.digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
            .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            .ok_or(BAD)
    }
    fn verify(&self, data: &[u8]) -> Result<()> {
        if data.len() != self.size || format!("{:x}", Sha256::digest(data)) != self.hash()? {
            return Err(HASH);
        }
        Ok(())
    }
    fn check_manifest(&self, data: &[u8]) -> Result<()> {
        let mut entries = std::str::from_utf8(data)
            .map_err(|_| HASH)?
            .lines()
            .filter_map(|line| line.split_once("  "))
            .filter(|(_, name)| *name == self.name);
        if entries.next().map(|(hash, _)| hash) != Some(self.hash()?) || entries.next().is_some() {
            return Err(HASH);
        }
        Ok(())
    }
}

fn platform() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") if cfg!(target_env = "gnu") => Ok("agent-devops-kit-linux-x86_64"),
        ("windows", "x86_64") => Ok("agent-devops-kit-windows-x86_64.exe"),
        _ => Err("no compatible release binary, build from source"),
    }
}

fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}
fn client() -> Result<Client> {
    Client::builder()
        .user_agent(concat!("agent-devops-kit/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(120))
        .https_only(true)
        .redirect(Policy::custom(|a| {
            if a.previous().len() < 4 && allowed(a.url()) {
                a.follow()
            } else {
                a.stop()
            }
        }))
        .build()
        .map_err(|_| "cannot create update client")
}

async fn fetch(client: &Client, url: &str, limit: usize) -> Result<Vec<u8>> {
    let mut res = client
        .get(url)
        .send()
        .await
        .map_err(|_| "GitHub connection or TLS failed")?;
    match res.status().as_u16() {
        200 => (),
        403 | 429 => return Err("GitHub denied request or rate limited"),
        300..=399 => return Err("blocked release redirect"),
        _ => return Err("GitHub release unavailable"),
    }
    let mut data = Vec::new();
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|_| "release download interrupted")?
    {
        if chunk.len() > limit - data.len() {
            return Err("release download too large");
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

async fn latest(client: &Client) -> Result<Release> {
    serde_json::from_slice(&fetch(client, API, 1024 * 1024).await?).map_err(|_| BAD)
}

async fn download(client: &Client, release: &Release) -> Result<Vec<u8>> {
    let version = release.version()?;
    let asset = release.asset(platform()?, LIMIT)?;
    let sums = release.asset("SHA256SUMS", 16384)?;
    // Build the URL from a fixed repository, validated version and exact asset names.
    let url = |a: &Asset| format!("{DOWNLOAD}/v{version}/{}", a.name);
    let manifest = fetch(client, &url(sums), sums.size).await?;
    sums.verify(&manifest)?;
    asset.check_manifest(&manifest)?;
    let data = fetch(client, &url(asset), asset.size).await?;
    asset.verify(&data)?;
    Ok(data)
}

fn installed_version(dest: &Path) -> Result<Version> {
    let error = "cannot determine installed version";
    let out = std::process::Command::new(dest)
        .arg("--version")
        .output()
        .map_err(|_| error)?;
    if !out.status.success() {
        return Err(error);
    }
    let version = std::str::from_utf8(&out.stdout)
        .map_err(|_| error)?
        .trim()
        .strip_prefix("agent-devops-kit ")
        .ok_or(error)?;
    Version::parse(version).map_err(|_| error)
}

pub async fn run(args: &[String]) -> Result<()> {
    let check = match args {
        [] => false,
        [arg] if arg == "--check" => true,
        _ => return Err("usage: agent-devops-kit update [--check]"),
    };
    let dest = install::destination()?;
    let (version, hash) = if check
        && !dest
            .try_exists()
            .map_err(|_| "cannot inspect installation")?
    {
        println!("No managed installation. Comparing the running CLI.");
        (
            Version::parse(env!("CARGO_PKG_VERSION")).map_err(|_| BAD)?,
            None,
        )
    } else {
        let hash = install::managed_digest(&dest)?;
        (installed_version(&dest)?, Some(hash))
    };
    let client = client()?;
    let release = latest(&client).await?;
    let next = release.version()?;
    println!("Current {version}, latest {next}");
    if next <= version {
        println!("No newer stable version available.");
        return Ok(());
    }
    release.asset(platform()?, LIMIT)?;
    release.asset("SHA256SUMS", 16384)?;
    if check {
        println!("Update available.");
        return Ok(());
    }
    let data = download(&client, &release).await?;
    install::upgrade(&dest, &hash.ok_or("run install first")?, data)?;
    println!("Updated {} to {next}. Restart MCP clients.", dest.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn sample() -> Asset {
        Asset {
            name: "bridge".into(),
            size: 3,
            digest: Some(format!("sha256:{:x}", Sha256::digest(b"abc"))),
        }
    }

    #[test]
    fn stable_releases_and_exact_assets_only() {
        let mut r = Release {
            tag_name: "v1.10.0".into(),
            draft: false,
            prerelease: false,
            assets: vec![sample()],
        };
        assert!(r.version().unwrap() > Version::new(1, 9, 0));
        assert!(r.asset("bridge", 3).is_ok());
        assert!(r.asset("bridge.exe", 3).is_err());
        assert!(r.asset("bridge", 2).is_err());
        r.assets.push(sample());
        assert!(r.asset("bridge", 3).is_err());
        r.prerelease = true;
        assert!(r.version().is_err());
        r.prerelease = false;
        for tag in [
            "v2.0.0-beta",
            "v1.2.3+build",
            "1.2.3",
            "v1/other",
            "v1.0.2.3",
        ] {
            r.tag_name = tag.into();
            assert!(r.version().is_err());
        }
    }

    #[test]
    fn both_checksums_and_length_are_required() {
        let mut a = sample();
        let line = format!("{}  bridge\n", a.hash().unwrap());
        assert!(a.check_manifest(line.as_bytes()).is_ok());
        assert!(a.check_manifest(line.repeat(2).as_bytes()).is_err());
        assert!(
            a.check_manifest(line.replace("bridge", "bridge.exe").as_bytes())
                .is_err()
        );
        assert!(
            a.check_manifest(format!("{}  bridge", "0".repeat(64)).as_bytes())
                .is_err()
        );
        assert!(a.verify(b"abc").is_ok());
        assert!(a.verify(b"abd").is_err());
        a.size = 4;
        assert!(a.verify(b"abc").is_err());
        a.digest = None;
        assert!(a.hash().is_err());
    }

    #[test]
    fn only_github_https_redirects() {
        assert!(allowed(
            &Url::parse("https://release-assets.githubusercontent.com/download?sig=x").unwrap()
        ));
        for url in [
            "http://github.com",
            "https://github.com.example.org",
            "https://github.com:444/",
            "https://u@github.com",
            "https://localhost/",
        ] {
            assert!(!allowed(&Url::parse(url).unwrap()));
        }
    }

    #[test]
    fn protects_changed_installation_and_updates_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("kit.exe");
        let receipt = dest.with_extension("sha256");
        fs::write(&dest, b"abc").unwrap();
        assert!(install::managed_digest(&dest).is_err());
        fs::write(&receipt, sample().hash().unwrap()).unwrap();
        let hash = install::managed_digest(&dest).unwrap();
        fs::write(&dest, b"edited").unwrap();
        assert!(install::upgrade(&dest, &hash, b"next".to_vec()).is_err());
        assert!(install::managed_digest(&dest).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"edited");
        fs::write(&dest, b"abc").unwrap();
        install::upgrade(&dest, &hash, b"next".to_vec()).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"next");
        assert_ne!(install::managed_digest(&dest).unwrap(), hash);
    }

    #[cfg(windows)]
    #[test]
    fn replaces_a_running_windows_binary() {
        use std::process::{Command, Stdio};
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("running.exe");
        fs::copy(std::env::current_exe().unwrap(), &dest).unwrap();
        let hash = format!("{:x}", Sha256::digest(fs::read(&dest).unwrap()));
        fs::write(dest.with_extension("sha256"), &hash).unwrap();
        let mut child = Command::new(&dest)
            .args(["--exact", "update::tests::hold_stdin", "--ignored"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let result = install::upgrade(&dest, &hash, b"next".to_vec());
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        result.unwrap();
        assert_eq!(fs::read(dest).unwrap(), b"next");
    }

    #[cfg(windows)]
    #[test]
    #[ignore]
    fn hold_stdin() {
        if std::env::current_exe().unwrap().file_name().unwrap() == "running.exe" {
            std::io::stdin().read_line(&mut String::new()).unwrap();
        }
    }
}

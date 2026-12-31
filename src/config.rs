use amk_vault::{Entry, Secret};
use reqwest::{Client, Url, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::{self, IsTerminal, Write},
    time::Duration,
};

pub type Result<T> = std::result::Result<T, &'static str>;
pub const SERVICES: [&str; 5] = ["jenkins", "jira", "confluence", "github", "sonar"];
#[derive(Serialize, Deserialize)]
pub struct Connection {
    pub base: String,
    pub user: String,
}

pub use crate::profile::directory;

fn normalize(input: &str) -> Result<String> {
    let url = Url::parse(input).map_err(|_| "invalid URL")?;
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("expected HTTPS base without credentials, query or fragment");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

pub fn ask(label: &str) -> Result<String> {
    eprint!("{label} ");
    io::stderr().flush().map_err(|_| "terminal unavailable")?;
    let mut line = String::new();
    if io::stdin()
        .read_line(&mut line)
        .map_err(|_| "input failed")?
        == 0
    {
        return Err("cancelled");
    }
    Ok(line.trim().into())
}

impl Connection {
    pub fn load(service: &str) -> Result<Option<Self>> {
        if !SERVICES.contains(&service) {
            return Err("unknown service");
        }
        match fs::read(directory()?.join(format!("{service}.json"))) {
            Ok(bytes) => {
                let mut c: Self = serde_json::from_slice(&bytes).map_err(|_| "invalid config")?;
                c.base = normalize(&c.base)?;
                Ok(Some(c))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            _ => Err("cannot read config"),
        }
    }

    fn key(&self, service: &str) -> Entry {
        Entry::new(crate::profile::current(), service, &self.base, &self.user)
    }
    pub fn token(&self, service: &str) -> Result<Secret> {
        self.key(service)
            .load()?
            .ok_or("run setup in a private terminal")
    }

    pub async fn get(
        &self,
        service: &str,
        token: &str,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Value> {
        let client = Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(Policy::none())
            .build()
            .map_err(|_| "HTTP client unavailable")?;
        let req = client
            .get(format!("{}/{path}", self.base))
            .query(query)
            .header("User-Agent", "agent-devops-kit");
        let req = if service == "jenkins" {
            req.basic_auth(&self.user, Some(token))
        } else {
            req.bearer_auth(token)
        };
        let response = req.send().await.map_err(|_| "connection or TLS failed")?;
        match response.status().as_u16() {
            200 => (),
            401 => return Err("401 access denied, check credentials or SSO"),
            403 => return Err("403 access denied, check permissions, SSO or rate limits"),
            404 => return Err("404 check resource, visibility and base path"),
            300..=399 => return Err("redirect blocked, check base path or SSO"),
            429 => return Err("429 rate limited"),
            _ => return Err("unexpected API status, check host and base path"),
        }
        Self::decode(response).await
    }

    pub async fn decode(mut response: reqwest::Response) -> Result<Value> {
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "response interrupted")? {
            if data.len() + chunk.len() > 512 * 1024 {
                return Err("response too large");
            }
            data.extend_from_slice(&chunk)
        }
        serde_json::from_slice(&data).map_err(|_| "expected JSON, check SSO")
    }

    pub async fn verify(&self, service: &str, token: &str) -> Result<()> {
        let path = match service {
            "jenkins" => "whoAmI/api/json",
            "jira" => "rest/api/2/myself",
            "confluence" => "rest/api/user/current",
            "github" => "user",
            "sonar" => "api/authentication/validate",
            _ => return Err("unknown service"),
        };
        let v = self.get(service, token, path, &[]).await?;
        let valid = match service {
            "jenkins" => v["authenticated"] == true && v["name"] == self.user,
            "jira" => v["name"].as_str().is_some_and(|s| !s.is_empty()),
            "confluence" => v["type"] == "known",
            "github" => v["login"].as_str().is_some_and(|s| !s.is_empty()),
            "sonar" => v["valid"] == true,
            _ => false,
        };
        if !valid {
            return Err("identity not confirmed");
        }
        Ok(())
    }
}

async fn enroll(service: &str, renew: bool) -> Result<bool> {
    let existing = Connection::load(service)?;
    if renew && existing.is_none() {
        return Err("service not configured");
    }
    let (c, changed) = if let Some(c) = existing {
        if renew {
            (c, false)
        } else {
            match ask(&format!("{service} {} [Enter=reuse, edit, skip]", c.base))?.as_str() {
                "" => (c, false),
                "edit" => (new_connection(service)?, true),
                "skip" => return Ok(false),
                _ => return Err("invalid choice"),
            }
        }
    } else {
        if ask(&format!("Configure {service}? [y/N]"))? != "y" {
            return Ok(false);
        }
        (new_connection(service)?, true)
    };
    eprintln!("{service} → {}", c.base);
    let key = c.key(service);
    let current = key.load()?;
    let replace = renew || current.is_none();
    let token = if replace {
        Entry::prompt()?
    } else {
        current.unwrap()
    };
    c.verify(service, &token).await?;
    if replace {
        key.save(&token)?
    }
    if changed {
        let dir = directory()?;
        let mut file = tempfile::NamedTempFile::new_in(&dir).map_err(|_| "cannot create config")?;
        serde_json::to_writer(&mut file, &c).map_err(|_| "cannot write config")?;
        file.persist(dir.join(format!("{service}.json")))
            .map_err(|_| "cannot save config")?;
    }
    eprintln!("{service}: verified");
    Ok(true)
}

fn new_connection(service: &str) -> Result<Connection> {
    let base = normalize(&ask(if service == "github" {
        "HTTPS API base (e.g. https://api.github.com):"
    } else {
        "HTTPS base including context path:"
    })?)?;
    let user = if service == "jenkins" {
        ask("Jenkins user ID:")?
    } else {
        String::new()
    };
    if service == "jenkins" && (user.is_empty() || user.contains(':')) {
        return Err("invalid user ID");
    }
    Ok(Connection { base, user })
}

pub async fn setup(renew: Option<&str>) -> Result<()> {
    eprintln!("Profile {}", crate::profile::current());
    match crate::policy::current() {
        Ok(policy) => eprintln!("Local write policy {policy}"),
        Err(error) => eprintln!("{error}"),
    }
    if !io::stdin().is_terminal() {
        return Err("private terminal required");
    }
    let dir = directory()?;
    fs::create_dir_all(&dir).map_err(|_| "cannot create config directory")?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("setup.lock"))
        .map_err(|_| "cannot open lock")?;
    fs2::FileExt::try_lock_exclusive(&lock).map_err(|_| "setup already running")?;
    if let Some(service) = renew {
        return crate::audit::cli("renew", service, enroll(service, true).await).map(drop);
    }
    let mut failed = false;
    let mut verified = Vec::new();
    for service in SERVICES {
        let result = enroll(service, false).await;
        if matches!(result, Ok(true)) {
            verified.push(service);
        }
        if matches!(result, Ok(false)) {
            continue;
        }
        if let Err(e) = crate::audit::cli("setup", service, result) {
            eprintln!("{service}: {e}");
            failed = true;
        }
    }
    drop(lock);
    if !verified.is_empty() {
        let alias = ask("Discover project [alias or Enter=skip]")?;
        if !alias.is_empty() {
            crate::project::discover(&alias, &verified).await?;
        }
    }
    if failed {
        return Err("some services could not be verified");
    }
    Ok(())
}

#[test]
fn canonical_hosts() {
    assert_eq!(
        normalize("https://EXAMPLE.org/jira/").unwrap(),
        "https://example.org/jira"
    );
    for url in [
        "http://example.org",
        "https://u:p@example.org",
        "https://example.org/?x",
        "https://example.org/#x",
    ] {
        assert!(normalize(url).is_err())
    }
}

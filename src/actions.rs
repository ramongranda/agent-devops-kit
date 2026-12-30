//! Compact GitHub Actions reads. Signed download URLs stay inside this module.
use crate::{
    config::{Connection, Result},
    log::Filter,
    read::segment,
};
use reqwest::{Client, Url, header, redirect::Policy};
use rmcp::schemars;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Deserialize, schemars::JsonSchema)]
struct Repository {
    owner: String,
    repo: String,
}
impl Repository {
    fn path(&self) -> Result<String> {
        Ok(format!(
            "repos/{}/{}/actions",
            segment(&self.owner)?,
            segment(&self.repo)?
        ))
    }
}
#[derive(Deserialize, schemars::JsonSchema)]
pub struct Runs {
    #[serde(flatten)]
    repository: Repository,
    branch: Option<String>,
    head_sha: Option<String>,
    page: Option<u32>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Jobs {
    #[serde(flatten)]
    repository: Repository,
    run: u64,
    page: Option<u32>,
    /// Hide successful and skipped jobs in this page.
    #[serde(default)]
    failures_only: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Logs {
    #[serde(flatten)]
    repository: Repository,
    job: u64,
    /// Optional step number from github_jobs. Omit for the entire job.
    step: Option<u32>,
    #[serde(flatten)]
    filter: Filter,
}

fn connect() -> Result<(Connection, amk_vault::Secret)> {
    let c = Connection::load("github")?.ok_or("configure GitHub first")?;
    let token = tokio::task::block_in_place(|| c.token("github"))?;
    Ok((c, token))
}

const PAGE_SIZE: u64 = 10;
async fn list(
    path: &str,
    page: Option<u32>,
    filters: &[(&str, &str)],
    field: &str,
) -> Result<(Vec<Value>, Option<u32>)> {
    let page = page.unwrap_or(1);
    if page == 0 {
        return Err("page starts at 1");
    }
    let (c, token) = connect()?;
    let page_text = page.to_string();
    let size = PAGE_SIZE.to_string();
    let mut query = filters.to_vec();
    query.extend([("page", page_text.as_str()), ("per_page", size.as_str())]);
    let mut response = c.get("github", &token, path, &query).await?;
    let total = response["total_count"]
        .as_u64()
        .ok_or("missing total count")?;
    let items = response[field]
        .as_array_mut()
        .ok_or("invalid Actions response")?;
    let next = if !items.is_empty() && u64::from(page) * PAGE_SIZE < total {
        page.checked_add(1)
    } else {
        None
    };
    items.truncate(PAGE_SIZE as usize);
    Ok((std::mem::take(items), next))
}
fn name(v: &Value) -> String {
    v.as_str().unwrap_or("").chars().take(120).collect()
}
fn failed(v: &Value) -> bool {
    matches!(
        v["conclusion"].as_str(),
        Some(
            "failure" | "timed_out" | "cancelled" | "action_required" | "startup_failure" | "stale"
        )
    )
}
pub(crate) async fn latest(owner: &str, repo: &str, branch: Option<&str>) -> Result<u64> {
    let (c, token) = connect()?;
    let mut params = vec![("per_page", "1")];
    if let Some(b) = branch {
        params.push(("branch", b));
    }
    let path = format!("repos/{}/{}/actions/runs", segment(owner)?, segment(repo)?);
    let response = c.get("github", &token, &path, &params).await?;
    let first = &response["workflow_runs"][0];
    if branch.is_some_and(|b| first["head_branch"] != b) {
        return Err("unexpected workflow branch");
    }
    first["id"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or("no matching workflow run")
}
impl Runs {
    pub async fn run(self) -> Result<String> {
        let mut filters = Vec::new();
        if let Some(branch) = self.branch.as_deref() {
            if branch.trim().is_empty()
                || branch.len() > 255
                || branch.chars().any(char::is_control)
            {
                return Err("invalid branch");
            }
            filters.push(("branch", branch))
        }
        if let Some(sha) = self.head_sha.as_deref() {
            if sha.len() != 40 || !sha.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err("expected full commit SHA");
            }
            filters.push(("head_sha", sha))
        }
        let path = format!("{}/runs", self.repository.path()?);
        let (items, next) = list(&path, self.page, &filters, "workflow_runs").await?;
        let runs:Vec<_>=items.iter().map(|r|json!({"run":r["id"],"name":name(&r["name"]),"branch":name(&r["head_branch"]),"sha":r["head_sha"],"status":r["status"],"conclusion":r["conclusion"]})).collect();
        Ok(json!({"runs":runs,"next_page":next}).to_string())
    }
}
impl Jobs {
    pub fn failures(owner: String, repo: String, run: u64) -> Self {
        Self {
            repository: Repository { owner, repo },
            run,
            page: None,
            failures_only: true,
        }
    }
    pub async fn run(self) -> Result<String> {
        let path = format!("{}/runs/{}/jobs", self.repository.path()?, self.run);
        let (items, next) = list(&path, self.page, &[], "jobs").await?;
        let mut jobs = vec![];
        for j in items {
            let mut steps = j["steps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|s| failed(s));
            let failures:Vec<_>=steps.by_ref().take(8).map(|s|json!({"step":s["number"],"name":name(&s["name"]),"conclusion":s["conclusion"]})).collect();
            if self.failures_only && !failed(&j) && failures.is_empty() {
                continue;
            }
            jobs.push(json!({"job":j["id"],"name":name(&j["name"]),"status":j["status"],"conclusion":j["conclusion"],"failed_steps":failures,"more_failures":steps.next().is_some()}));
        }
        Ok(json!({"run":self.run,"jobs":jobs,"next_page":next}).to_string())
    }
}

fn allowed(api: &Url, url: &Url, extra: &str) -> bool {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    if api.origin() == url.origin() {
        return true;
    }
    let host = url.host_str().unwrap_or_default();
    if api.host_str() == Some("api.github.com")
        && url.port().is_none()
        && (host.ends_with(".blob.core.windows.net")
            || host.ends_with(".actions.githubusercontent.com"))
    {
        return true;
    }
    extra
        .split(',')
        .filter_map(|s| Url::parse(s.trim()).ok())
        .any(|u| {
            u.path() == "/"
                && u.query().is_none()
                && u.fragment().is_none()
                && u.username().is_empty()
                && u.password().is_none()
                && u.origin() == url.origin()
        })
}
fn client() -> Result<Client> {
    Client::builder()
        .user_agent("agent-devops-kit")
        .timeout(Duration::from_secs(20))
        .redirect(Policy::none())
        .referer(false)
        .build()
        .map_err(|_| "HTTPS client unavailable")
}
const LIMIT: usize = 8 * 1024 * 1024;
async fn download(api: Url, token: &str) -> Result<String> {
    let response = client()?
        .get(api.clone())
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| "GitHub connection failed")?;
    let mut response = match response.status().as_u16() {
        200 => response,
        302 => {
            let url = response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| api.join(s).ok())
                .ok_or("invalid Actions redirect")?;
            if !allowed(
                &api,
                &url,
                &std::env::var("ADK_ACTIONS_LOG_ORIGINS").unwrap_or_default(),
            ) {
                return Err("unapproved download origin, check ADK_ACTIONS_LOG_ORIGINS");
            }
            // A signed location must never receive API headers, cookies or a referrer.
            let file = client()?
                .get(url)
                .send()
                .await
                .map_err(|_| "log download failed")?;
            if file.status() != 200 {
                return Err("log download unavailable or expired");
            }
            file
        }
        401 | 403 => return Err("check Actions read permissions or rate limit"),
        404 | 410 => return Err("log unavailable, expired or unsupported on this server"),
        429 => return Err("GitHub rate limited"),
        _ => return Err("unexpected GitHub log response"),
    };
    let kind = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim();
    if !matches!(kind, "text/plain" | "application/octet-stream") {
        return Err("expected plain text log");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "log interrupted")? {
        if bytes.len() + chunk.len() > LIMIT {
            return Err("log exceeds 8 MiB, request one step");
        }
        bytes.extend_from_slice(&chunk)
    }
    let text = String::from_utf8(bytes).map_err(|_| "expected UTF-8 log")?;
    if text.contains('\0') {
        return Err("binary log refused");
    }
    Ok(text)
}
impl Logs {
    pub fn first(owner: String, repo: String, job: u64, step: Option<u32>) -> Self {
        Self {
            repository: Repository { owner, repo },
            job,
            step,
            filter: Filter::default(),
        }
    }
    pub async fn run(self) -> Result<String> {
        self.filter.validate()?;
        if self.job == 0 || self.step == Some(0) {
            return Err("expected positive job ID and step number");
        }
        let suffix = self.step.map(|n| format!("/steps/{n}")).unwrap_or_default();
        let path = format!("{}/jobs/{}{suffix}/logs", self.repository.path()?, self.job);
        let (c, token) = connect()?;
        let url = Url::parse(&format!("{}/{path}", c.base)).map_err(|_| "invalid API base")?;
        let slot = self.filter.slot(&c, "github", &token, json!(path));
        if let Some(page) = self.filter.cached(&slot) {
            return Ok(page);
        }
        let text = download(url, &token).await?;
        let mut summary = self
            .filter
            .summary(text.trim_start_matches('\u{feff}'), &token, true);
        summary["job"] = json!(self.job);
        summary["step"] = json!(self.step);
        Ok(self.filter.finish(&slot, summary, &token))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restrict_downloads() {
        let api = Url::parse("https://git.example.org/api/v3").unwrap();
        let extra = "https://store.example.org:8443";
        for s in [
            "https://git.example.org/file",
            "https://store.example.org:8443/file?sig=example",
        ] {
            assert!(allowed(&api, &Url::parse(s).unwrap(), extra))
        }
        for s in [
            "http://git.example.org",
            "https://u@git.example.org",
            "https://store.example.org",
            "https://git.example.org.evil.test",
            "https://x.blob.core.windows.net",
        ] {
            assert!(!allowed(&api, &Url::parse(s).unwrap(), extra))
        }
        let public = Url::parse("https://api.github.com").unwrap();
        assert!(allowed(
            &public,
            &Url::parse("https://x.blob.core.windows.net/log").unwrap(),
            ""
        ));
        assert!(!allowed(
            &public,
            &Url::parse("https://x.blob.core.windows.net.evil.example").unwrap(),
            ""
        ));
    }
}

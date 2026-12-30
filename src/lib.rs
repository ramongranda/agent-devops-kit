//! Direct Jenkins adapter. Only trusted local code supplies connection details.
use reqwest::{Client, Url, redirect::Policy};
use serde::Deserialize;
use std::time::Duration;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Build {
    pub number: u64,
    pub building: bool,
    pub result: Option<String>,
    pub duration: u64,
}

fn job_url(base: &str, user: &str, token: &str, job: &str) -> Result<Url, &'static str> {
    let mut url = Url::parse(base).map_err(|_| "invalid URL")?;
    let test_local = cfg!(test) && url.scheme() == "http" && url.host_str() == Some("127.0.0.1");
    if (url.scheme() != "https" && !test_local)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("expected HTTPS base URL");
    }
    if user.is_empty() || user.contains(':') || token.is_empty() {
        return Err("missing or invalid credentials");
    }
    {
        let mut path = url.path_segments_mut().map_err(|_| "invalid host")?;
        path.pop_if_empty();
        for part in job.split('/') {
            if part.is_empty()
                || matches!(part, "." | "..")
                || part.contains(['%', '\\', '?', '#'])
                || part.chars().any(char::is_control)
            {
                return Err("invalid job");
            }
            path.push("job").push(part);
        }
    }
    Ok(url)
}

async fn fetch(url: Url, user: &str, token: &str) -> Result<reqwest::Response, &'static str> {
    let response = Client::builder()
        .timeout(Duration::from_secs(12))
        .redirect(Policy::none())
        .build()
        .map_err(|_| "client unavailable")?
        .get(url)
        .basic_auth(user, Some(token))
        .send()
        .await
        .map_err(|_| "connection failed")?;
    match response.status().as_u16() {
        200 => (),
        401 | 403 => return Err("access denied"),
        404 => return Err("build unavailable"),
        _ => return Err("unexpected Jenkins status"),
    }
    Ok(response)
}

async fn bounded(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>, &'static str> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "read failed")? {
        if bytes.len() + chunk.len() > limit {
            return Err("response too large");
        }
        bytes.extend_from_slice(&chunk)
    }
    Ok(bytes)
}

pub async fn build_revision(
    base: &str,
    user: &str,
    token: &str,
    job: &str,
    number: u64,
) -> Result<serde_json::Value, &'static str> {
    let mut url = build_url(base, user, token, job, number)?;
    url.path_segments_mut()
        .map_err(|_| "invalid host")?
        .extend(["api", "json"]);
    url.query_pairs_mut().append_pair("tree","number,building,result,duration,previousBuild[number],actions[lastBuiltRevision[SHA1,branch[name]]],changeSets[items[commitId,msg]{0,6}]{0,2}");
    let bytes = bounded(fetch(url, user, token).await?, 128 * 1024).await?;
    serde_json::from_slice(&bytes).map_err(|_| "invalid Jenkins response")
}

fn build_url(
    base: &str,
    user: &str,
    token: &str,
    job: &str,
    number: u64,
) -> Result<Url, &'static str> {
    let mut url = job_url(base, user, token, job)?;
    url.path_segments_mut()
        .map_err(|_| "invalid host")?
        .push(&number.to_string());
    Ok(url)
}

pub async fn latest_build(
    base: &str,
    user: &str,
    token: &str,
    job: &str,
) -> Result<u64, &'static str> {
    let mut url = job_url(base, user, token, job)?;
    url.path_segments_mut()
        .map_err(|_| "invalid host")?
        .extend(["api", "json"]);
    url.query_pairs_mut()
        .append_pair("tree", "lastBuild[number]");
    let data = bounded(fetch(url, user, token).await?, 16384).await?;
    let v: serde_json::Value =
        serde_json::from_slice(&data).map_err(|_| "invalid Jenkins response")?;
    v["lastBuild"]["number"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or("no Jenkins build")
}
pub async fn build_status(
    base: &str,
    user: &str,
    token: &str,
    job: &str,
    number: u64,
) -> Result<Build, &'static str> {
    let mut url = build_url(base, user, token, job, number)?;
    url.path_segments_mut()
        .map_err(|_| "invalid host")?
        .extend(["api", "json"]);
    url.query_pairs_mut()
        .append_pair("tree", "number,building,result,duration");
    let bytes = bounded(fetch(url, user, token).await?, 16384).await?;
    serde_json::from_slice(&bytes).map_err(|_| "invalid Jenkins response")
}

pub struct LogChunk {
    pub text: String,
    pub next: u64,
    pub more: bool,
}

pub async fn progressive_log(
    base: &str,
    user: &str,
    token: &str,
    job: &str,
    number: u64,
    start: u64,
) -> Result<LogChunk, &'static str> {
    let mut url = build_url(base, user, token, job, number)?;
    url.path_segments_mut()
        .map_err(|_| "invalid host")?
        .extend(["logText", "progressiveText"]);
    url.query_pairs_mut()
        .append_pair("start", &start.to_string());
    let response = fetch(url, user, token).await?;
    let header = |key: &str| response.headers().get(key).and_then(|v| v.to_str().ok());
    if header("content-type").is_none_or(|s| s.split(';').next() != Some("text/plain")) {
        return Err("expected plain Jenkins log");
    }
    // Raw Jenkins offsets can differ from the length of the decoded response.
    let next = header("x-text-size")
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|n| *n >= start)
        .ok_or("invalid Jenkins cursor")?;
    let more = header("x-more-data").is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let bytes = bounded(response, 8 * 1024 * 1024).await?;
    let text = String::from_utf8(bytes).map_err(|_| "expected UTF-8 log")?;
    Ok(LogChunk { text, next, more })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    #[tokio::test]
    async fn direct_api() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/ci/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = vec![];
            while !bytes.ends_with(b"\r\n\r\n") {
                bytes.push(socket.read_u8().await.unwrap())
            }
            let request = String::from_utf8(bytes).unwrap();
            assert!(request.starts_with("GET /ci/job/team/job/demo%20app/42/api/json?tree=number%2Cbuilding%2Cresult%2Cduration HTTP/1.1"));
            assert!(request.contains("authorization: Basic dTpw\r\n"));
            socket.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"number\":42,\"building\":false,\"result\":\"FAILURE\",\"duration\":7}").await.unwrap();
        });
        let result = build_status(&base, "u", "p", "team/demo app", 42).await;
        server.await.unwrap();
        assert_eq!(result.unwrap().result.as_deref(), Some("FAILURE"));
    }
    #[tokio::test]
    async fn rejects_unsafe_inputs() {
        assert_eq!(
            build_status("http://example.org", "u", "p", "demo", 1)
                .await
                .unwrap_err(),
            "expected HTTPS base URL"
        );
        assert_eq!(
            build_status("https://example.org", "u", "p", "../demo", 1)
                .await
                .unwrap_err(),
            "invalid job"
        );
    }
}

//! Compare complete revisions only. Keep commit messages out of MCP responses.
use crate::config::{Connection, Result};
use regex::Regex;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::LazyLock};

pub(crate) fn is_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64)
        && s.bytes().all(|b| b.is_ascii_hexdigit())
        && !s.bytes().all(|b| b == b'0')
}

fn sha(v: &Value, token: &str) -> Option<String> {
    v.as_str()
        .filter(|s| is_sha(s) && !s.contains(token))
        .map(str::to_ascii_lowercase)
}

fn branch<'a>(s: &'a str, token: &str) -> Option<&'a str> {
    (!s.is_empty()
        && s.len() <= 240
        && !s.contains(token)
        && !s.chars().any(|c| c.is_control() || c.is_whitespace()))
    .then_some(s)
}

fn keys(text: &str, token: &str, keys: &mut BTreeSet<String>) {
    static KEY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b[A-Z][A-Z0-9_]{1,30}-[1-9][0-9]{0,15}\b").unwrap());
    if !text.contains(token) {
        for m in KEY.find_iter(text) {
            keys.insert(m.as_str().into());
            if keys.len() > 5 {
                break;
            }
        }
    }
}

fn metadata(out: &mut Value, git_branch: Option<&str>, mut issues: BTreeSet<String>, token: &str) {
    if let Some(b) = git_branch {
        out["branch"] = json!(b);
        keys(b, token, &mut issues);
    }
    if !issues.is_empty() {
        out["issue_keys"] = json!(issues.into_iter().take(6).collect::<Vec<_>>());
    }
}

pub fn github(v: &Value, run: u64, token: &str) -> Result<Value> {
    if v["id"].as_u64().is_some_and(|id| id != run) {
        return Err("unexpected workflow run");
    }
    let mut out = json!({"run":run,"status":crate::read::short(&v["status"]),"conclusion":crate::read::short(&v["conclusion"])});
    let mut issues = BTreeSet::new();
    if let Some(id) = sha(&v["head_sha"], token) {
        if v["head_commit"]["id"].is_null()
            || sha(&v["head_commit"]["id"], token).as_ref() == Some(&id)
        {
            keys(
                v["head_commit"]["message"].as_str().unwrap_or_default(),
                token,
                &mut issues,
            );
        }
        out["sha"] = json!(id);
    }
    metadata(
        &mut out,
        v["head_branch"].as_str().and_then(|b| branch(b, token)),
        issues,
        token,
    );
    Ok(out)
}

fn checkout(v: &Value, token: &str) -> (Option<String>, Option<String>) {
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    for a in v["actions"].as_array().into_iter().flatten() {
        let rev = &a["lastBuiltRevision"];
        if rev.is_null() {
            continue;
        }
        let Some(id) = sha(&rev["SHA1"], token) else {
            return (None, None);
        };
        ids.insert(id);
        for b in rev["branch"].as_array().into_iter().flatten() {
            if let Some(name) = b["name"].as_str().and_then(|s| branch(s, token)) {
                names.insert(
                    ["refs/heads/", "refs/remotes/origin/", "origin/"]
                        .iter()
                        .find_map(|p| name.strip_prefix(p))
                        .unwrap_or(name)
                        .to_owned(),
                );
            }
        }
    }
    if ids.len() != 1 {
        return (None, None);
    }
    (
        ids.pop_first(),
        if names.len() == 1 {
            names.pop_first()
        } else {
            None
        },
    )
}

pub async fn jenkins(c: &Connection, token: &str, job: &str, build: u64) -> Result<Value> {
    let fetch = |n| agent_devops_kit::build_revision(&c.base, &c.user, token, job, n);
    let v = match fetch(build).await {
        Ok(v) => v,
        Err("response too large" | "unexpected Jenkins status") => {
            let b = agent_devops_kit::build_status(&c.base, &c.user, token, job, build).await?;
            return Ok(
                json!({"build":b.number,"result":b.result,"duration_ms":b.duration,"running":b.building}),
            );
        }
        Err(e) => return Err(e),
    };
    let b: agent_devops_kit::Build =
        serde_json::from_value(v.clone()).map_err(|_| "invalid build")?;
    if b.number != build {
        return Err("unexpected build");
    }
    let mut out =
        json!({"build":build,"running":b.building,"result":b.result,"duration_ms":b.duration});
    let (id, name) = checkout(&v, token);
    if let Some(id) = &id {
        out["sha"] = json!(id);
    }
    let mut issues = BTreeSet::new();
    let mut changes = Vec::new();
    if v["changeSets"]
        .as_array()
        .is_some_and(|sets| sets.len() > 1)
    {
        out["more_changes"] = json!(true);
    }
    for item in v["changeSets"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|s| s["items"].as_array().into_iter().flatten())
        .take(6)
    {
        if let Some(commit) = sha(&item["commitId"], token) {
            if changes.len() == 5 {
                out["more_changes"] = json!(true);
                break;
            }
            keys(item["msg"].as_str().unwrap_or_default(), token, &mut issues);
            changes.push(commit);
        } else {
            out["more_changes"] = json!(true);
        }
    }
    if !changes.is_empty() {
        out["changes"] = json!(changes);
    }
    metadata(&mut out, name.as_deref(), issues, token);
    if matches!(b.result.as_deref(), Some("FAILURE" | "UNSTABLE"))
        && let Some(n) = v["previousBuild"]["number"]
            .as_u64()
            .filter(|n| *n > 0 && *n < build)
        && let Ok(prev) = fetch(n).await
        && prev["number"] == n
    {
        let (old, old_branch) = checkout(&prev, token);
        out["previous"] = json!({"build":n,"result":crate::read::short(&prev["result"]),"sha":old,"branch":old_branch});
        if prev["result"] == "SUCCESS"
            && name.is_some()
            && name == old_branch
            && old.is_some()
            && id.is_some()
        {
            if old != id
                && changes.len() == 1
                && changes.first() == id.as_ref()
                && out["more_changes"] != true
            {
                out["candidate_commit"] = json!(id);
            }
            out["since_success"] = json!(if old == id {
                "same_commit"
            } else {
                "changed_commit"
            });
        }
    }
    Ok(out)
}

// Bind the gate to the analysis ID. Never attach a revision from one request
// to an unpinned project status fetched by another request.
pub async fn gate(
    c: &Connection,
    token: &str,
    params: &[(&str, &str)],
) -> Result<(Value, Option<String>)> {
    let mut query = vec![("project", params[0].1), ("ps", "1")];
    query.extend_from_slice(&params[1..]);
    let path = "api/qualitygates/project_status";
    if let Ok(v) = c
        .get("sonar", token, "api/project_analyses/search", &query)
        .await
        && let Some(key) = v["analyses"][0]["key"]
            .as_str()
            .filter(|k| !k.is_empty() && k.len() <= 128)
        && let Some(id) = sha(&v["analyses"][0]["revision"], token)
        && let Ok(status) = c.get("sonar", token, path, &[("analysisId", key)]).await
    {
        return Ok((status, Some(id)));
    }
    Ok((c.get("sonar", token, path, params).await?, None))
}

pub fn compare(e: &Value) -> Value {
    let mut result = json!({});
    let sources = ["jenkins", "github", "sonar"]
        .into_iter()
        .filter(|s| e.get(*s).is_some())
        .count();
    for field in ["sha", "branch"] {
        let values: Vec<_> = ["jenkins", "github", "sonar"]
            .into_iter()
            .filter_map(|s| e[s][field].as_str())
            .collect();
        result[field] = json!(if values.len() < 2 {
            "unknown"
        } else if values.iter().any(|v| *v != values[0]) {
            "mismatch"
        } else if values.len() == sources {
            "match"
        } else {
            "unknown"
        });
    }
    result
}

pub fn unique_issue(e: &Value) -> Option<String> {
    let keys: BTreeSet<_> = ["jenkins", "github"]
        .into_iter()
        .flat_map(|s| e[s]["issue_keys"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    if keys.len() != 1 || e["jenkins"]["more_changes"] == true {
        return None;
    }
    keys.first().map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_revisions_and_partial_data() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let mut e = json!({"jenkins":{"sha":a,"branch":"main"},"github":{"sha":b,"branch":"main"}});
        assert_eq!(compare(&e), json!({"sha":"mismatch","branch":"match"}));
        e["github"]["sha"] = json!(a);
        e["github"]["branch"] = json!("Main");
        assert_eq!(compare(&e), json!({"sha":"match","branch":"mismatch"}));
        e["sonar"] = json!({"status":"OK"});
        assert_eq!(compare(&e)["sha"], "unknown");
        assert_eq!(sha(&json!("abcdef"), "secret"), None);
        assert_eq!(sha(&json!("0".repeat(40)), "secret"), None);
        assert_eq!(sha(&json!("A".repeat(40)), "secret"), Some(a));
    }
    #[test]
    fn multiple_checkouts_are_ambiguous() {
        let actions = json!({"actions":[{"lastBuiltRevision":{"SHA1":"a".repeat(40)}},{"lastBuiltRevision":{"SHA1":"b".repeat(40)}}]});
        assert_eq!(checkout(&actions, "secret"), (None, None));
    }
    #[test]
    fn discovery_is_bounded_and_ignores_conflicting_metadata() {
        let v = json!({"head_sha":"a".repeat(40),"head_branch":"feature/ABC-123-fix","head_commit":{"id":"b".repeat(40),"message":"DEF-9"}});
        let run = github(&v, 1, "secret").unwrap();
        assert_eq!(run["issue_keys"], json!(["ABC-123"]));
        let mut evidence = json!({"github":run,"jenkins":{"issue_keys":["ABC-123"]}});
        assert_eq!(unique_issue(&evidence).as_deref(), Some("ABC-123"));
        evidence["jenkins"]["issue_keys"] = json!(["DEF-9"]);
        assert_eq!(unique_issue(&evidence), None);
        let v = json!({"head_sha":"a".repeat(40),"head_branch":"feature/secret","head_commit":{"message":"secret ABC-1"}});
        assert!(github(&v, 1, "secret").unwrap().get("issue_keys").is_none());
    }
}

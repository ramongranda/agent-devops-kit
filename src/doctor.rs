//! CLI-only diagnostics. Only fixed labels, local errors and permission flags reach stdout.
use crate::{
    archive,
    config::{Connection, Result, SERVICES},
    install,
    read::segment,
};
use serde::Serialize;

const USAGE: &str = "doctor [jenkins|jira|confluence|github|sonar] [--repo OWNER/REPO] [--json]";

#[derive(Serialize)]
struct Check {
    name: &'static str,
    status: &'static str,
    detail: String,
}

impl Check {
    fn new(name: &'static str, status: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status,
            detail: detail.into(),
        }
    }
}

fn options(args: &[String]) -> Result<(Option<&'static str>, Option<&str>, bool)> {
    let (mut service, mut repo, mut json) = (None, None, false);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" if !json => json = true,
            "--repo" if repo.is_none() => {
                let value = args.next().ok_or(USAGE)?.as_str();
                let (owner, name) = value.split_once('/').ok_or(USAGE)?;
                segment(owner)?;
                segment(name)?;
                repo = Some(value);
            }
            name if service.is_none() => {
                service = Some(*SERVICES.iter().find(|s| **s == name).ok_or(USAGE)?)
            }
            _ => return Err(USAGE),
        }
    }
    if repo.is_some() && service.is_some_and(|s| s != "github") {
        return Err(USAGE);
    }
    Ok((service, repo, json))
}

async fn permissions(
    c: &Connection,
    service: &str,
    token: &str,
    repo: Option<&str>,
) -> Result<String> {
    let get = |path, query| c.get(service, token, path, query);
    let invalid = "unexpected permission response";
    let label = match service {
        "jenkins" => {
            let v = get("api/json", &[("tree", "mode")]).await?;
            if !v["mode"].is_string() {
                return Err(invalid);
            }
            "read Jenkins root"
        }
        "jira" => {
            let v = get(
                "rest/api/2/mypermissions",
                &[(
                    "permissions",
                    "BROWSE_PROJECTS,EDIT_ISSUES,ADD_COMMENTS,TRANSITION_ISSUES",
                )],
            )
            .await?;
            let permissions = v["permissions"].as_object().ok_or(invalid)?;
            let flag = |key: &str| {
                permissions
                    .get(key)
                    .and_then(|p| p["havePermission"].as_bool())
            };
            match flag("BROWSE_PROJECTS") {
                Some(true) => (),
                Some(false) => return Err("BROWSE_PROJECTS denied"),
                None => return Err(invalid),
            }
            let mut summary = String::from("browse=yes");
            for (key, label) in [
                ("EDIT_ISSUES", "edit"),
                ("ADD_COMMENTS", "comment"),
                ("TRANSITION_ISSUES", "transition"),
            ] {
                summary.push_str(&format!(
                    " {label}={}",
                    match flag(key) {
                        Some(true) => "yes",
                        Some(false) => "no",
                        None => "unknown",
                    }
                ));
            }
            return Ok(summary);
        }
        "confluence" => {
            let v = get("rest/api/space", &[("limit", "1")]).await?;
            if !v["results"].is_array() {
                return Err(invalid);
            }
            "list spaces"
        }
        "github" => {
            if let Some(repo) = repo {
                let path = format!("repos/{repo}/actions/runs");
                let v = get(&path, &[("per_page", "1")]).await?;
                if !v["workflow_runs"].is_array() {
                    return Err(invalid);
                }
                "list Actions runs"
            } else {
                let v = get("user/repos", &[("per_page", "1")]).await?;
                if !v.is_array() {
                    return Err(invalid);
                }
                "list repositories, Actions untested (use --repo OWNER/REPO)"
            }
        }
        "sonar" => {
            let v = get("api/issues/search", &[("ps", "1")]).await?;
            if !v["issues"].is_array() {
                return Err(invalid);
            }
            "search issues"
        }
        _ => return Err(USAGE),
    };
    Ok(label.into())
}

async fn diagnose(service: &'static str, required: bool, repo: Option<&str>) -> Check {
    let fail = |stage: &str, e: &str| Check::new(service, "error", format!("{stage}: {e}"));
    let c = match Connection::load(service) {
        Ok(Some(c)) => c,
        Ok(None) => {
            return Check::new(
                service,
                if required { "error" } else { "skip" },
                "not configured, run setup",
            );
        }
        Err(e) => return fail("config", e),
    };
    let token = match tokio::task::block_in_place(|| c.token(service)) {
        Ok(token) => token,
        Err(e) => return fail("AMK", e),
    };
    if let Err(e) = c.verify(service, &token).await {
        return fail("AMK ok, identity", e);
    }
    match permissions(&c, service, &token, repo).await {
        Ok(label) => Check::new(service, "ok", format!("AMK and identity ok, {label}")),
        Err(e) => fail("AMK and identity ok, permissions", e),
    }
}

pub async fn run(args: &[String]) -> Result<bool> {
    let (selected, repo, json) = options(args)?;
    let mut checks = vec![];
    if selected.is_none() {
        for client in install::CLIENTS {
            checks.push(match install::registered(client) {
                Ok(true) => Check::new(client, "ok", "registered"),
                Ok(false) => Check::new(client, "skip", "not registered"),
                Err(e) => Check::new(client, "error", e),
            });
        }
    }
    let mut tasks = vec![];
    for service in SERVICES {
        if selected.is_some_and(|s| s != service) {
            continue;
        }
        let required = selected.is_some() || (service == "github" && repo.is_some());
        let target = repo.map(String::from);
        tasks.push(tokio::spawn(async move {
            diagnose(service, required, target.as_deref()).await
        }));
    }
    let mut configured = false;
    for task in tasks {
        let check = task.await.map_err(|_| "diagnostic interrupted")?;
        configured |= check.status != "skip";
        if check.status != "skip" {
            crate::audit::diagnostic(check.name, check.status == "ok");
        }
        if check.name == "confluence" && check.status != "skip" {
            checks.push(match archive::root().await {
                Ok(path) if std::fs::read_dir(path).is_ok() => {
                    Check::new("markdown", "ok", "AMK directory readable")
                }
                _ => Check::new("markdown", "error", "check AMK_VAULT or global project"),
            });
        }
        checks.push(check);
    }
    if !configured {
        let probe = amk_vault::Entry::new("doctor", "keyring", "https://probe.invalid", "");
        checks.push(match tokio::task::block_in_place(|| probe.load()) {
            Ok(_) => Check::new("AMK", "ok", "keyring accessible"),
            Err(e) => Check::new("AMK", "error", e),
        });
        checks.push(Check::new(
            "services",
            "error",
            "no services configured, run setup",
        ))
    }
    let policy = crate::policy::current();
    if let Err(e) = policy {
        checks.push(Check::new("policy", "error", e));
    }
    let policy = policy.unwrap_or_default();
    let ok = !checks.iter().any(|c| c.status == "error");
    if json {
        println!(
            "{}",
            serde_json::json!({"profile":crate::profile::current(),"policy":policy,"ok":ok,"checks":checks})
        )
    } else {
        println!(
            "Profile {} local policy {policy}",
            crate::profile::current()
        );
        for check in checks {
            println!("{:11} {:5} {}", check.name, check.status, check.detail)
        }
    }
    Ok(ok)
}

#[test]
fn rejects_ambiguous_or_unsafe_arguments() {
    for args in [
        "--repo a/..",
        "--repo a/b/c",
        "--repo a/b?token",
        "--repo",
        "jira --repo a/b",
        "jira jira",
        "--json --json",
    ] {
        assert!(
            options(
                &args
                    .split_whitespace()
                    .map(String::from)
                    .collect::<Vec<_>>()
            )
            .is_err()
        )
    }
}

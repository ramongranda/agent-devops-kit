use crate::config::{Connection, Result};
use rmcp::schemars;
use serde_json::{Value, json};

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(tag = "service", rename_all = "lowercase")]
pub enum Read {
    Jenkins {
        job: String,
        build: u64,
    },
    Jira {
        issue: String,
    },
    Confluence {
        page: u64,
    },
    Github {
        owner: String,
        repo: String,
        run: u64,
    },
    Sonar {
        project: String,
    },
}
fn segment(s: &str) -> Result<&str> {
    if s.is_empty()
        || matches!(s, "." | "..")
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return Err("invalid resource identifier");
    }
    Ok(s)
}
fn short(v: &Value) -> String {
    v.as_str().unwrap_or("").chars().take(240).collect()
}

impl Read {
    pub async fn run(self) -> Result<String> {
        let service = match self {
            Self::Jenkins { .. } => "jenkins",
            Self::Jira { .. } => "jira",
            Self::Confluence { .. } => "confluence",
            Self::Github { .. } => "github",
            Self::Sonar { .. } => "sonar",
        };
        let c = Connection::load(service)?.ok_or("service disabled, run setup")?;
        let token = tokio::task::block_in_place(|| c.token(service))?;
        let out = match self {
            Self::Jenkins { job, build } => {
                let b =
                    agent_devops_kit::build_status(&c.base, &c.user, &token, &job, build).await?;
                json!({"build":b.number,"running":b.building,"result":b.result,"duration_ms":b.duration})
            }
            Self::Jira { issue } => {
                let v = c
                    .get(
                        service,
                        &token,
                        &format!("rest/api/2/issue/{}", segment(&issue)?),
                        &[("fields", "summary,status,assignee")],
                    )
                    .await?;
                let f = &v["fields"];
                json!({"key":short(&v["key"]),"summary":short(&f["summary"]),"status":short(&f["status"]["name"]),"assignee":short(&f["assignee"]["displayName"])})
            }
            Self::Confluence { page } => {
                let v = c
                    .get(
                        service,
                        &token,
                        &format!("rest/api/content/{page}"),
                        &[("expand", "version")],
                    )
                    .await?;
                json!({"page":page,"title":short(&v["title"]),"version":v["version"]["number"].as_u64()})
            }
            Self::Github { owner, repo, run } => {
                let v = c
                    .get(
                        service,
                        &token,
                        &format!(
                            "repos/{}/{}/actions/runs/{run}",
                            segment(&owner)?,
                            segment(&repo)?
                        ),
                        &[],
                    )
                    .await?;
                json!({"run":run,"status":short(&v["status"]),"conclusion":short(&v["conclusion"]),"sha":short(&v["head_sha"])})
            }
            Self::Sonar { project } => {
                let v = c
                    .get(
                        service,
                        &token,
                        "api/qualitygates/project_status",
                        &[("projectKey", &project)],
                    )
                    .await?;
                let gate = &v["projectStatus"];
                let failed: Vec<_> = gate["conditions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|c| c["status"] == "ERROR")
                    .take(8)
                    .map(|c| short(&c["metricKey"]))
                    .collect();
                json!({"status":short(&gate["status"]),"failed":failed})
            }
        };
        Ok(out.to_string())
    }
}
#[test]
fn rejects_paths() {
    for s in ["..", "x/y", "x%2fy", "x?y"] {
        assert!(segment(s).is_err())
    }
}

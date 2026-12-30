use crate::config::{Connection, Result};
use rmcp::schemars;
use serde_json::{Value, json};

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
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
        branch: Option<String>,
    },
}
pub(crate) fn segment(s: &str) -> Result<&str> {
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
pub(crate) fn short(v: &Value) -> String {
    v.as_str().unwrap_or("").chars().take(240).collect()
}

impl Read {
    pub async fn run(self, options: crate::cache::Options) -> Result<String> {
        self.fetch(options, false).await
    }
    pub async fn diagnostic(self) -> Result<String> {
        self.fetch(Default::default(), true).await
    }
    async fn fetch(self, options: crate::cache::Options, diagnostic: bool) -> Result<String> {
        options.validate()?;
        let service = match self {
            Self::Jenkins { .. } => "jenkins",
            Self::Jira { .. } => "jira",
            Self::Confluence { .. } => "confluence",
            Self::Github { .. } => "github",
            Self::Sonar { .. } => "sonar",
        };
        let c = Connection::load(service)?.ok_or("service disabled, run setup")?;
        let token = tokio::task::block_in_place(|| c.token(service))?;
        if let Self::Confluence { page } = self {
            let (v, id, age) =
                crate::confluence::fetch_page(&c, &token, page, options.max_age_seconds).await?;
            let result = json!({"page":page,"title":short(&v["title"]),"version":v["version"]["number"].as_u64(),"amk":id});
            return Ok(options.reply(result, age));
        }
        let key = serde_json::to_string(&self).map_err(|_| "invalid read request")?;
        let slot = crate::cache::Slot::new(&c, service, &token, &key);
        if let Some((cached, age)) = slot.get(options.max_age_seconds.unwrap_or(0)) {
            return Ok(options.reply(cached, Some(age)));
        }
        let out = match self {
            Self::Jenkins { job, build } => {
                if diagnostic {
                    return crate::revision::jenkins(&c, &token, &job, build)
                        .await
                        .map(|v| v.to_string());
                }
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
                        &[(
                            "fields",
                            if diagnostic {
                                "summary,status"
                            } else {
                                "summary,status,assignee"
                            },
                        )],
                    )
                    .await?;
                let f = &v["fields"];
                if diagnostic {
                    return Ok(json!({"key":short(&v["key"]),"summary":short(&f["summary"]),"status":short(&f["status"]["name"])}).to_string());
                }
                json!({"key":short(&v["key"]),"summary":short(&f["summary"]),"status":short(&f["status"]["name"]),"assignee":short(&f["assignee"]["displayName"])})
            }
            Self::Confluence { .. } => unreachable!(),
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
                if diagnostic {
                    return crate::revision::github(&v, run, &token).map(|v| v.to_string());
                }
                json!({"run":run,"status":short(&v["status"]),"conclusion":short(&v["conclusion"]),"sha":short(&v["head_sha"])})
            }
            Self::Sonar { project, branch } => {
                let mut params = vec![("projectKey", project.as_str())];
                crate::sonar::branch_query(branch.as_deref(), &mut params)?;
                let (v, revision) = if diagnostic {
                    crate::revision::gate(&c, &token, &params).await?
                } else {
                    (
                        c.get(service, &token, "api/qualitygates/project_status", &params)
                            .await?,
                        None,
                    )
                };
                let gate = &v["projectStatus"];
                let failed: Vec<_> = gate["conditions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|c| c["status"] == "ERROR")
                    .take(8)
                    .map(|c| short(&c["metricKey"]))
                    .collect();
                let mut out = json!({"status":short(&gate["status"]),"failed":failed});
                if diagnostic {
                    if let Some(sha) = revision {
                        out["sha"] = json!(sha);
                    }
                    if let Some(branch) = branch {
                        out["branch"] = json!(branch);
                    }
                }
                out
            }
        };
        if options.max_age_seconds.is_some() || options.if_none_match.is_some() {
            slot.put(&out, &token)
        }
        Ok(options.reply(out, None))
    }
}
#[test]
fn rejects_paths() {
    for s in ["..", "x/y", "x%2fy", "x?y"] {
        assert!(segment(s).is_err())
    }
}

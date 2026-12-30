//! Bounded, read-only triage. Optional Jira discovery accepts a single validated issue key.
use crate::{actions, config::Result, log, read::Read};
use rmcp::schemars;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// Local project alias. Uses latest mapped CI runs by default.
    project: Option<String>,
    /// Jenkins build number override for project.
    build: Option<u64>,
    /// GitHub Actions run ID override for project.
    run: Option<u64>,
    jenkins: Option<Build>,
    github: Option<Run>,
    sonar: Option<Project>,
    /// Exact Jira issue key.
    jira: Option<String>,
    /// Read one unambiguous Jira key found in SCM metadata when jira is absent. Defaults to false.
    #[serde(default)]
    lookup_jira: bool,
    /// Include up to two filtered error groups per failed CI run. Defaults to true.
    include_logs: Option<bool>,
    /// Match and record failure fingerprints in the shared AMK vault. Defaults to true.
    history: Option<bool>,
    /// Prepare a local Jira creation draft after checking unresolved duplicates. Human CLI approval required.
    jira_draft: Option<crate::jira::Target>,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Build {
    job: String,
    build: u64,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Run {
    owner: String,
    repo: String,
    run: u64,
}
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Project {
    project: String,
    branch: Option<String>,
}

fn parse(result: Result<String>) -> Result<Value> {
    serde_json::from_str(&result?).map_err(|_| "invalid connector output")
}

fn excerpt(out: &mut Value, result: Result<String>) {
    let Ok(data) = parse(result) else {
        out["log_unavailable"] = json!(true);
        return;
    };
    let groups = data["groups"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    out["errors"] = json!(&groups[..groups.len().min(2)]);
    if groups.len() > 2 || data["more_data"] == true || data["truncated"] == true {
        out["more_log"] = json!(true);
    }
    for key in ["redacted_lines", "oversized_lines"] {
        if let Some(n) = data.get(key) {
            out[key] = n.clone();
        }
    }
}

impl Build {
    async fn inspect(self, logs: bool) -> Result<Value> {
        let mut out = parse(
            Read::Jenkins {
                job: self.job.clone(),
                build: self.build,
            }
            .diagnostic()
            .await,
        )?;
        if out["build"] != self.build {
            return Err("unexpected build");
        }
        if logs && matches!(out["result"].as_str(), Some("FAILURE" | "UNSTABLE")) {
            excerpt(
                &mut out,
                log::Search::first(self.job, self.build).run().await,
            );
        }
        Ok(out)
    }
}
impl Run {
    async fn inspect(self, logs: bool) -> Result<Value> {
        let mut out = parse(
            Read::Github {
                owner: self.owner.clone(),
                repo: self.repo.clone(),
                run: self.run,
            }
            .diagnostic()
            .await,
        )?;
        if !matches!(
            out["conclusion"].as_str(),
            Some("failure" | "timed_out" | "startup_failure" | "action_required")
        ) {
            return Ok(out);
        }
        let Ok(list) = parse(
            actions::Jobs::failures(self.owner.clone(), self.repo.clone(), self.run)
                .run()
                .await,
        ) else {
            out["jobs_unavailable"] = json!(true);
            return Ok(out);
        };
        let jobs = &list["jobs"];
        if !list["next_page"].is_null() || jobs.as_array().is_some_and(|j| j.len() > 1) {
            out["more_jobs"] = json!(true);
        }
        let first = &jobs[0];
        let Some(job) = first["job"].as_u64() else {
            return Ok(out);
        };
        out["job"] = json!(job);
        let step = first["failed_steps"][0]["step"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok());
        if let Some(n) = step {
            out["step"] = json!(n);
        }
        if logs {
            excerpt(
                &mut out,
                actions::Logs::first(self.owner, self.repo, job, step)
                    .run()
                    .await,
            );
        }
        Ok(out)
    }
}

fn correlate(evidence: &Value) -> Value {
    let mut hints = BTreeMap::<&str, Vec<&str>>::new();
    let issue = evidence["jira"]["key"].as_str().filter(|s| !s.is_empty());
    let mut mentions = Vec::new();
    for source in ["jenkins", "github"] {
        let lines: Vec<_> = evidence[source]["errors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| g["text"].as_str())
            .collect();
        if issue.is_some_and(|key| {
            lines.iter().any(|line| {
                line.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
                    .any(|part| part.eq_ignore_ascii_case(key))
            })
        }) {
            mentions.push(source);
        }
        let text = lines.join("\n").to_ascii_lowercase();
        for (category, patterns) in [
            ("compilation", &["compile", "compilation", "compiler"][..]),
            (
                "tests",
                &["test failed", "tests failed", "failed test", "test failure"],
            ),
            ("timeout", &["timed out", "timeout"]),
            ("quality_gate", &["quality gate", "quality_gate"]),
        ] {
            if patterns.iter().any(|p| text.contains(p)) {
                hints.entry(category).or_default().push(source);
            }
        }
    }
    if evidence["sonar"]["status"] == "ERROR" {
        hints.entry("quality_gate").or_default().push("sonar");
    }
    if evidence["github"]["conclusion"] == "timed_out" {
        let sources = hints.entry("timeout").or_default();
        if !sources.contains(&"github") {
            sources.push("github");
        }
    }
    let mut report = json!({"hypotheses":hints});
    if !mentions.is_empty() {
        report["jira_mentions"] = json!(mentions);
    }
    report
}

impl Request {
    async fn expand(
        &mut self,
        m: crate::project::Mapping,
        missing: &mut Vec<&'static str>,
    ) -> Result<()> {
        if self.jenkins.is_some() || self.github.is_some() || self.sonar.is_some() {
            return Err("use project or explicit diagnostic targets separately");
        }
        if self.build.is_some_and(|n| n == 0 || m.jenkins.is_none())
            || self.run.is_some_and(|n| n == 0 || m.github.is_none())
        {
            return Err("expected positive identifier for a mapped CI source");
        }
        if let Some(issue) = &self.jira {
            crate::jira::valid_key(issue)?;
            if issue.split_once('-').map(|(key, _)| key) != m.jira.as_deref() {
                return Err("Jira project mismatch");
            }
        }
        if let Some(target) = &mut self.jira_draft {
            target.bind(m.jira.as_deref().ok_or("no Jira project mapped")?)?;
            target.validate()?;
        }
        let (jenkins, github) = tokio::join!(
            async {
                let job = m.jenkins?;
                let build = match self.build {
                    Some(n) => Ok(n),
                    None => crate::project::latest_build(&job).await,
                };
                Some(build.map(|build| Build { job, build }))
            },
            async {
                let (owner, repo) = m.github.as_deref()?.split_once('/')?;
                let run = match self.run {
                    Some(n) => Ok(n),
                    None => actions::latest(owner, repo, m.branch.as_deref()).await,
                };
                Some(run.map(|run| Run {
                    owner: owner.into(),
                    repo: repo.into(),
                    run,
                }))
            }
        );
        self.jenkins = jenkins.and_then(|r| r.inspect_err(|_| missing.push("jenkins")).ok());
        self.github = github.and_then(|r| r.inspect_err(|_| missing.push("github")).ok());
        self.sonar = m.sonar.map(|project| Project {
            project,
            branch: m.branch,
        });
        Ok(())
    }

    pub async fn run(mut self) -> Result<String> {
        let mut missing = Vec::new();
        let mut jira_scope = None;
        if let Some(alias) = &self.project {
            let mapping = crate::project::load(alias)?;
            jira_scope = mapping.jira.clone();
            self.expand(mapping, &mut missing).await?;
        } else if self.build.is_some() || self.run.is_some() {
            return Err("build and run overrides require project");
        } else if let Some(target) = &self.jira_draft {
            target.validate()?;
        }
        let history = self.history.unwrap_or(true) && crate::history::enabled();
        let resources = json!({"jenkins":self.jenkins.as_ref().map(|b|&b.job),"github":self.github.as_ref().map(|r|(&r.owner,&r.repo)),"sonar":self.sonar.as_ref().map(|p|&p.project)});
        let discover = self.lookup_jira && self.jira.is_none();
        let logs = self.include_logs.unwrap_or(true);
        if self.jenkins.is_none() && self.github.is_none() && self.sonar.is_none() {
            if !missing.is_empty() {
                return Err("diagnostic sources unavailable, run doctor");
            }
            return Err("provide a Jenkins build, GitHub run or Sonar project");
        }
        if self
            .jenkins
            .as_ref()
            .is_some_and(|b| b.job.is_empty() || b.job.len() > 1024 || b.build == 0)
            || self
                .github
                .as_ref()
                .is_some_and(|r| r.run == 0 || r.owner.len() > 100 || r.repo.len() > 256)
            || self.jira.as_ref().is_some_and(|s| s.len() > 128)
            || self
                .sonar
                .as_ref()
                .is_some_and(|s| s.project.trim().is_empty() || s.project.len() > 1024)
        {
            return Err("invalid diagnostic target");
        }
        let (jenkins, github, sonar, jira) = tokio::join!(
            async { Some(self.jenkins?.inspect(logs).await) },
            async { Some(self.github?.inspect(logs).await) },
            async {
                let s = self.sonar?;
                Some(parse(
                    Read::Sonar {
                        project: s.project,
                        branch: s.branch,
                    }
                    .diagnostic()
                    .await,
                ))
            },
            async { Some(parse(Read::Jira { issue: self.jira? }.diagnostic().await)) }
        );
        let mut evidence = json!({});
        for (name, result) in [
            ("jenkins", jenkins),
            ("github", github),
            ("sonar", sonar),
            ("jira", jira),
        ] {
            match result {
                Some(Ok(value)) => evidence[name] = value,
                Some(Err(_)) => missing.push(name),
                None => {}
            }
        }
        if evidence == json!({}) {
            return Err("diagnostic sources unavailable, run doctor");
        }
        let revision = crate::revision::compare(&evidence);
        if discover
            && revision["sha"] != "mismatch"
            && let Some(issue) = crate::revision::unique_issue(&evidence)
            && (self.project.is_none()
                || jira_scope
                    .as_deref()
                    .is_some_and(|key| issue.split_once('-').is_some_and(|(p, _)| p == key)))
        {
            match parse(Read::Jira { issue }.diagnostic().await) {
                Ok(ticket) => {
                    evidence["jira"] = ticket;
                }
                Err(_) => missing.push("jira"),
            }
        }
        let mut report = correlate(&evidence);
        if let Some(alias) = self.project {
            report["project"] = json!(alias);
        }
        report["revision"] = revision;
        if history {
            crate::history::record(&mut report, &resources, &evidence).await;
        }
        report["evidence"] = evidence;
        if !missing.is_empty() {
            report["unavailable"] = json!(missing);
        }
        if let Some(target) = self.jira_draft {
            report["jira_draft"] = target.preview(&report, &resources).await?;
        }
        Ok(report.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_issue_and_independent_signals() {
        let v = correlate(
            &json!({"jira":{"key":"ABC-1"},"jenkins":{"errors":[{"text":"ERROR failed test ABC-10"}]},"github":{"conclusion":"timed_out","errors":[{"text":"timeout: abc-1"}]}}),
        );
        assert_eq!(v["jira_mentions"], json!(["github"]));
        assert_eq!(
            v["hypotheses"],
            json!({"tests":["jenkins"],"timeout":["github"]})
        );
        assert_eq!(
            correlate(&json!({"jenkins":{"result":"SUCCESS"}})),
            json!({"hypotheses":{}})
        );
    }
    #[tokio::test]
    async fn reject_empty_or_invalid_requests() {
        for args in [
            json!({}),
            json!({"jira":"ABC-1"}),
            json!({"jenkins":{"job":"demo","build":0}}),
        ] {
            assert!(
                serde_json::from_value::<Request>(args)
                    .unwrap()
                    .run()
                    .await
                    .is_err()
            );
        }
        assert!(
            serde_json::from_value::<Request>(json!({"sonar":{"project":"x","url":"other"}}))
                .is_err()
        );
    }
}

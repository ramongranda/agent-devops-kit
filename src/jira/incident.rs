//! A diagnosis may prepare an issue. Only the local approval command sends it.
use super::metadata::{Fields, equivalent};
use super::{Jira, UNKNOWN, valid_key};
use crate::{
    config::{Connection, Result, ask},
    drafts, policy,
};
use reqwest::{Client, redirect::Policy};
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Target {
    /// Destination Jira project key.
    #[serde(default)]
    project: String,
    /// Exact issue type name configured in this project.
    issue_type: String,
    /// Additional create fields by ID. Use jira_metadata for choices.
    #[serde(default)]
    fields: Fields,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    created: u64,
    host: String,
    user: String,
    target: Target,
    #[serde(default)]
    type_id: String,
    #[serde(default)]
    review: Fields,
    summary: String,
    description: String,
    labels: Vec<String>,
    #[serde(default, skip_serializing)]
    profile: String,
}

impl Target {
    pub(crate) fn bind(&mut self, project: &str) -> Result<()> {
        if self.project.is_empty() {
            self.project = project.to_owned();
        }
        if self.project != project {
            return Err("Jira project mismatch");
        }
        Ok(())
    }
    pub fn validate(&self) -> Result<()> {
        policy::require("jira")?;
        self.check()
    }
    fn check(&self) -> Result<()> {
        valid_key(&format!("{}-1", self.project))?;
        if self.issue_type.trim().is_empty()
            || self.fields.len() > 32
            || serde_json::to_vec(&self.fields)
                .map_err(|_| "invalid Jira fields")?
                .len()
                > 16384
            || self.issue_type.len() > 100
            || self.issue_type.chars().any(char::is_control)
        {
            return Err("invalid Jira issue type");
        }
        Ok(())
    }

    pub async fn preview(self, report: &Value, resources: &Value) -> Result<Value> {
        self.validate()?;
        let (summary, description, labels) = content(report, resources)?;
        let j = Jira::connect()?;
        let user = j.identity().await?;
        let mut draft = Create {
            type_id: String::new(),
            review: Fields::new(),
            created: drafts::now()?,
            host: j.c.base.clone(),
            user,
            target: self,
            summary,
            description,
            labels,
            profile: crate::profile::current().to_owned(),
        };
        draft.validate(&j)?;
        let duplicates = draft.duplicates(&j).await?;
        if !duplicates.is_empty() {
            return Ok(json!({"duplicates":duplicates}));
        }
        let meta = j
            .metadata(&draft.target.project, &draft.target.issue_type)
            .await?;
        let problems = meta.problems(&draft.target.fields);
        if !problems.is_empty() {
            return Ok(
                json!({"field_problems":problems.iter().take(20).collect::<Vec<_>>(),"total":problems.len()}),
            );
        }
        draft.review = meta.review(&draft.target.fields);
        if serde_json::to_string(&draft.review)
            .map_err(|_| "invalid Jira options")?
            .len()
            > 32768
        {
            return Err("too many Jira selections");
        }
        draft.type_id = meta.id;
        let id = drafts::save("jira", &draft)?;
        Ok(
            json!({"profile":crate::profile::current(),"approval_id":id,"expires_seconds":drafts::TTL,"preview":draft.fields()}),
        )
    }
}

fn content(report: &Value, resources: &Value) -> Result<(String, String, Vec<String>)> {
    if report["revision"]["sha"] == "mismatch" {
        return Err("conflicting revisions, diagnose each failure separately");
    }
    let mut labels = Vec::new();
    let mut lines = Vec::new();
    let mut services = Vec::new();
    for service in ["jenkins", "github", "sonar"] {
        let e = &report["evidence"][service];
        let status = match service {
            "jenkins" => &e["result"],
            "github" => &e["conclusion"],
            _ => &e["status"],
        };
        if !matches!(
            status.as_str(),
            Some(
                "FAILURE"
                    | "UNSTABLE"
                    | "failure"
                    | "timed_out"
                    | "startup_failure"
                    | "action_required"
                    | "ERROR"
            )
        ) {
            continue;
        }
        let resource = &resources[service];
        let history = &report["history"][service];
        // Always identify the exact execution, even when logs or AMK are disabled.
        // The second label also matches the same symptom in a later execution.
        let c = Connection::load(service)?.ok_or("source configuration unavailable")?;
        let execution = match service {
            "jenkins" => &e["build"],
            "github" => &e["run"],
            _ => &e["sha"],
        };
        let scope = json!([
            crate::profile::current(),
            c.base,
            c.user,
            service,
            resource,
            e["branch"],
            execution
        ]);
        if !execution.is_null() {
            labels.push(format!(
                "adk-run-{}",
                crate::history::digest(scope.to_string())
            ));
        }
        let pattern = history["id"].as_str().map(str::to_owned).or_else(|| {
            crate::history::fingerprint(crate::profile::current(), &c, service, resource, e)
                .map(|p| p.0)
        });
        if let Some(id) = pattern {
            labels.push(format!("adk-{id}"));
        } else if execution.is_null() {
            return Err("need a Sonar revision for duplicate detection");
        }
        services.push(format!(
            "{} {}",
            service,
            resource
                .to_string()
                .chars()
                .filter(|c| !matches!(c, '"' | '[' | ']'))
                .take(15)
                .collect::<String>()
        ));
        lines.push(format!("{service} {resource} {}", status.as_str().unwrap()));
        for field in [
            "build",
            "run",
            "job",
            "step",
            "branch",
            "sha",
            "candidate_commit",
            "changes",
            "failed",
        ] {
            if let Some(value) = e.get(field) {
                lines.push(format!("{field} = {value}"));
            }
        }
        for group in e["errors"].as_array().into_iter().flatten().take(2) {
            lines.push(format!(
                "L{} (x{}) {}",
                group["line"], group["count"], group["text"]
            ));
        }
        if let Some(n) = history["occurrences"].as_u64() {
            lines.push(format!("Apariciones en AMK = {n}"));
        }
        if let Some(solution) = history["solution"].as_str() {
            lines.push(format!(
                "Solución anterior pendiente de verificar = {solution}"
            ));
        }
    }
    if services.is_empty() {
        return Err("no diagnosed failure for Jira");
    }
    lines.push(format!(
        "Hipótesis sin confirmar = {}",
        report["hypotheses"]
    ));
    Ok((
        format!("Fallo en {}", services.join(", ")),
        lines.join("\n"),
        labels,
    ))
}

impl Jira {
    async fn identity(&self) -> Result<String> {
        self.get("myself", &[]).await?["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or("cannot verify Jira account")
    }
}
impl Create {
    fn fields(&self) -> Value {
        let mut fields = json!({"project":{"key":self.target.project},"issuetype":{"name":self.target.issue_type},"summary":self.summary,"description":self.description,"labels":self.labels});
        for (k, v) in &self.target.fields {
            if fields.get(k).is_none() {
                fields[k] = v.clone();
            }
        }
        fields
    }
    fn validate(&self, j: &Jira) -> Result<()> {
        drafts::fresh(self.created)?;
        self.target.check()?;
        if self.profile != crate::profile::current() || self.host != j.c.base {
            return Err("Jira destination changed");
        }
        if self.labels.is_empty()
            || self.labels.len() > 6
            || self.labels.iter().any(|label| {
                !label.starts_with("adk-")
                    || label.len() > 50
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
            || self.summary.is_empty()
            || self.summary.len() > 255
            || self.description.is_empty()
            || self.description.len() > 16000
            || self.fields().to_string().contains(j.token.as_str())
        {
            return Err("invalid Jira creation draft");
        }
        Ok(())
    }
    async fn duplicates(&self, j: &Jira) -> Result<Vec<String>> {
        let jql = format!(
            "project = \"{}\" AND resolution IS EMPTY AND labels IN (\"{}\")",
            self.target.project,
            self.labels.join("\",\"")
        );
        let v = j
            .get(
                "search",
                &[("jql", &jql), ("maxResults", "5"), ("fields", "key")],
            )
            .await?;
        let total = v["total"].as_u64().ok_or("invalid Jira duplicate search")?;
        let issues = v["issues"]
            .as_array()
            .ok_or("invalid Jira duplicate search")?;
        if (total == 0) != issues.is_empty() {
            return Err("incomplete Jira duplicate search");
        }
        issues
            .iter()
            .take(5)
            .map(|i| {
                let key = i["key"].as_str().ok_or("missing Jira issue key")?;
                valid_key(key)?;
                Ok(key.to_owned())
            })
            .collect()
    }
    async fn recheck(&self, j: &Jira) -> Result<()> {
        self.validate(j)?;
        if j.identity().await? != self.user {
            return Err("Jira account changed");
        }
        if !self.duplicates(j).await?.is_empty() {
            return Err("duplicate Jira issue found, creation cancelled");
        }
        let meta = j
            .metadata(&self.target.project, &self.target.issue_type)
            .await?;
        if self.type_id != meta.id
            || self.review != meta.review(&self.target.fields)
            || !meta.problems(&self.target.fields).is_empty()
        {
            return Err("Jira create metadata changed, prepare a new draft");
        }
        Ok(())
    }
    pub async fn approve(self) -> Result<()> {
        let j = Jira::connect()?;
        self.recheck(&j).await?;
        let fields = self.fields();
        eprintln!("Create Jira issue (untrusted diagnostic data)");
        for line in self.description.lines() {
            eprintln!("  | {}", line.escape_debug());
        }
        eprintln!(
            "Host = {}\nUser = {}\n{}",
            self.host.escape_debug(),
            self.user.escape_debug(),
            json!({"project":self.target.project,"issue_type":self.target.issue_type,"summary":self.summary,"labels":self.labels}).to_string().escape_debug()
        );
        for (k, v) in &self.target.fields {
            eprintln!("{} = {}", k.escape_debug(), v.to_string().escape_debug());
            if let Some(info) = self.review.get(k) {
                eprintln!("  {}", info.to_string().escape_debug());
            }
        }
        let confirm = format!("CREATE {}", self.target.project);
        if ask(&format!("Type {confirm} to approve:"))? != confirm {
            return Err("cancelled");
        }
        let _guard = policy::exclusive_jira_create()?;
        let current = Jira::connect()?;
        self.recheck(&current).await?;
        drafts::fresh(self.created)?;
        let response = Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| "client unavailable")?
            .post(format!("{}/rest/api/2/issue", self.host))
            .bearer_auth(current.token.as_str())
            .json(&json!({"fields":fields}))
            .send()
            .await
            .map_err(|_| UNKNOWN)?;
        if response.status().is_client_error() {
            return Err(
                "Jira rejected creation, check permissions, issue type and required fields",
            );
        }
        if response.status().as_u16() != 201 {
            return Err(UNKNOWN);
        }
        let created = Connection::decode(response).await.map_err(|_| UNKNOWN)?;
        let key = created["key"].as_str().ok_or(UNKNOWN)?;
        valid_key(key).map_err(|_| UNKNOWN)?;
        if !key.starts_with(&format!("{}-", self.target.project)) || !created["id"].is_string() {
            return Err(UNKNOWN);
        }
        let requested = fields
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>()
            .join(",");
        let v = current
            .get(&format!("issue/{key}"), &[("fields", &requested)])
            .await
            .map_err(|_| UNKNOWN)?;
        let f = &v["fields"];
        if v["id"] != created["id"]
            || v["key"] != key
            || f["summary"] != self.summary
            || f["description"] != self.description
            || f["project"]["key"] != self.target.project
            || f["issuetype"]["name"] != self.target.issue_type
            || self
                .target
                .fields
                .iter()
                .any(|(k, v)| !equivalent(v, &f[k]))
            || !f["labels"].as_array().is_some_and(|ls| {
                self.labels
                    .iter()
                    .all(|label| ls.iter().any(|l| l == label))
            })
        {
            return Err(UNKNOWN);
        }
        eprintln!("Jira issue verified {key}");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_diagnosed_failures_and_safe_destinations() {
        for project in ["ABC OR 1", "ABC-42", "../abc", "app", "A\""] {
            let target = Target {
                project: project.into(),
                issue_type: "Bug".into(),
                fields: Fields::new(),
            };
            assert!(target.check().is_err());
        }
        let report = json!({"revision":{"sha":"mismatch"}});
        let resources = json!({});
        assert!(content(&report, &resources).is_err());
    }
}

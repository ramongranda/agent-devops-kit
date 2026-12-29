//! Read existing SonarQube Server analysis results through the Web API.
use crate::config::{Connection, Result};
use rmcp::schemars;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Scope {
    /// Project key or exact file component key returned by sonar_files.
    component: String,
    branch: Option<String>,
    /// Restrict to SonarQube's new code period.
    #[serde(default)]
    new_code: bool,
    /// Use Multi-Quality Rule metrics and impacts instead of Standard Experience types.
    #[serde(default)]
    mqr: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Files {
    #[serde(flatten)]
    scope: Scope,
    /// Optional file name search, at least three characters.
    query: Option<String>,
    page: Option<u32>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Bug,
    Vulnerability,
    CodeSmell,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Issues {
    #[serde(flatten)]
    scope: Scope,
    kind: Option<Kind>,
    /// Exact rule key, for example java:S106.
    rule: Option<String>,
    page: Option<u32>,
}

fn checked(value: &str) -> Result<&str> {
    if value.trim().is_empty()
        || value.len() > 1024
        || value.contains(',')
        || value.chars().any(char::is_control)
    {
        return Err("expected one non-empty SonarQube key without commas or control characters");
    }
    Ok(value)
}

pub fn branch_query<'a>(
    branch: Option<&'a str>,
    params: &mut Vec<(&'static str, &'a str)>,
) -> Result<()> {
    if let Some(b) = branch {
        params.push(("branch", checked(b)?))
    }
    Ok(())
}

async fn get(path: &str, params: &[(&str, &str)]) -> Result<Value> {
    let c = Connection::load("sonar")?.ok_or("configure SonarQube first")?;
    let token = tokio::task::block_in_place(|| c.token("sonar"))?;
    c.get("sonar", &token, path, params).await
}

const STANDARD: [&str; 4] = ["bugs", "vulnerabilities", "code_smells", "sqale_index"];
const MQR: [&str; 4] = [
    "software_quality_reliability_issues",
    "software_quality_security_issues",
    "software_quality_maintainability_issues",
    "software_quality_maintainability_remediation_effort",
];

impl Scope {
    fn metrics(&self) -> Vec<String> {
        let quality = if self.mqr { MQR } else { STANDARD };
        [
            "coverage",
            "duplicated_lines_density",
            "duplicated_lines",
            "uncovered_lines",
        ]
        .into_iter()
        .chain(quality)
        .map(|key| match (self.new_code, key) {
            (true, "sqale_index") => "new_technical_debt".into(),
            (true, _) => format!("new_{key}"),
            _ => key.to_owned(),
        })
        .collect()
    }
    fn params(&self, key: &'static str) -> Result<Vec<(&'static str, &str)>> {
        let mut params = vec![(key, checked(&self.component)?)];
        branch_query(self.branch.as_deref(), &mut params)?;
        Ok(params)
    }
    pub async fn run(self) -> Result<String> {
        let keys = self.metrics();
        let joined = keys.join(",");
        let mut params = self.params("component")?;
        params.push(("metricKeys", &joined));
        let v = get("api/measures/component", &params).await?;
        let component = &v["component"];
        if component["key"] != self.component {
            return Err("unexpected SonarQube component");
        }
        let metrics = measures(component, &keys)?;
        let missing: Vec<_> = keys.iter().filter(|k| metrics[*k].is_null()).collect();
        Ok(json!({"component":self.component,"branch":self.branch,"metrics":metrics,"missing":missing}).to_string())
    }
}

fn measures(component: &Value, keys: &[String]) -> Result<Value> {
    let mut values = json!({});
    for m in component["measures"]
        .as_array()
        .ok_or("missing SonarQube measures")?
    {
        let Some(key) = m["metric"].as_str() else {
            continue;
        };
        if !keys.iter().any(|k| k == key) {
            continue;
        }
        // Both the singular and legacy array form occur on self-hosted servers.
        if let Some(value) = [
            &m["value"],
            &m["period"]["value"],
            &m["periods"][0]["value"],
        ]
        .into_iter()
        .find_map(|v| {
            v.as_str()
                .filter(|s| s.parse::<f64>().is_ok_and(f64::is_finite))
        }) {
            values[key] = json!(value);
        }
    }
    Ok(values)
}

fn page_number(input: Option<u32>) -> Result<u32> {
    let n = input.unwrap_or(1);
    if n == 0 {
        return Err("page starts at 1");
    }
    Ok(n)
}

fn page_result(v: &Value, page: u32, items: Vec<Value>, field: &str) -> Result<String> {
    let paging = &v["paging"];
    let total = paging["total"].as_u64().ok_or("missing pagination")?;
    let size = paging["pageSize"].as_u64().ok_or("missing page size")?;
    if paging["pageIndex"] != page || size == 0 || size > 10 || items.len() > size as usize {
        return Err("unexpected pagination");
    }
    let next = if !items.is_empty() && u64::from(page) * size < total {
        page.checked_add(1)
    } else {
        None
    };
    Ok(json!({"total":total,"next_page":next,(field):items}).to_string())
}

impl Files {
    pub async fn run(self) -> Result<String> {
        let page = page_number(self.page)?;
        let n = page.to_string();
        let keys = self.scope.metrics();
        let joined = keys.join(",");
        let mut params = self.scope.params("component")?;
        params.extend([
            ("strategy", "leaves"),
            ("qualifiers", "FIL,UTS"),
            ("metricKeys", joined.as_str()),
            ("p", n.as_str()),
            ("ps", "10"),
        ]);
        if let Some(q) = self.query.as_deref() {
            if checked(q)?.trim().chars().count() < 3 {
                return Err("expected at least three search characters");
            }
            params.push(("q", q))
        }
        let v = get("api/measures/component_tree", &params).await?;
        let mut files = vec![];
        for file in v["components"].as_array().ok_or("invalid file list")? {
            let key = file["key"].as_str().ok_or("missing component key")?;
            files
                .push(json!({"component":key,"path":file["path"],"metrics":measures(file,&keys)?}));
        }
        page_result(&v, page, files, "files")
    }
}

impl Issues {
    pub async fn run(self) -> Result<String> {
        let page = page_number(self.page)?;
        let n = page.to_string();
        // componentKeys is also accepted as a legacy alias after the 10.2 rename.
        let mut params = self.scope.params("componentKeys")?;
        params.extend([("resolved", "false"), ("p", n.as_str()), ("ps", "10")]);
        if self.scope.new_code {
            params.push(("inNewCodePeriod", "true"))
        }
        if let Some(rule) = self.rule.as_deref() {
            params.push(("rules", checked(rule)?))
        }
        if let Some(kind) = self.kind {
            let (standard, quality) = match kind {
                Kind::Bug => ("BUG", "RELIABILITY"),
                Kind::Vulnerability => ("VULNERABILITY", "SECURITY"),
                Kind::CodeSmell => ("CODE_SMELL", "MAINTAINABILITY"),
            };
            params.push(if self.scope.mqr {
                ("impactSoftwareQualities", quality)
            } else {
                ("types", standard)
            });
        }
        let v = get("api/issues/search", &params).await?;
        let mut issues = vec![];
        for item in v["issues"].as_array().ok_or("invalid issue list")? {
            let message: String = item["message"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(180)
                .collect();
            let mut issue = json!({
                "key":item["key"],"rule":item["rule"],"component":item["component"],
                "line":item["line"],"message":message,"effort":item["effort"]
            });
            if self.scope.mqr {
                let impacts: Vec<_> = item["impacts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(3)
                    .map(|i| json!({"quality":i["softwareQuality"],"severity":i["severity"]}))
                    .collect();
                issue["impacts"] = json!(impacts);
            } else {
                issue["type"] = item["type"].clone();
                issue["severity"] = item["severity"].clone();
            }
            issues.push(issue);
        }
        page_result(&v, page, issues, "issues")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metrics_by_mode_and_period() {
        let mut scope: Scope =
            serde_json::from_value(json!({"component":"app","new_code":true})).unwrap();
        let keys = scope.metrics();
        assert!(keys.contains(&"new_technical_debt".to_owned()));
        let v = json!({"measures":[
            {"metric":"new_coverage","period":{"value":"0.0"}},
            {"metric":"new_technical_debt","periods":[{"value":"36"}]},
            {"metric":"coverage","value":"98"},
            {"metric":"new_duplicated_lines","value":"NaN"}
        ]});
        assert_eq!(
            measures(&v, &keys).unwrap(),
            json!({"new_coverage":"0.0","new_technical_debt":"36"})
        );
        scope.mqr = true;
        let keys = scope.metrics();
        assert!(keys.contains(&"new_software_quality_security_issues".to_owned()));
        assert!(!keys.contains(&"new_vulnerabilities".to_owned()));
    }
    #[test]
    fn rejects_multi_scope_and_bad_paging() {
        assert!(checked("app,other").is_err());
        assert!(page_number(Some(0)).is_err());
        assert!(
            page_result(
                &json!({"paging":{"total":10,"pageIndex":2,"pageSize":10}}),
                1,
                vec![],
                "issues"
            )
            .is_err()
        );
    }
}

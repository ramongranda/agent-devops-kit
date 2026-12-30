//! Creation metadata for Jira Server / Data Center REST v2.
use super::{Jira, valid_key};
use crate::config::Result;
use rmcp::schemars;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const INVALID: &str = "invalid or incomplete Jira create metadata";
const LIMIT: usize = 20;
pub(super) type Fields = BTreeMap<String, Value>;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Query {
    project: Option<String>,
    issue_type: Option<String>,
    field: Option<String>,
    start: Option<usize>,
}

fn page(name: &str, items: Vec<Value>, start: usize) -> Value {
    let total = items.len();
    let next = start.saturating_add(LIMIT);
    json!({(name):items.into_iter().skip(start).take(LIMIT).collect::<Vec<_>>(),"total":total,"next_start":(next<total).then_some(next)})
}

fn compact(v: &Value) -> Value {
    if v.is_object() {
        let mut item = json!({});
        for k in ["id", "key", "name", "value", "subtask"] {
            if let Some(x) = v.get(k) {
                if let Some(s) = x.as_str() {
                    item[k] = json!(s.chars().take(128).collect::<String>());
                } else if x.is_number() || x.is_boolean() {
                    item[k] = x.clone();
                }
            }
        }
        item
    } else if v.is_array() {
        Value::Null
    } else {
        v.clone()
    }
}

fn managed(key: &str) -> bool {
    matches!(
        key,
        "project" | "issuetype" | "summary" | "description" | "labels"
    )
}
fn extra(key: &str) -> bool {
    matches!(
        key,
        "priority" | "components" | "versions" | "fixVersions" | "environment" | "duedate"
    ) || key.strip_prefix("customfield_").is_some_and(|id| {
        !id.is_empty() && id.len() <= 16 && id.bytes().all(|c| c.is_ascii_digit())
    })
}
fn settable(v: &Value) -> bool {
    v.get("operations").is_none_or(|ops| {
        ops.as_array()
            .is_some_and(|a| a.iter().any(|op| op == "set"))
    })
}
fn describe(key: &str, v: &Value) -> Value {
    let schema = &v["schema"];
    let kind = if schema["type"] == "array" {
        &schema["items"]
    } else {
        &schema["type"]
    };
    let supported = matches!(
        kind.as_str(),
        Some(
            "number"
                | "boolean"
                | "date"
                | "datetime"
                | "string"
                | "option"
                | "component"
                | "priority"
                | "version"
        )
    );
    let mut field = json!({"field":key,"name":crate::read::short(&v["name"]),"type":v["schema"]["type"],"required":v["required"]==true,"default":v["hasDefaultValue"]==true,"managed":managed(key),"writable":extra(key)&&settable(v)&&supported});
    if let Some(items) = v["schema"]["items"].as_str() {
        field["items"] = json!(items);
    }
    if let Some(values) = v["allowedValues"].as_array() {
        field["allowed_count"] = json!(values.len());
        field["allowed"] = json!(values.iter().take(3).map(compact).collect::<Vec<_>>());
    }
    field
}

impl Query {
    pub async fn run(self) -> Result<String> {
        let start = self.start.unwrap_or(0);
        let j = Jira::connect()?;
        let out = match (self.project, self.issue_type, self.field) {
            (None, None, None) => {
                let projects = j.get("project", &[]).await?;
                page(
                    "projects",
                    projects
                        .as_array()
                        .ok_or(INVALID)?
                        .iter()
                        .map(compact)
                        .collect(),
                    start,
                )
            }
            (Some(p), None, None) => {
                let types = j.types(&p).await?;
                page("issue_types", types.iter().map(compact).collect(), start)
            }
            (Some(p), Some(t), field) => {
                let meta = j.metadata(&p, &t).await?;
                if let Some(key) = field {
                    let v = meta.fields.get(&key).ok_or("unknown Jira field ID")?;
                    let mut out = page(
                        "allowed",
                        v["allowedValues"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(compact)
                            .collect(),
                        start,
                    );
                    out["field"] = describe(&key, v);
                    out
                } else {
                    let mut items: Vec<_> =
                        meta.fields.iter().map(|(k, v)| describe(k, v)).collect();
                    items.sort_by_key(|v| v["required"] != true);
                    page("fields", items, start)
                }
            }
            _ => return Err("select project, then issue_type, then field"),
        };
        Ok(out.to_string())
    }
}

impl Jira {
    // Limit both the number of HTTP requests and the total size of metadata.
    async fn pages(&self, path: &str) -> Result<Vec<Value>> {
        let mut rows = Vec::new();
        let mut bytes = 0;
        for _ in 0..20 {
            let start = rows.len();
            let mut v = self
                .get(
                    path,
                    &[("startAt", &start.to_string()), ("maxResults", "50")],
                )
                .await?;
            bytes += v.to_string().len();
            if bytes > 2 * 1024 * 1024 {
                return Err("Jira metadata exceeds 2 MiB");
            }
            if v.is_array() && start == 0 {
                return Ok(std::mem::take(v.as_array_mut().unwrap()));
            }
            if v["startAt"].as_u64().is_some_and(|n| n != start as u64) {
                return Err(INVALID);
            }
            let total = v["total"].as_u64();
            let last = v["isLast"].as_bool();
            let items = v["values"].as_array_mut().ok_or(INVALID)?;
            rows.append(items);
            if total == Some(rows.len() as u64) || (total.is_none() && last == Some(true)) {
                return Ok(rows);
            }
            if rows.len() == start
                || last == Some(true)
                || total.is_some_and(|n| n < rows.len() as u64)
            {
                return Err(INVALID);
            }
        }
        Err("too many Jira metadata pages")
    }
    async fn legacy(&self, project: &str, kind: Option<&str>) -> Result<Vec<Value>> {
        let mut query = vec![("projectKeys", project)];
        if let Some(name) = kind {
            query.extend([
                ("issuetypeNames", name),
                ("expand", "projects.issuetypes.fields"),
            ]);
        }
        let mut v = self.get("issue/createmeta", &query).await?;
        let p = v["projects"]
            .as_array_mut()
            .ok_or(INVALID)?
            .iter_mut()
            .find(|p| p["key"] == project)
            .ok_or("project unavailable for creation")?;
        Ok(std::mem::take(
            p["issuetypes"].as_array_mut().ok_or(INVALID)?,
        ))
    }
    async fn types(&self, project: &str) -> Result<Vec<Value>> {
        valid_key(&format!("{project}-1"))?;
        match self
            .pages(&format!("issue/createmeta/{project}/issuetypes"))
            .await
        {
            Err(e) if e.starts_with("404 ") => self.legacy(project, None).await,
            other => other,
        }
    }
    pub(super) async fn metadata(&self, project: &str, kind: &str) -> Result<Meta> {
        let types = self.types(project).await?;
        let mut matches = types.iter().filter(|v| v["name"] == kind);
        let ty = matches
            .next()
            .ok_or("issue type unavailable, use jira_metadata")?;
        if matches.next().is_some() || ty["subtask"] == true {
            return Err("ambiguous type or unsupported subtask");
        }
        let id = ty["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() < 32 && id.bytes().all(|b| b.is_ascii_digit()))
            .ok_or(INVALID)?
            .to_owned();
        let mut fields = Fields::new();
        match self
            .pages(&format!("issue/createmeta/{project}/issuetypes/{id}"))
            .await
        {
            Ok(rows) => {
                for v in rows {
                    let key = v["fieldId"]
                        .as_str()
                        .or_else(|| v["key"].as_str())
                        .ok_or(INVALID)?
                        .to_owned();
                    if fields.insert(key, v).is_some() {
                        return Err(INVALID);
                    }
                }
            }
            Err(e) if e.starts_with("404 ") => {
                let types = self.legacy(project, Some(kind)).await?;
                let item = types
                    .iter()
                    .find(|v| v["id"] == id && v["name"] == kind)
                    .ok_or(INVALID)?;
                fields = serde_json::from_value(item["fields"].clone()).map_err(|_| INVALID)?;
            }
            Err(e) => return Err(e),
        }
        if fields.is_empty() || fields.values().any(|v| !v["required"].is_boolean()) {
            return Err(INVALID);
        }
        Ok(Meta { id, fields })
    }
}

pub(super) struct Meta {
    pub id: String,
    fields: Fields,
}
impl Meta {
    pub fn review(&self, input: &Fields) -> Fields {
        input
            .iter()
            .filter_map(|(key, value)| {
                let field = self.fields.get(key)?;
                let mut selected = Vec::new();
                if let Some(allowed) = field["allowedValues"].as_array() {
                    for item in value
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_else(|| std::slice::from_ref(value))
                    {
                        if item["id"].is_string()
                            && let Some(choice) = allowed.iter().find(|c| equivalent(item, c))
                        {
                            selected.push(compact(choice));
                        }
                    }
                }
                Some((
                    key.clone(),
                    json!({"name":crate::read::short(&field["name"]),"options":selected}),
                ))
            })
            .collect()
    }
    pub fn problems(&self, input: &Fields) -> Vec<Value> {
        let mut problems = Vec::new();
        for key in ["summary", "description", "labels"] {
            if !self.fields.get(key).is_some_and(settable) {
                problems.push(json!({"field":key,"problem":"not on create screen"}));
            }
        }
        for (key, v) in &self.fields {
            if !managed(key)
                && v["required"] == true
                && v["hasDefaultValue"] != true
                && !input.contains_key(key)
            {
                let mut missing = describe(key, v);
                missing["problem"] = json!("required");
                problems.push(missing);
            }
        }
        for (key, x) in input {
            if !extra(key)
                || !self
                    .fields
                    .get(key)
                    .is_some_and(|v| settable(v) && valid_value(v, x))
            {
                problems.push(json!({"field":key,"problem":"unsupported field or invalid value"}));
            }
        }
        problems
    }
}

fn valid_value(meta: &Value, x: &Value) -> bool {
    let schema = &meta["schema"];
    let valid = |kind: &Value, value: &Value| {
        let shape = match kind.as_str() {
            Some("number") => value.is_number(),
            Some("boolean") => value.is_boolean(),
            Some("date") => value.as_str().is_some_and(|s| {
                s.len() == 10 && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
            }),
            Some("datetime") => value.as_str().is_some_and(|s| {
                chrono::DateTime::parse_from_rfc3339(s).is_ok()
                    || chrono::DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f%z").is_ok()
            }),
            Some("string") => value.as_str().is_some_and(|s| !s.trim().is_empty()),
            Some("option" | "priority" | "component" | "version") => {
                value.as_object().is_some_and(|o| {
                    o.len() == 1
                        && value["id"].as_str().is_some_and(|id| {
                            !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
                        })
                })
            }
            _ => false,
        };
        shape
            && meta.get("allowedValues").is_none_or(|a| {
                a.is_null()
                    || a.as_array()
                        .is_some_and(|values| values.iter().any(|v| equivalent(value, v)))
            })
    };
    if schema["type"] == "array" {
        x.as_array().is_some_and(|a| {
            !a.is_empty() && a.len() <= 50 && a.iter().all(|item| valid(&schema["items"], item))
        })
    } else {
        valid(&schema["type"], x)
    }
}

pub(super) fn equivalent(expected: &Value, actual: &Value) -> bool {
    if let Some(id) = expected["id"].as_str() {
        return actual["id"] == id;
    }
    if let (Some(a), Some(b)) = (expected.as_array(), actual.as_array()) {
        let mut remaining = b.clone();
        for x in a {
            let Some(pos) = remaining.iter().position(|v| equivalent(x, v)) else {
                return false;
            };
            remaining.swap_remove(pos);
        }
        return remaining.is_empty();
    }
    expected == actual
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn values_are_typed_and_bounded() {
        assert!(valid_value(
            &json!({"schema":{"type":"date"}}),
            &json!("2024-02-29")
        ));
        assert!(!valid_value(
            &json!({"schema":{"type":"date"}}),
            &json!("2026-02-29")
        ));
        let meta = json!({"schema":{"type":"array","items":"option"},"allowedValues":[{"id":"1","value":"First"},{"id":"2"}]});
        assert!(valid_value(&meta, &json!([{"id":"2"}])));
        for invalid in [
            json!([]),
            json!([{"id":"3"}]),
            json!([{"id":"1","other":true}]),
            json!("First"),
        ] {
            assert!(!valid_value(&meta, &invalid));
        }
        assert!(equivalent(
            &json!([{"id":"2"},{"id":"1"}]),
            &meta["allowedValues"]
        ));
        assert!(!equivalent(
            &json!([{"id":"1"},{"id":"1"}]),
            &meta["allowedValues"]
        ));
        assert!(valid_value(&json!({"schema":{"type":"number"}}), &json!(3)));
        assert!(!valid_value(
            &json!({"schema":{"type":"number"}}),
            &json!("3")
        ));
    }
    #[test]
    fn defaults_and_reserved_fields() {
        let fields=serde_json::from_value(json!({"summary":{},"description":{},"labels":{},"customfield_42":{"required":true,"hasDefaultValue":true,"schema":{"type":"string"}}})).unwrap();
        let meta = Meta {
            id: "2".into(),
            fields,
        };
        assert!(meta.problems(&Fields::new()).is_empty());
        for key in [
            "project",
            "issuetype",
            "summary",
            "description",
            "labels",
            "reporter",
            "customfield_999",
        ] {
            assert!(
                !meta
                    .problems(&Fields::from([(key.into(), json!("x"))]))
                    .is_empty()
            );
        }
    }
}

//! Interactive, read-only discovery. Only the reviewed selection enters the catalog.
use super::{Connection, Mapping, Result, name, profile, read, update_catalog};
use crate::config::ask;
use serde_json::Value;
use std::io::{self, IsTerminal};

const INVALID: &str = "invalid discovery response";
const TREE: &str = "jobs[name,color,jobs[name,color,jobs[name,color,jobs[name,color]]]]";

#[derive(Debug)]
struct Choice {
    id: String,
    label: String,
    branch: Option<String>,
    rank: u8,
}

fn rank(alias: &str, id: &str, label: &str) -> u8 {
    let short = id.rsplit(['/', ':']).next().unwrap_or(id);
    if [short, label].iter().any(|s| s.eq_ignore_ascii_case(alias)) {
        0
    } else if [id, label]
        .iter()
        .any(|s| s.to_ascii_lowercase().contains(alias))
    {
        1
    } else {
        2
    }
}

fn add(out: &mut Vec<Choice>, service: &str, alias: &str, id: &str, v: &Value) {
    if Mapping::parse(&[format!("--{service}"), id.into()]).is_err() {
        return;
    }
    let label = v["name"]
        .as_str()
        .unwrap_or("")
        .chars()
        .take(100)
        .collect::<String>();
    let branch = v["default_branch"]
        .as_str()
        .filter(|b| {
            service == "github"
                && Mapping::parse(&[
                    "--github".into(),
                    id.into(),
                    "--branch".into(),
                    b.to_string(),
                ])
                .is_ok()
        })
        .map(str::to_owned);
    out.push(Choice {
        id: id.into(),
        rank: rank(alias, id, &label),
        label,
        branch,
    });
}

fn jobs(out: &mut Vec<Choice>, alias: &str, prefix: &str, items: &[Value], depth: u8) {
    for item in items {
        let Some(part) = item["name"].as_str() else {
            continue;
        };
        if part.contains('/') || part.is_empty() {
            continue;
        }
        let path = format!("{prefix}{part}");
        if let Some(children) = item.get("jobs") {
            if depth < 4
                && let Some(children) = children.as_array()
            {
                jobs(out, alias, &format!("{path}/"), children, depth + 1);
            }
        } else if item["color"].is_string() {
            add(out, "jenkins", alias, &path, item);
        }
    }
}

fn page_items<'a>(service: &str, field: &str, response: &'a Value) -> Result<&'a [Value]> {
    let list = if field.is_empty() {
        response
    } else {
        &response[field]
    };
    let items = list.as_array().ok_or(INVALID)?;
    if matches!(service, "github" | "confluence" | "sonar") && items.len() > 50 {
        return Err(INVALID);
    }
    Ok(items)
}

async fn fetch(service: &str, alias: &str, c: &Connection) -> Result<Vec<Choice>> {
    let token = tokio::task::block_in_place(|| c.token(service))?;
    let mut out = Vec::new();
    let mut start = 0;
    for page in 1..=3 {
        let n = page.to_string();
        let offset = start.to_string();
        let (path, params, field) = match service {
            "jenkins" => ("api/json", vec![("tree", TREE)], "jobs"),
            "jira" => ("rest/api/2/project", vec![], ""),
            "confluence" => (
                "rest/api/space",
                vec![("limit", "50"), ("start", offset.as_str())],
                "results",
            ),
            "github" => (
                "user/repos",
                vec![
                    ("per_page", "50"),
                    ("page", n.as_str()),
                    ("sort", "updated"),
                ],
                "",
            ),
            "sonar" => (
                "api/components/search",
                vec![("qualifiers", "TRK"), ("ps", "50"), ("p", n.as_str())],
                "components",
            ),
            _ => return Err("unknown service"),
        };
        let v = c.get(service, &token, path, &params).await?;
        let items = page_items(service, field, &v)?;
        if service == "jenkins" {
            jobs(&mut out, alias, "", items, 1);
            break;
        }
        let key = if service == "github" {
            "full_name"
        } else {
            "key"
        };
        for item in items {
            if service == "sonar" && item["qualifier"].as_str().is_some_and(|q| q != "TRK") {
                continue;
            }
            let id = item[key].as_str().ok_or(INVALID)?;
            add(&mut out, service, alias, id, item);
        }
        start += items.len();
        if items.is_empty()
            || match service {
                "confluence" => !v["_links"]["next"].is_string(),
                "github" => items.len() < 50,
                "sonar" => v["paging"]["total"]
                    .as_u64()
                    .is_none_or(|t| t <= start as u64),
                _ => true,
            }
        {
            break;
        }
    }
    out.sort_by(|a, b| (a.rank, &a.id).cmp(&(b.rank, &b.id)));
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|c| seen.insert(c.id.clone()));
    Ok(out)
}

fn default_index(options: &[Choice]) -> Option<usize> {
    (options.first().is_some_and(|c| c.rank == 0) && options.get(1).is_none_or(|c| c.rank != 0))
        .then_some(0)
}

fn choose(service: &str, options: &[Choice]) -> Result<Option<usize>> {
    if options.is_empty() {
        eprintln!("{service} – no visible resources");
        return Ok(None);
    }
    let mut start = 0;
    loop {
        let end = (start + 8).min(options.len());
        for (i, c) in options[start..end].iter().enumerate() {
            eprintln!("{service} {}. {:?} {:?}", start + i + 1, c.id, c.label);
        }
        let default = if start == 0 {
            default_index(options)
        } else {
            None
        };
        let hint = if default.is_some() { "1" } else { "skip" };
        let nav = if options.len() > 8 { "next/back, " } else { "" };
        match ask(&format!("{service} [number, {nav}skip, Enter={hint}]"))?.as_str() {
            "" => return Ok(default),
            "skip" => return Ok(None),
            "next" if end < options.len() => start = end,
            "back" if start > 0 => start -= 8,
            s => {
                if let Ok(n) = s.parse::<usize>()
                    && n > start
                    && n <= end
                {
                    return Ok(Some(n - 1));
                }
                eprintln!("Choose a visible number or skip");
            }
        }
    }
}

pub(crate) async fn discover(alias: &str, services: &[&str]) -> Result<()> {
    name(alias)?;
    if !io::stdin().is_terminal() {
        return Err("private terminal required");
    }
    let dir = profile::directory()?;
    if read(&dir)?.contains_key(alias) {
        return Err("project already exists");
    }
    let mut args = Vec::new();
    let mut branch = None;
    eprintln!("Profile {} – reviewing project {alias}", profile::current());
    for &service in services {
        let c = match Connection::load(service) {
            Ok(None) => continue,
            Ok(Some(c)) => c,
            Err(e) => {
                eprintln!("{service} – {e}");
                continue;
            }
        };
        let list =
            match crate::audit::cli("project_discover", service, fetch(service, alias, &c).await) {
                Ok(list) => list,
                Err(e) => {
                    eprintln!("{service} – {e}");
                    continue;
                }
            };
        if let Some(i) = choose(service, &list)? {
            let choice = &list[i];
            args.extend([format!("--{service}"), choice.id.clone()]);
            if service == "github" {
                branch = choice.branch.clone();
            }
        }
    }
    if args.is_empty() {
        return Err("no resources selected");
    }
    if let Some(b) = branch {
        match ask(&format!(
            "GitHub default branch {b:?} for Actions and Sonar [Enter=use, skip]"
        ))?
        .as_str()
        {
            "" => args.extend(["--branch".into(), b]),
            "skip" => (),
            _ => return Err("invalid selection"),
        }
    }
    let mapping = Mapping::parse(&args)?;
    for pair in args.chunks_exact(2) {
        eprintln!("  {} {:?}", pair[0], pair[1]);
    }
    if ask(&format!("Save project {alias}? [y/N]"))? != "y" {
        eprintln!("Cancelled");
        return Ok(());
    }
    update_catalog(&dir, alias, Some(mapping), true)?;
    eprintln!("Saved {alias}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_a_unique_exact_match_is_selected() {
        let mut choices = vec![];
        add(
            &mut choices,
            "github",
            "demo",
            "org/demo",
            &json!({"default_branch":"main"}),
        );
        assert_eq!(choices[0].branch.as_deref(), Some("main"));
        assert_eq!(default_index(&choices), Some(0));
        add(&mut choices, "github", "demo", "team/demo", &json!({}));
        assert_eq!(default_index(&choices), None);
        assert!(rank("demo", "team/demo-tools", "") > 0);
        assert_eq!(rank("demo", "ABC", "Demo"), 0);
    }
    #[test]
    fn invalid_resources_are_excluded() {
        let mut choices = vec![];
        add(&mut choices, "github", "demo", "org/demo/other", &json!({}));
        add(&mut choices, "confluence", "demo", "DOC\"", &json!({}));
        add(
            &mut choices,
            "github",
            "demo",
            "org/demo",
            &json!({"default_branch":"bad\nbranch"}),
        );
        assert_eq!(choices.len(), 1);
        assert!(choices[0].branch.is_none());
    }
    #[test]
    fn response_shape_and_page_limits() {
        let list = Value::Array(vec![json!({"key":"ABC"}); 51]);
        assert!(page_items("github", "", &list).is_err());
        assert_eq!(page_items("jira", "", &list).unwrap().len(), 51);
        assert!(page_items("jira", "", &json!({"error":"bad"})).is_err());
        assert!(page_items("confluence", "results", &json!({"results":null})).is_err());
        assert!(page_items("sonar", "components", &json!({})).is_err());
        assert!(
            page_items("confluence", "results", &json!({"results":[]}))
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn folders_are_not_builds() {
        let mut choices = vec![];
        jobs(
            &mut choices,
            "demo",
            "",
            &[
                json!({"name":"bad","jobs":{},"color":"blue"}),
                json!({"name":"team","jobs":[{"name":"demo","color":"red"},{"name":"folder"},{"name":"../escape","color":"blue"}]}),
            ],
            1,
        );
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].id, "team/demo");
    }
    #[test]
    fn concurrent_creation_cannot_replace_an_alias() {
        let dir = tempfile::tempdir().unwrap();
        let create = |key: &str| {
            update_catalog(
                dir.path(),
                "demo",
                Some(Mapping::parse(&["--jira".into(), key.into()]).unwrap()),
                true,
            )
        };
        create("ABC").unwrap();
        assert!(create("XYZ").is_err());
        assert_eq!(
            read(dir.path()).unwrap()["demo"].jira.as_deref(),
            Some("ABC")
        );
    }
}

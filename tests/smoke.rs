mod common;
use serde_json::json;
#[test]
fn stdio() {
    let mut m = common::Mcp::start();
    let tools = m.send("tools/list", json!({}));
    for (name, fields) in [
        ("devops_project", &["project", "view", "start"][..]),
        (
            "jira_metadata",
            &["project", "issue_type", "field", "start"][..],
        ),
        (
            "devops_diagnose",
            &[
                "jenkins",
                "github",
                "sonar",
                "jira",
                "include_logs",
                "lookup_jira",
                "project",
                "build",
                "run",
                "jira_draft",
                "history",
            ][..],
        ),
        (
            "devops_read",
            &["request", "max_age_seconds", "if_none_match"][..],
        ),
        (
            "confluence_page",
            &["page", "section", "max_age_seconds", "if_none_match"][..],
        ),
        (
            "sonar_metrics",
            &["component", "branch", "new_code", "mqr"][..],
        ),
        ("sonar_files", &["component", "branch", "query", "page"][..]),
        ("sonar_issues", &["component", "kind", "rule", "page"][..]),
        (
            "github_runs",
            &["owner", "repo", "head_sha", "branch", "page"][..],
        ),
        (
            "github_jobs",
            &["owner", "repo", "run", "failures_only"][..],
        ),
        (
            "github_log",
            &[
                "owner",
                "repo",
                "job",
                "step",
                "context",
                "contains",
                "skip",
                "max_age_seconds",
            ][..],
        ),
        (
            "jenkins_log",
            &[
                "job",
                "build",
                "start",
                "context",
                "contains",
                "skip",
                "max_age_seconds",
            ][..],
        ),
    ] {
        let tool = tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap();
        for field in fields {
            assert!(
                tool["inputSchema"]["properties"].get(*field).is_some(),
                "{name} missing {field}"
            );
        }
    }
    let mut names: Vec<_> = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "confluence_page",
            "confluence_preview",
            "confluence_search",
            "devops_diagnose",
            "devops_project",
            "devops_read",
            "github_jobs",
            "github_log",
            "github_runs",
            "jenkins_log",
            "jira_metadata",
            "jira_preview",
            "jira_search",
            "jira_transitions",
            "preview_log",
            "sonar_files",
            "sonar_issues",
            "sonar_metrics"
        ]
    );
    let v = m.call("preview_log", json!({"sample":"ok\nERROR x\nERROR x"}));
    assert_eq!(v["first_line_count_text"], json!([[2, 2, "ERROR x"]]));
    m.close();
}

mod common;
use serde_json::json;
#[test]
fn stdio() {
    let mut m = common::Mcp::start();
    let tools = m.send("tools/list", json!({}));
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
            "devops_read",
            "jenkins_log",
            "jira_preview",
            "jira_search",
            "jira_transitions",
            "preview_log"
        ]
    );
    let v = m.call("preview_log", json!({"sample":"ok\nERROR x\nERROR x"}));
    assert_eq!(v["first_line_count_text"], json!([[2, 2, "ERROR x"]]));
    m.close();
}

// Cost of inspecting synthetic logs using the real MCP client and local HTTPS fixtures.
use crate::{api::Shared, common::Mcp};
use serde_json::{Value, json};
use std::fmt::Write;

pub fn check(m: &mut Mcp, state: &Shared) {
    let bpe = tiktoken_rs::o200k_base_singleton();
    let tokens = |v: &Value| bpe.encode_ordinary(&v.to_string()).len();
    let tools = m.send("tools/list", json!({}));
    for (name, args) in [
        (
            "jenkins_log",
            json!({"job":"demo","build":99,"context":true}),
        ),
        (
            "github_log",
            json!({"owner":"org","repo":"demo","job":99,"context":true}),
        ),
    ] {
        let schema = tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap();
        let mut savings = Vec::new();
        for distinct in [1, 8, 19] {
            let mut sample = String::new();
            for i in 0..2000 {
                if name == "github_log" {
                    write!(sample, "2026-01-01T10:00:00.{i:04}Z ").unwrap();
                }
                if i % 50 == 0 {
                    writeln!(sample, "ERROR test case {}", i / 50 % distinct).unwrap();
                } else {
                    writeln!(sample, "Running integration check {i} ... ok").unwrap();
                }
            }
            let raw = bpe.encode_ordinary(&sample).len();
            state.lock().unwrap().sample = sample;
            let mut cost = tokens(schema);
            let mut found = Vec::new();
            let mut request = json!({"name":name,"arguments":args});
            let mut calls = 0;
            loop {
                calls += 1;
                cost += tokens(&request);
                let result = m.send("tools/call", request.clone());
                cost += tokens(&result);
                let page: Value =
                    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
                assert_eq!(page["truncated"], false);
                for group in page["groups"].as_array().unwrap() {
                    let id = found.len();
                    assert_eq!(group["line"], 1 + 50 * id);
                    assert_eq!(group["count"], (39 - id) / distinct + 1);
                    found.push(group["text"].clone());
                }
                let Some(next) = page["next_skip"].as_u64() else {
                    break;
                };
                assert_eq!(next as usize, 6 * calls);
                assert!(next < distinct as u64);
                request["arguments"]["skip"] = json!(next);
            }
            assert_eq!(
                found,
                (0..distinct)
                    .map(|id| json!(format!("ERROR test case {id}")))
                    .collect::<Vec<_>>()
            );
            let saved = 100.0 * (1.0 - cost as f64 / raw as f64);
            println!(
                "{name} failures={distinct} calls={calls} raw={raw} compact={cost} saved={saved:.1}%"
            );
            savings.push(saved);
        }
        savings.sort_by(f64::total_cmp);
        assert!(savings[1] >= 70.0, "{name}: {savings:?}");
    }
}

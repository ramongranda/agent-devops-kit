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
            let bytes = sample.len();
            state.lock().unwrap().sample = sample;
            let before = state.lock().unwrap().downloads;
            let mut uncached = Vec::new();
            let mut elapsed = std::time::Duration::ZERO;
            let mut fresh_elapsed = std::time::Duration::ZERO;
            for skip in (0..distinct).step_by(6) {
                let mut fresh = args.clone();
                fresh["skip"] = json!(skip);
                fresh["max_age_seconds"] = json!(0);
                let start = std::time::Instant::now();
                uncached.push(m.call(name, fresh));
                fresh_elapsed += start.elapsed();
            }
            let after = state.lock().unwrap().downloads;
            assert_eq!(after - before, uncached.len());
            let mut cost = tokens(schema);
            let mut found = Vec::new();
            let mut request = json!({"name":name,"arguments":args});
            let mut calls = 0;
            loop {
                calls += 1;
                cost += tokens(&request);
                let start = std::time::Instant::now();
                let result = m.send("tools/call", request.clone());
                elapsed += start.elapsed();
                cost += tokens(&result);
                let page: Value =
                    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
                assert_eq!(page["truncated"], false);
                assert_eq!(page["age_seconds"].is_u64(), calls > 1);
                let mut comparable = page.clone();
                comparable.as_object_mut().unwrap().remove("age_seconds");
                assert_eq!(comparable, uncached[calls - 1]);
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
            assert_eq!(state.lock().unwrap().downloads - after, 1);
            assert_eq!(uncached.len(), calls);
            println!("{name} uncached={fresh_elapsed:?} cached={elapsed:?}");
            println!(
                "{name} downloads=1 bytes={bytes} avoided={}",
                (calls - 1) * bytes
            );
            let saved = 100.0 * (1.0 - cost as f64 / raw as f64);
            println!(
                "{name} failures={distinct} calls={calls} raw={raw} compact={cost} saved={saved:.1}%"
            );
            savings.push(saved);
        }
        check_refresh(m, state, name, args);
        savings.sort_by(f64::total_cmp);
        assert!(savings[1] >= 70.0, "{name}: {savings:?}");
    }
}

fn check_refresh(m: &mut Mcp, state: &Shared, name: &str, mut args: Value) {
    use expectrl::{Eof, Expect};
    args["skip"] = json!(6);
    let mut changed = args.clone();
    changed["context"] = json!(false);
    assert!(m.call(name, changed)["age_seconds"].is_null());
    let mut changed = args.clone();
    changed["contains"] = json!("impossible");
    assert_eq!(m.call(name, changed)["groups"], json!([]));
    assert!(m.call(name, args.clone())["age_seconds"].is_u64());
    if name == "github_log" {
        for (rotated, token) in [(true, "fixture-rotated"), (false, "fixture-github")] {
            state.lock().unwrap().rotated = rotated;
            let mut renew = crate::terminal(&["renew", "github"]);
            crate::password(&mut renew, token);
            renew.expect("github: verified").unwrap();
            renew.expect(Eof).unwrap();
            let page = m.call(name, args.clone());
            assert_eq!(page["age_seconds"].is_null(), rotated);
        }
    }
    let mut forced = args.clone();
    forced["max_age_seconds"] = json!(0);
    state.lock().unwrap().refuse_log = true;
    for request in [forced.clone(), args.clone()] {
        let response = m.send("tools/call", json!({"name":name,"arguments":request}));
        assert_eq!(response["isError"], true, "{response}");
    }
    state.lock().unwrap().refuse_log = false;
    assert!(m.call(name, forced)["age_seconds"].is_null());
    assert!(m.call(name, args.clone())["age_seconds"].is_null());
    if name == "jenkins_log" {
        state.lock().unwrap().live = true;
        args["skip"] = json!(0);
        let first = m.call(name, args.clone());
        assert_eq!(first["more_data"], true);
        args["skip"] = first["next_skip"].clone();
        let second = m.call(name, args.clone());
        assert!(second["age_seconds"].is_u64());
        assert_eq!(second["next_start"], first["next_start"]);
        args["start"] = second["next_start"].clone();
        args["skip"] = json!(0);
        let last = m.call(name, args);
        assert_eq!(last["groups"][0]["text"], "ERROR new");
        assert_eq!(last["more_data"], false);
        state.lock().unwrap().live = false;
    }
}

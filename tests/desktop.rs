#![cfg(target_os = "linux")]
#[path = "common/api.rs"]
mod api;
#[path = "common/budget.rs"]
mod budget;
mod common;
use common::{BIN, Mcp};
use expectrl::{Eof, Expect, Session, process::Termios, session::OsSession};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Write,
    process::{Command, Stdio},
    thread,
    time::Duration,
};
const SERVICES: [&str; 5] = ["jenkins", "jira", "confluence", "github", "sonar"];

fn terminal(args: &[&str]) -> OsSession {
    let mut cmd = Command::new(BIN);
    cmd.args(args);
    let mut session = Session::spawn(cmd).unwrap();
    session.set_expect_timeout(Some(Duration::from_secs(15)));
    session
}
fn password(p: &mut OsSession, value: &str) {
    p.expect("API token (hidden):").unwrap();
    for _ in 0..100 {
        if !p.is_echo().unwrap() {
            break;
        }
        thread::sleep(Duration::from_millis(10))
    }
    assert!(!p.is_echo().unwrap());
    p.send_line(value).unwrap();
}
fn setup(server: &str, first: bool) {
    let mut p = terminal(&["setup"]);
    for service in SERVICES {
        if first {
            p.expect("Configure ").unwrap();
            p.send_line("y").unwrap();
            p.expect("HTTPS").unwrap();
            p.send_line(format!("https://{server}/{service}")).unwrap();
            if service == "jenkins" {
                p.expect("user ID:").unwrap();
                p.send_line("alice").unwrap()
            }
            password(&mut p, &format!("fixture-{service}"));
        } else {
            p.expect("Enter=reuse").unwrap();
            p.send_line("").unwrap()
        }
        let output = p.expect(format!("{service}: verified")).unwrap();
        assert!(!String::from_utf8_lossy(output.before()).contains("fixture-"))
    }
    p.expect("Discover project").unwrap();
    p.send_line(if first { "demo" } else { "" }).unwrap();
    if first {
        for resource in [
            "team/demo",
            "ABC",
            "DOC",
            "org/demo",
            "org:demo",
            "release/v1",
        ] {
            p.expect(resource).unwrap();
            p.expect("Enter=").unwrap();
            p.send_line("").unwrap();
        }
        p.expect("Save project demo?").unwrap();
        p.send_line("y").unwrap();
        p.expect("Saved demo").unwrap();
        let data = Command::new(BIN)
            .args(["project", "show", "demo"])
            .output()
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&data.stdout).unwrap(),
            json!({"jenkins":"team/demo","jira":"ABC","confluence":"DOC","github":"org/demo","sonar":"org:demo","branch":"release/v1"})
        );
        assert!(
            Command::new(BIN)
                .args(["project", "remove", "demo"])
                .status()
                .unwrap()
                .success()
        );
    }
    p.expect(Eof).unwrap();
}

#[test]
#[ignore = "requires a Linux desktop keyring daemon and dbus-run-session"]
fn desktop() {
    // The test executable runs itself in a separate bus and empty home.
    if env::var_os("ADK_TEST_CHILD").is_none() {
        let dir = tempfile::tempdir().unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let status = Command::new("dbus-run-session")
            .env_clear()
            .env("HOME", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env("SSL_CERT_FILE", dir.path().join("cert.pem"))
            .env("ADK_TEST_CHILD", "1")
            .env("PATH", "/usr/bin:/bin")
            .args(["--"])
            .arg(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "desktop", "--nocapture"])
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let home = dirs::home_dir().unwrap();
    assert_eq!(home, dirs::runtime_dir().unwrap());
    assert!(home.starts_with(env::temp_dir()));
    let vault = home.join("Obsidian/SharedAgentMemory");
    fs::create_dir_all(&vault).unwrap();
    let mut daemon = Command::new("gnome-keyring-daemon")
        .args(["--foreground", "--unlock", "--components=secrets"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    daemon.stdin.take().unwrap().write_all(b"fixture").unwrap();
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    fs::write(home.join("cert.pem"), cert.cert.pem()).unwrap();
    let http = tiny_http::Server::https(
        "127.0.0.1:0",
        tiny_http::SslConfig {
            certificate: cert.cert.pem().into_bytes(),
            private_key: cert.key_pair.serialize_pem().into_bytes(),
        },
    )
    .unwrap();
    let endpoint = http.server_addr().to_string();
    let state = api::new();
    let server_state = state.clone();
    thread::spawn(move || {
        for r in http.incoming_requests() {
            api::handle(r, &server_state)
        }
    });
    thread::sleep(Duration::from_millis(500));
    setup(&endpoint, true);
    let report = |args: &[&str], ok: bool| {
        let out = Command::new(BIN)
            .args(["doctor", "--json"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(if ok { 0 } else { 1 }));
        assert!(out.stderr.is_empty());
        let text = String::from_utf8(out.stdout).unwrap();
        for secret in ["alice", "fixture-", "private-", &endpoint, "org/demo"] {
            assert!(!text.contains(secret))
        }
        let report: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(report["ok"], ok);
        report["checks"].as_array().unwrap().clone()
    };
    let checks = report(&[], true);
    for service in SERVICES.into_iter().chain(["markdown"]) {
        assert!(
            checks
                .iter()
                .any(|c| c["name"] == service && c["status"] == "ok")
        )
    }
    assert!(checks.iter().any(|c| {
        c["detail"]
            .as_str()
            .unwrap()
            .contains("edit=no comment=yes transition=unknown")
    }));
    assert_eq!(report(&["github", "--repo", "org/demo"], true).len(), 1);
    assert!(
        report(&["github", "--repo", "org/forbidden"], false)[0]["detail"]
            .as_str()
            .unwrap()
            .contains("permissions: 403")
    );
    let missing = home.join("missing");
    assert!(
        !Command::new(BIN)
            .args(["doctor", "confluence"])
            .env("AMK_VAULT", &missing)
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!missing.exists());
    assert!(state.lock().unwrap().writes.is_empty());
    let mut bad = terminal(&["renew", "jira"]);
    password(&mut bad, "rejected");
    bad.expect("access denied").unwrap();
    bad.expect(Eof).unwrap();
    setup(&endpoint, false);
    state.lock().unwrap().denied = true;
    assert!(
        report(&["sonar"], false)[0]["detail"]
            .as_str()
            .unwrap()
            .contains("identity: 401")
    );
    let mut denied = terminal(&["setup"]);
    for service in SERVICES {
        denied.expect("Enter=reuse").unwrap();
        denied
            .send_line(if matches!(service, "jira" | "sonar") {
                ""
            } else {
                "skip"
            })
            .unwrap()
    }
    assert!(
        !String::from_utf8_lossy(denied.expect("access denied").unwrap().before())
            .contains("API token")
    );
    // Only the verified Jira account participates, even though setup still fails.
    denied.expect("Discover project").unwrap();
    denied.send_line("demo").unwrap();
    denied.expect("jira [number, skip, Enter=1]").unwrap();
    denied.send_line("").unwrap();
    denied.expect("Save project demo?").unwrap();
    denied.send_line("y").unwrap();
    denied.expect("Saved demo").unwrap();
    denied
        .expect("some services could not be verified")
        .unwrap();
    denied.expect(Eof).unwrap();
    let shown = Command::new(BIN)
        .args(["project", "show", "demo"])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&shown.stdout).unwrap(),
        json!({"jira":"ABC"})
    );
    assert!(
        Command::new(BIN)
            .args(["project", "remove", "demo"])
            .status()
            .unwrap()
            .success()
    );
    state.lock().unwrap().denied = false;
    state.lock().unwrap().renewed = true;
    let mut renew = terminal(&["renew", "jira"]);
    password(&mut renew, "fixture-renewed");
    renew.expect("jira: verified").unwrap();
    renew.expect(Eof).unwrap();
    setup(&endpoint, false);
    let mut m = Mcp::start();
    exercise(&mut m, &state);
    profiles(&mut m, &state, &endpoint);
    audit(&endpoint);
    m.close();
    daemon.kill().unwrap();
    daemon.wait().unwrap();
}

fn exercise(m: &mut Mcp, state: &api::Shared) {
    sonar(m);
    let runs = m.call(
        "github_runs",
        json!({"owner":"org","repo":"demo","branch":"release/v1","head_sha":"a".repeat(40)}),
    );
    assert_eq!(runs["runs"][0]["run"], 9);
    assert_eq!(runs["next_page"], 2);
    let jobs = m.call(
        "github_jobs",
        json!({"owner":"org","repo":"demo","run":9,"failures_only":true}),
    );
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(jobs["jobs"][0]["failed_steps"][0]["step"], 2);
    let step = m.call(
        "github_log",
        json!({"owner":"org","repo":"demo","job":22,"step":2,"context":true}),
    );
    assert_eq!(
        step["groups"],
        json!([{"before":"[redacted]","after":"[redacted]","line":2,"text":"##[error]compile","count":2}])
    );
    assert_eq!(step["redacted_lines"], 2);
    assert!(!step.to_string().contains("private-test"));
    let job = m.call(
        "github_log",
        json!({"owner":"org","repo":"demo","job":22,"contains":"warning"}),
    );
    assert_eq!(job["groups"][0]["text"], "warning: test");
    let refused = m.send(
        "tools/call",
        json!({"name":"github_log","arguments":{"owner":"org","repo":"demo","job":24}}),
    );
    assert!(refused.to_string().contains("unapproved download origin"));
    assert!(!refused.to_string().contains("private-test"));
    for (request, expected) in [
        (
            json!({"service":"jenkins","job":"team/demo","build":3}),
            "SUCCESS",
        ),
        (json!({"service":"jira","issue":"ABC-1"}), "sample"),
        (
            json!({"service":"github","owner":"org","repo":"demo","run":9}),
            "completed",
        ),
        (json!({"service":"confluence","page":7}), "Guide"),
        (json!({"service":"sonar","project":"test"}), "OK"),
    ] {
        assert!(
            m.call("devops_read", json!({"request":request}))
                .to_string()
                .contains(expected)
        );
    }
    let log = m.call(
        "jenkins_log",
        json!({"job":"team/demo","build":3,"context":true}),
    );
    assert!(log.to_string().len() < 600);
    assert_eq!(
        log["groups"],
        json!([{"line":10002,"text":"ERROR compile","count":2,"before":"[redacted]","after":"[redacted]"}])
    );
    assert_eq!(log["redacted_lines"], 2);
    assert_eq!(log["next_start"], 41000);
    assert_eq!(log["more_data"], true);
    let rejected = m.send(
        "tools/call",
        json!({"name":"jenkins_log","arguments":{"job":"team/demo","build":3,"start":5}}),
    );
    assert!(rejected.to_string().contains("unknown log offset"));
    let more = m.call(
        "jenkins_log",
        json!({"job":"team/demo","build":3,"start":41000,"contains":"WARNING"}),
    );
    assert_eq!(more["more_data"], false);
    assert_eq!(more["groups"][0]["text"], "warning: retry");
    budget::check(m, state);
    diagnose(m, state);
    project_diagnosis(m);
    cache_reads(m, state);
    policies(m, state);
    wiki(m, state);
    jira(m, state);
    create_incident(m, state);
    for entry in walkdir::WalkDir::new(dirs::home_dir().unwrap())
        .into_iter()
        .flatten()
    {
        if entry.file_type().is_file()
            && matches!(
                entry.path().extension().and_then(|s| s.to_str()),
                Some("md" | "json")
            )
        {
            assert!(
                !fs::read_to_string(entry.path())
                    .unwrap()
                    .contains("fixture-")
            )
        }
    }
}

fn approve(draft: &Value, answer: &str, expected: &str, after_prompt: impl FnOnce()) {
    let mut p = terminal(&["approve", draft["approval_id"].as_str().unwrap()]);
    if !answer.is_empty() {
        p.expect("to approve:").unwrap();
        after_prompt();
        p.send_line(answer).unwrap();
    }
    p.expect(expected).unwrap();
    p.expect(Eof).unwrap();
}

fn wiki(m: &mut Mcp, state: &api::Shared) {
    let results = m.call(
        "confluence_search",
        json!({"cql":"type=page AND space=\"DOC\"","limit":1}),
    );
    assert_eq!(results["next_start"], 1);
    assert!(results["results"][0].get("body").is_none());
    let outline = m.call("confluence_page", json!({"page":7}));
    assert_eq!(outline["outline"][1]["heading"], "Start");
    assert!(!outline.to_string().contains("private-tail"));
    let part = m.call(
        "confluence_page",
        json!({"page":7,"version":8,"section":1,"chars":4}),
    );
    assert_eq!(part["text"], "Hola");
    assert_eq!(part["next_start"], 4);
    let append = json!({"action":"append","page":7,"version":8});
    let draft = m.call(
        "confluence_preview",
        json!({"target":append,"markdown":"cancel"}),
    );
    approve(&draft, "no", "cancelled", || {});
    let draft = m.call(
        "confluence_preview",
        json!({"target":append,"markdown":"old"}),
    );
    approve(&draft, "PUBLISH", "page changed", || {
        state.lock().unwrap().pages["7"]["version"]["number"] = json!(9)
    });
    let updated = m.call("confluence_page", json!({"page":7}));
    assert_eq!(updated["version"], 9);
    let home = dirs::home_dir().unwrap();
    let local = home.join("example.md");
    fs::write(&local, "**Additional**").unwrap();
    let prepared = Command::new(BIN)
        .arg("confluence-draft")
        .arg(&local)
        .args(["append", "7", "9"])
        .output()
        .unwrap();
    assert!(prepared.status.success());
    fs::write(&local, "changed after preview").unwrap();
    approve(
        &serde_json::from_slice(&prepared.stdout).unwrap(),
        "PUBLISH",
        "Published page",
        || {},
    );
    assert!(
        state.lock().unwrap().pages["7"]["body"]["storage"]["value"]
            .as_str()
            .unwrap()
            .starts_with("<p>Existing</p><p><strong>Additional")
    );
    let draft=m.call("confluence_preview",json!({"target":{"action":"create","space":"DOC","title":"Architecture","parent":7},"markdown":"# Flow\n\n```mermaid\nflowchart LR\n A --> B\n```"}));
    assert_eq!(draft["png_count"], 1);
    approve(&draft, "PUBLISH", "Published page", || {});
    {
        let s = state.lock().unwrap();
        let storage = s.pages["8"]["body"]["storage"]["value"].as_str().unwrap();
        assert!(
            storage.contains(&s.attachments[0])
                && storage.contains("<ac:image>")
                && !storage.contains("flowchart")
        );
    }
    let draft = m.call(
        "confluence_preview",
        json!({"target":{"action":"replace","page":8,"version":2},"markdown":"New"}),
    );
    approve(&draft, "PUBLISH", "Published page", || {});
    assert_eq!(
        state.lock().unwrap().pages["8"]["body"]["storage"]["value"]
            .as_str()
            .unwrap()
            .trim(),
        "<p>New</p>"
    );
    let root = home.join("Obsidian/SharedAgentMemory/Projects");
    let site = fs::read_dir(root.join("Confluence"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name();
    let tree = root
        .join("Confluence")
        .join(&site)
        .join("Engineering/Platform");
    let history = root.join("Confluence History").join(site);
    assert!(!tree.with_extension("md").exists());
    assert!(
        fs::read_to_string(history.join("7/v8.md"))
            .unwrap()
            .contains("private-tail")
    );
    let guide = fs::read_to_string(tree.join("Guide.md")).unwrap();
    assert!(guide.contains("Hola") && guide.contains("**Additional**"));
    let md = fs::read_to_string(history.join("8/v2.md")).unwrap();
    assert!(md.contains("```mermaid") && md.contains("A --> B"));
    let md = fs::read_to_string(tree.join("Guide/Architecture.md")).unwrap();
    assert!(md.contains("New") && !md.contains("mermaid"));
}

fn jira(m: &mut Mcp, state: &api::Shared) {
    let snapshot = json!({"request":{"service":"jira","issue":"ABC-1"},"max_age_seconds":60});
    assert_eq!(m.call("devops_read", snapshot.clone())["summary"], "sample");
    assert_eq!(
        m.call("jira_search", json!({"jql":"project = ABC","limit":1}))["next_start"],
        1
    );
    assert_eq!(
        m.call("jira_transitions", json!({"issue":"ABC-1"}))[0]["id"],
        "31"
    );
    let mut propose =
        |change: Value| m.call("jira_preview", json!({"issue":"ABC-1","change":change}));
    let draft = propose(json!({"action":"comment","body":"cancel"}));
    approve(&draft, "no", "cancelled", || {});
    approve(&draft, "", "draft missing or consumed", || {});
    let draft = propose(json!({"action":"edit","summary":"old"}));
    approve(&draft, "ABC-1", "issue or account changed", || {
        state.lock().unwrap().ticket["fields"]["updated"] = json!("concurrent")
    });
    assert!(state.lock().unwrap().writes.is_empty());
    let draft =
        propose(json!({"action":"edit","summary":"updated","description":"new description"}));
    approve(&draft, "ABC-1", "Jira change verified", || {});
    assert_eq!(state.lock().unwrap().ticket["fields"]["summary"], "updated");
    let draft = propose(json!({"action":"comment","body":"sample comment"}));
    approve(&draft, "ABC-1", "Jira change verified", || {});
    approve(&draft, "", "draft missing or consumed", || {});
    let draft = propose(json!({"action":"transition","id":"31"}));
    approve(&draft, "ABC-1", "Jira change verified", || {});
    assert_eq!(m.call("devops_read", snapshot)["summary"], "updated");
    let s = state.lock().unwrap();
    assert_eq!(s.writes.len(), 3);
    assert_eq!(s.writes[1]["body"], "sample comment");
}

fn sonar(m: &mut Mcp) {
    let gate = m.call(
        "devops_read",
        json!({"request":{"service":"sonar","project":"test","branch":"release/v1"}}),
    );
    assert_eq!(gate["failed"], json!(["new_coverage"]));
    let project = m.call(
        "sonar_metrics",
        json!({"component":"test","branch":"release/v1"}),
    );
    assert_eq!(project["metrics"]["coverage"], "82.5");
    assert_eq!(project["metrics"]["vulnerabilities"], "0");
    assert_eq!(project["metrics"]["sqale_index"], "120");
    assert_eq!(project["metrics"]["duplicated_lines_density"], "4.2");
    let files = m.call(
        "sonar_files",
        json!({"component":"test","query":"lib.rs","branch":"release/v1"}),
    );
    assert_eq!(files["files"][0]["metrics"]["coverage"], "96.5");
    assert!(files["next_page"].is_null());
    let file = &files["files"][0]["component"];
    let measures = m.call(
        "sonar_metrics",
        json!({"component":file,"branch":"release/v1","new_code":true}),
    );
    assert_eq!(measures["metrics"]["new_coverage"], "0.0");
    assert_eq!(measures["metrics"]["new_technical_debt"], "30");
    assert!(
        measures["missing"]
            .as_array()
            .unwrap()
            .contains(&json!("new_duplicated_lines"))
    );
    let issues=m.call("sonar_issues",json!({"component":file,"branch":"release/v1","rule":"rust:S100","kind":"code_smell","new_code":true,"mqr":true}));
    assert_eq!(issues["issues"][0]["impacts"][0]["severity"], "LOW");
    assert_eq!(issues["issues"][0]["line"], 5);
    assert!(!issues.to_string().contains("unneeded-detail"));
    let first = m.call(
        "sonar_issues",
        json!({"component":"test","kind":"vulnerability"}),
    );
    assert_eq!(first["next_page"], 2);
    let last = m.call(
        "sonar_issues",
        json!({"component":"test","kind":"vulnerability","page":2}),
    );
    assert!(last["next_page"].is_null());
    assert_eq!(last["issues"][0]["type"], "VULNERABILITY");
}

fn profiles(original: &mut Mcp, state: &api::Shared, server: &str) {
    let cli = |args: &[&str], ok: bool| {
        let out = Command::new(BIN).args(args).output().unwrap();
        assert_eq!(out.status.success(), ok, "{args:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(cli(&["profile", "current"], true).trim(), "default");
    cli(&["profile", "use", "missing"], false);
    let root = dirs::config_dir().unwrap().join("agent-devops-kit");
    let dev = root.join("profiles/dev");
    fs::create_dir_all(&dev).unwrap();
    // A copy of the exact host configuration must not unlock the original token.
    fs::copy(root.join("jira.json"), dev.join("jira.json")).unwrap();
    let report = cli(&["--profile", "dev", "doctor", "jira", "--json"], false);
    assert!(report.contains("AMK: run setup"));
    fs::remove_file(dev.join("jira.json")).unwrap();
    state.lock().unwrap().renewed = false;
    let mut p = terminal(&["--profile", "dev", "setup"]);
    for service in SERVICES {
        p.expect(format!("Configure {service}?")).unwrap();
        if matches!(service, "jira" | "confluence") {
            p.send_line("y").unwrap();
            p.expect("HTTPS").unwrap();
            p.send_line(format!("https://{server}/{service}")).unwrap();
            password(&mut p, &format!("fixture-{service}"));
            p.expect(format!("{service}: verified")).unwrap();
        } else {
            p.send_line("n").unwrap()
        }
    }
    p.expect("Discover project").unwrap();
    p.send_line("").unwrap();
    p.expect(Eof).unwrap();
    let mut cancel = terminal(&["--profile", "dev", "project", "discover", "demo"]);
    for key in ["ABC", "DOC"] {
        cancel.expect(key).unwrap();
        cancel.expect("Enter=").unwrap();
        cancel.send_line("").unwrap();
    }
    cancel.expect("Save project demo?").unwrap();
    cancel.send_line("").unwrap();
    cancel.expect("Cancelled").unwrap();
    cancel.expect(Eof).unwrap();
    assert!(!dev.join("projects.json").exists());
    // A failed second page must not expose a partial list from the first.
    state.lock().unwrap().malformed_jira = true;
    state.lock().unwrap().fail_space_page = true;
    let mut broken = terminal(&["--profile", "dev", "project", "discover", "demo"]);
    broken.expect("jira – invalid discovery response").unwrap();
    broken.expect("confluence – 429 rate limited").unwrap();
    broken.expect("no resources selected").unwrap();
    broken.expect(Eof).unwrap();
    assert!(!dev.join("projects.json").exists());
    state.lock().unwrap().fail_space_page = false;
    let mut partial = terminal(&["--profile", "dev", "project", "discover", "demo"]);
    partial.expect("jira – invalid discovery response").unwrap();
    partial
        .expect("confluence [number, skip, Enter=1]")
        .unwrap();
    partial.send_line("").unwrap();
    partial.expect("Save project demo?").unwrap();
    partial.send_line("y").unwrap();
    partial.expect("Saved demo").unwrap();
    partial.expect(Eof).unwrap();
    let shown = cli(&["--profile", "dev", "project", "show", "demo"], true);
    assert_eq!(
        serde_json::from_str::<Value>(&shown).unwrap(),
        json!({"confluence":"DOC"})
    );
    cli(&["--profile", "dev", "project", "remove", "demo"], true);
    state.lock().unwrap().malformed_jira = false;
    assert!(cli(&["profile", "list"], true).contains("* default"));
    cli(&["profile", "use", "dev"], true);
    let report = cli(&["doctor", "jira", "--json"], true);
    assert_eq!(
        serde_json::from_str::<Value>(&report).unwrap()["profile"],
        "dev"
    );
    cli(&["--profile", "default", "doctor", "jira"], false);
    cli(&["doctor", "jenkins"], false);
    assert!(cli(&["policy", "show"], true).contains("jira=read-only confluence=read-only"));
    cli(&["policy", "set", "approval", "jira"], true);
    assert!(
        cli(&["--profile", "default", "policy", "show"], true)
            .contains("jira=approval confluence=approval")
    );
    let mut other = Mcp::start();
    assert_eq!(
        other.call("devops_project", json!({}))["projects"],
        json!([])
    );
    assert_eq!(
        original.call("devops_project", json!({}))["projects"],
        json!(["demo"])
    );
    let draft = other.call(
        "jira_preview",
        json!({"issue":"ABC-1","change":{"action":"comment","body":"dev draft"}}),
    );
    assert_eq!(draft["profile"], "dev");
    // The test PUT only stores body.storage. Supply the rendered view for the new reader.
    state.lock().unwrap().pages["7"]["body"]["view"] = json!({"value":"<p>Rendered page</p>"});
    let page = other.call("confluence_page", json!({"page":7}));
    let original_page = original.call("confluence_page", json!({"page":7}));
    let id = page["amk"].as_str().unwrap();
    assert!(id.starts_with("Projects/Confluence/dev-"));
    assert_eq!(
        id.replace("Confluence/dev-", "Confluence/"),
        original_page["amk"].as_str().unwrap()
    );
    assert!(
        dirs::home_dir()
            .unwrap()
            .join("Obsidian/SharedAgentMemory")
            .join(id)
            .is_file()
    );

    cli(&["profile", "use", "default"], true);
    approve(&draft, "", "draft missing or consumed", || {});
    let file = draft["approval_id"].as_str().unwrap();
    let path = root.join("jira-drafts").join(file);
    fs::copy(dev.join("jira-drafts").join(file), &path).unwrap();
    approve(&draft, "", "draft belongs to another profile", || {});
    assert!(path.exists());
    let mut p = terminal(&["--profile", "dev", "approve", file]);
    p.expect("Profile dev").unwrap();
    p.expect("to approve:").unwrap();
    p.send_line("no").unwrap();
    p.expect("cancelled").unwrap();
    p.expect(Eof).unwrap();
    other.close();
    state.lock().unwrap().renewed = true;
    cli(&["doctor", "jira"], true);
    cli(&["--profile", "dev", "doctor", "jira"], false);
}

fn policies(m: &mut Mcp, state: &api::Shared) {
    let set = |args: &[&str]| {
        let out = Command::new(BIN)
            .args(["policy", "set"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    let jira = json!({"issue":"ABC-1","change":{"action":"comment","body":"never sent"}});
    let wiki = json!({"target":{"action":"append","page":7,"version":8},"markdown":"never sent"});
    let denied = |m: &mut Mcp, name: &str, args: &Value| {
        let v = m.send("tools/call", json!({"name":name,"arguments":args}));
        assert_eq!(v["isError"], true);
        assert!(v.to_string().contains("read-only profile policy"));
    };
    denied(m, "jira_preview", &jira);
    denied(
        m,
        "devops_diagnose",
        &json!({"github":{"owner":"org","repo":"demo","run":9},"jira_draft":{"project":"ABC","issue_type":"Bug"}}),
    );
    denied(m, "confluence_preview", &wiki);
    let output = Command::new(BIN)
        .args(["confluence-draft", "missing.md", "append", "7", "8"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("read-only profile policy"));
    let root = dirs::config_dir().unwrap().join("agent-devops-kit");
    assert!(!root.join("jira-drafts").exists());
    assert!(!root.join("confluence-drafts").exists());
    set(&["approval", "jira"]);
    denied(m, "confluence_preview", &wiki);
    let d = m.call("jira_preview", jira);
    set(&["read-only"]);
    approve(&d, "", "read-only profile policy", || {});
    set(&["approval", "jira"]);
    approve(&d, "ABC-1", "read-only profile policy", || {
        set(&["read-only", "jira"])
    });
    assert!(state.lock().unwrap().writes.is_empty());
    set(&["approval", "confluence"]);
    let d = m.call("confluence_preview", wiki);
    let pages = state.lock().unwrap().pages.clone();
    approve(&d, "PUBLISH", "read-only profile policy", || {
        set(&["read-only"])
    });
    assert_eq!(state.lock().unwrap().pages, pages);
    assert!(state.lock().unwrap().attachments.is_empty());
    let out = Command::new(BIN)
        .args(["doctor", "jira", "--json"])
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        result["policy"],
        json!({"jira":"read-only","confluence":"read-only"})
    );
    assert_eq!(result["ok"], true);
    set(&["approval"]);
}

fn audit(endpoint: &str) {
    let query = |args: &[&str]| {
        let out = Command::new(BIN).args(args).output().unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let mut m = Mcp::start_as("codex_cli_rs");
    let payload = json!({"sample":"ERROR secret-do-not-log"});
    let out = m.call("preview_log", payload.clone());
    m.close();
    let row = query(&["audit", "--json", "--agent", "codex", "--limit", "1"]);
    assert_eq!(row[0]["operation"], "preview_log");
    assert_eq!(row[0]["result"], "ok");
    assert_eq!(
        row[0]["estimated_input_tokens"],
        payload.to_string().len().div_ceil(4)
    );
    assert_eq!(
        row[0]["estimated_output_tokens"],
        out.to_string().len().div_ceil(4)
    );
    let report = query(&["audit", "--json", "--agent", "codex", "--summary"]);
    assert_eq!(report["events"], 1);
    assert_eq!(
        report["estimated_output_tokens"],
        row[0]["estimated_output_tokens"]
    );
    let mut m = Mcp::start_as("sensitive-client-identifier");
    m.call("preview_log", json!({"sample":"error do-not-log"}));
    m.close();
    let events = query(&["audit", "--json", "--limit", "500"]);
    let events = events.as_array().unwrap();
    assert!(events.iter().all(|e| e["profile"] == "default"));
    assert!(events.iter().any(|e| e["service"] == "jira"
        && e["operation"] == "jira_preview"
        && e["result"] == "denied"));
    assert!(events.iter().any(|e| e["agent"] == "cli"
        && e["operation"] == "confluence_approve"
        && e["result"] == "ok"));
    assert!(
        events
            .iter()
            .any(|e| e["service"] == "jenkins" && e["operation"] == "devops_read")
    );
    assert!(
        events
            .iter()
            .any(|e| e["operation"] == "jira_approve" && e["result"] == "cancelled")
    );
    let dev = query(&["--profile", "dev", "audit", "--json", "--service", "jira"]);
    assert!(!dev.as_array().unwrap().is_empty());
    assert!(
        dev.as_array()
            .unwrap()
            .iter()
            .all(|e| e["profile"] == "dev" && e["service"] == "jira")
    );
    let root = dirs::config_dir().unwrap().join("agent-devops-kit");
    for path in [
        root.join("audit.jsonl"),
        root.join("profiles/dev/audit.jsonl"),
    ] {
        let raw = fs::read_to_string(path).unwrap();
        for secret in [
            "alice",
            "sensitive-client-identifier",
            "do-not-log",
            "ABC-1",
            "fixture-",
            "private-tail",
            "sample comment",
            "dev draft",
            endpoint,
        ] {
            assert!(!raw.contains(secret));
        }
    }
}

fn cache_reads(m: &mut Mcp, state: &api::Shared) {
    let request = json!({"service":"jira","issue":"ABC-1"});
    let first = m.call(
        "devops_read",
        json!({"request":request,"max_age_seconds":60}),
    );
    let reads = state.lock().unwrap().jira_reads;
    let repeat = m.call(
        "devops_read",
        json!({"request":request,"max_age_seconds":60,"if_none_match":first["etag"]}),
    );
    assert_eq!(repeat["unchanged"], true);
    assert!(repeat.get("summary").is_none());
    assert_eq!(state.lock().unwrap().jira_reads, reads);
    state.lock().unwrap().ticket["fields"]["summary"] = json!("remote");
    let changed = m.call(
        "devops_read",
        json!({"request":request,"max_age_seconds":0,"if_none_match":first["etag"]}),
    );
    assert_eq!(changed["summary"], "remote");
    assert_ne!(changed["etag"], first["etag"]);
    state.lock().unwrap().ticket["fields"]["summary"] = json!("sample");
    assert_eq!(
        m.call("devops_read", json!({"request":request}))["summary"],
        "sample"
    );
    assert_eq!(state.lock().unwrap().jira_reads, reads + 2);

    let page = m.call("confluence_page", json!({"page":7,"max_age_seconds":0}));
    let bodies = state.lock().unwrap().page_bodies;
    let checks = state.lock().unwrap().page_checks;
    let same = m.call(
        "confluence_page",
        json!({"page":7,"if_none_match":page["etag"]}),
    );
    assert_eq!(same["unchanged"], true);
    assert!(same.to_string().len() < page.to_string().len());
    eprintln!(
        "Confluence response bytes, full {} repeated {}",
        page.to_string().len(),
        same.to_string().len()
    );
    assert_eq!(state.lock().unwrap().page_bodies, bodies);
    assert_eq!(state.lock().unwrap().page_checks, checks + 1);
    let home = dirs::home_dir().unwrap().join("Obsidian/SharedAgentMemory");
    let path = home.join(page["amk"].as_str().unwrap());
    fs::remove_file(&path).unwrap();
    m.call("confluence_page", json!({"page":7,"section":1,"version":8}));
    assert!(fs::read_to_string(path).unwrap().contains("private-tail"));
    assert_eq!(state.lock().unwrap().page_bodies, bodies);
    state.lock().unwrap().page_denied = true;
    let denied = m.send(
        "tools/call",
        json!({"name":"confluence_page","arguments":{"page":7}}),
    );
    assert_eq!(denied["isError"], true);
    assert!(denied.to_string().contains("403"));
    state.lock().unwrap().page_denied = false;
    m.call("confluence_page", json!({"page":7}));
    assert_eq!(state.lock().unwrap().page_bodies, bodies + 1);
}

fn diagnose(m: &mut Mcp, state: &api::Shared) {
    let writes = state.lock().unwrap().writes.len();
    let mut args = json!({"jenkins":{"job":"team/demo","build":4},
        "github":{"owner":"org","repo":"demo","run":9},
        "jira":"ABC-1","sonar":{"project":"test","branch":"release/v1"}});
    let report = m.call("devops_diagnose", args.clone());
    let e = &report["evidence"];
    history(m, &report);
    assert_eq!(report["revision"], json!({"sha":"match","branch":"match"}));
    assert_eq!(e["jenkins"]["since_success"], "changed_commit");
    assert_eq!(e["jenkins"]["candidate_commit"], "a".repeat(40));
    assert_eq!(e["jenkins"]["previous"]["build"], 3);
    assert_eq!(e["sonar"]["sha"], "a".repeat(40));
    assert!(!report.to_string().contains("private-message"));
    let mut auto = json!({"github":args["github"],"include_logs":false});
    let before = state.lock().unwrap().jira_reads;
    let found = m.call("devops_diagnose", auto.clone());
    assert_eq!(found["evidence"]["github"]["issue_keys"], json!(["ABC-1"]));
    assert_eq!(state.lock().unwrap().jira_reads, before);
    auto["lookup_jira"] = json!(true);
    assert_eq!(
        m.call("devops_diagnose", auto)["evidence"]["jira"]["key"],
        "ABC-1"
    );
    assert_eq!(state.lock().unwrap().jira_reads, before + 1);
    let mismatch=m.call("devops_diagnose",json!({"github":args["github"],"jenkins":{"job":"team/demo","build":3},"lookup_jira":true,"include_logs":false}));
    assert_eq!(mismatch["revision"]["sha"], "mismatch");
    assert!(mismatch["evidence"].get("jira").is_none());
    let fallback = m.call("devops_diagnose", json!({"sonar":{"project":"test"}}));
    assert_eq!(fallback["evidence"]["sonar"]["status"], "OK");
    assert!(fallback["evidence"]["sonar"].get("sha").is_none());
    assert_eq!(
        report["hypotheses"],
        json!({"quality_gate":["jenkins","sonar"],"compilation":["jenkins","github"]})
    );
    assert_eq!(report["jira_mentions"], json!(["jenkins"]));
    assert_eq!(e["jira"]["status"], "Open");
    assert!(e["jira"].get("assignee").is_none());
    assert_eq!(e["jenkins"]["errors"].as_array().unwrap().len(), 2);
    assert_eq!(e["jenkins"]["more_log"], true);
    assert_eq!(e["jenkins"]["redacted_lines"], 1);
    assert_eq!(e["github"]["step"], 2);
    assert_eq!(e["github"]["errors"][0]["count"], 2);
    assert_eq!(e["sonar"]["failed"], json!(["new_coverage"]));
    assert!(!report.to_string().contains("hidden"));
    assert!(report.to_string().len() < 1500);
    args["include_logs"] = json!(false);
    let status = m.call("devops_diagnose", args.clone());
    assert_eq!(status["hypotheses"], json!({"quality_gate":["sonar"]}));
    assert!(status["evidence"]["github"].get("errors").is_none());
    args["github"]["run"] = json!(10);
    args["jenkins"]["build"] = json!(3);
    let partial = m.call("devops_diagnose", args.clone());
    assert_eq!(partial["unavailable"], json!(["github"]));
    assert_eq!(partial["evidence"]["jenkins"]["result"], "SUCCESS");
    assert!(!partial.to_string().contains("private-body"));
    let denied = m.send(
        "tools/call",
        json!({"name":"devops_diagnose","arguments":{"github":args["github"]}}),
    );
    assert_eq!(denied["isError"], true);
    assert!(!denied.to_string().contains("private-body"));
    assert_eq!(writes, state.lock().unwrap().writes.len());
}

fn history(m: &mut Mcp, report: &Value) {
    for s in ["jenkins", "github", "sonar"] {
        assert_eq!(report["history"][s]["occurrences"], 1, "{report}");
    }
    let id = report["history"]["jenkins"]["id"].as_str().unwrap();
    let path = dirs::home_dir().unwrap().join(format!(
        "Obsidian/SharedAgentMemory/Projects/Agent DevOps Kit/Diagnostics/default/{id}.md"
    ));
    let initial = fs::read_to_string(&path).unwrap();
    for text in [
        "ERROR",
        "compile",
        "ABC-1",
        "fixture-",
        "team/demo",
        "release/v1",
        "hidden",
    ] {
        assert!(!initial.contains(text));
    }
    let mut args = json!({"jenkins":{"job":"team/demo","build":4}});
    let again = m.call("devops_diagnose", args.clone());
    assert_eq!(again["history"]["jenkins"]["occurrences"], 1);
    assert_eq!(initial, fs::read_to_string(&path).unwrap());
    let solution = "Fix unexpected token in /home/runner/work/agent-devops-kit/agent-devops-kit/src/main.rs by reverting commit 0123456789abcdef0123456789abcdef01234567";
    for (answer, expected) in [("no", "cancelled"), ("yes", "AMK updated")] {
        let mut p = terminal(&["resolve", id]);
        p.expect("Verified solution").unwrap();
        p.send_line(solution).unwrap();
        p.expect("Type yes").unwrap();
        p.send_line(answer).unwrap();
        p.expect(expected).unwrap();
        p.expect(Eof).unwrap();
        if answer == "no" {
            assert_eq!(initial, fs::read_to_string(&path).unwrap());
        }
    }
    let mut other = Mcp::start_as("copilot");
    args["jenkins"]["build"] = json!(5);
    args["history"] = json!(false);
    assert!(
        other
            .call("devops_diagnose", args.clone())
            .get("history")
            .is_none()
    );
    args["history"] = json!(true);
    let next = other.call("devops_diagnose", args.clone());
    assert_eq!(next["history"]["jenkins"]["solution"], solution);
    assert_eq!(next["history"]["jenkins"]["occurrences"], 2);
    other.close();
    let mut deny = terminal(&["resolve", id]);
    deny.expect("Verified solution").unwrap();
    deny.send_line("fixture-jenkins").unwrap();
    deny.expect("without sensitive data").unwrap();
    deny.expect(Eof).unwrap();
    let mut clear = terminal(&["resolve", id]);
    clear.expect("Verified solution").unwrap();
    clear.send_line("-").unwrap();
    clear.expect("Type yes").unwrap();
    clear.send_line("yes").unwrap();
    clear.expect("AMK updated").unwrap();
    clear.expect(Eof).unwrap();
    let cleared = m.call("devops_diagnose", args.clone());
    assert!(cleared["history"]["jenkins"].get("solution").is_none());
    assert_eq!(cleared["history"]["jenkins"]["occurrences"], 2);
    fs::write(&path, "keep this edit").unwrap();
    let conflict = m.call("devops_diagnose", args);
    assert_eq!(conflict["history"]["jenkins"]["unavailable"], true);
    assert_eq!(conflict["evidence"]["jenkins"]["result"], "FAILURE");
    assert_eq!(fs::read_to_string(path).unwrap(), "keep this edit");
}

fn create_incident(m: &mut Mcp, state: &api::Shared) {
    let projects = m.call("jira_metadata", json!({}));
    assert_eq!(projects["projects"][0]["key"], "ABC");
    assert!(!projects.to_string().contains("private-host"));
    let types = m.call("jira_metadata", json!({"project":"ABC"}));
    assert_eq!(types["issue_types"][1]["name"], "Bug");
    let legacy = m.call("jira_metadata", json!({"project":"OLD","issue_type":"Bug"}));
    assert_eq!(legacy["fields"][0]["field"], "customfield_42");
    let denied = m.send(
        "tools/call",
        json!({"name":"jira_metadata","arguments":{"project":"NO"}}),
    );
    assert_eq!(denied["isError"], true);
    let options = m.call(
        "jira_metadata",
        json!({"project":"ABC","issue_type":"Bug","field":"customfield_123"}),
    );
    assert_eq!(options["next_start"], 20);
    assert!(!options.to_string().contains("private-host"));
    let last = m.call(
        "jira_metadata",
        json!({"project":"ABC","issue_type":"Bug","field":"customfield_123","start":20}),
    );
    assert_eq!(last["allowed"][1]["id"], "22");
    let mut target = json!({"project":"ABC","issue_type":"Bug"});
    for value in [None, Some(json!({"id":"99"}))] {
        if let Some(value) = value {
            target["fields"] = json!({"customfield_123":value});
        }
        let result=m.call("devops_diagnose",json!({"github":{"owner":"org","repo":"demo","run":9},"include_logs":false,"jira_draft":target}));
        assert_eq!(
            result["jira_draft"]["field_problems"][0]["field"],
            "customfield_123"
        );
        assert!(result["jira_draft"].get("approval_id").is_none());
    }
    target["fields"] = json!({"customfield_123":{"id":"22"}});
    let args = json!({"github":{"owner":"org","repo":"demo","run":9},"sonar":{"project":"test","branch":"release/v1"},"jira_draft":target});
    let good=m.send("tools/call",json!({"name":"devops_diagnose","arguments":{"jenkins":{"job":"team/demo","build":3},"jira_draft":target}}));
    assert_eq!(good["isError"], true);
    assert!(good.to_string().contains("no diagnosed failure"));
    let history = m.call("devops_diagnose", json!({"github":args["github"]}));
    let id = history["history"]["github"]["id"].as_str().unwrap();
    let mut resolve = terminal(&["resolve", id]);
    resolve.expect("Verified solution").unwrap();
    resolve.send_line("Rebuild generated files").unwrap();
    resolve.expect("Type yes").unwrap();
    resolve.send_line("yes").unwrap();
    resolve.expect("AMK updated").unwrap();
    resolve.expect(Eof).unwrap();
    let compact = m.call(
        "devops_diagnose",
        json!({"github":args["github"],"jira_draft":target,"history":false,"include_logs":false}),
    );
    let draft = &compact["jira_draft"];
    assert_eq!(draft["preview"]["labels"].as_array().unwrap().len(), 1);
    assert!(!draft.to_string().contains("Rebuild generated files"));
    approve(draft, "no", "cancelled", || {});
    let mapped=m.call("devops_diagnose",json!({"project":"demo","include_logs":false,"history":false,"jira_draft":{"issue_type":"Bug","fields":{"customfield_123":{"id":"22"}}}}));
    assert_eq!(mapped["jira_draft"]["preview"]["project"]["key"], "ABC");
    approve(&mapped["jira_draft"], "no", "cancelled", || {});
    let mut preview = || m.call("devops_diagnose", args.clone())["jira_draft"].clone();
    let d = preview();
    let fields = &d["preview"];
    assert_eq!(fields["project"]["key"], "ABC");
    assert_eq!(fields["issuetype"]["name"], "Bug");
    assert_eq!(fields["customfield_123"]["id"], "22");
    assert_eq!(fields["labels"].as_array().unwrap().len(), 4);
    let text = fields["description"].as_str().unwrap();
    for word in [
        "compile",
        "Apariciones en AMK",
        "Rebuild generated files",
        "new_coverage",
        &"a".repeat(40),
    ] {
        assert!(text.contains(word));
    }
    for secret in ["private-message", "hidden", "fixture-"] {
        assert!(!text.contains(secret));
    }
    approve(&d, "no", "cancelled", || {});
    approve(&d, "", "draft missing or consumed", || {});
    let blocked = preview();
    let set = |mode: &str| {
        assert!(
            Command::new(BIN)
                .args(["policy", "set", mode, "jira"])
                .output()
                .unwrap()
                .status
                .success()
        )
    };
    approve(&blocked, "CREATE ABC", "read-only profile policy", || {
        set("read-only")
    });
    set("approval");
    let stale = preview();
    approve(&stale, "CREATE ABC", "Jira create metadata changed", || {
        state.lock().unwrap().changed_choices = true
    });
    state.lock().unwrap().changed_choices = false;
    let race = preview();
    approve(&race, "CREATE ABC", "duplicate Jira issue found", || {
        state.lock().unwrap().incident_conflict = true;
    });
    let duplicate = preview();
    assert_eq!(duplicate, json!({"duplicates":["ABC-2"]}));
    state.lock().unwrap().incident_conflict = false;
    assert_eq!(state.lock().unwrap().create_count, 0);
    let first = preview();
    let second = preview();
    approve(&first, "CREATE ABC", "Jira issue verified ABC-2", || {});
    approve(&second, "", "duplicate Jira issue found", || {});
    assert_eq!(preview(), duplicate);
    let s = state.lock().unwrap();
    assert_eq!(s.create_count, 1);
    assert_eq!(s.incident.as_ref().unwrap(), &first["preview"]);
}

fn project_diagnosis(m: &mut Mcp) {
    let out = Command::new(BIN)
        .args([
            "project",
            "set",
            "demo",
            "--jenkins",
            "team/demo",
            "--github",
            "org/demo",
            "--branch",
            "release/v1",
            "--jira",
            "ABC",
            "--confluence",
            "DOC",
            "--sonar",
            "test",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let cfg = m.call("devops_project", json!({"project":"demo"}));
    assert_eq!(cfg["jira"], "ABC");
    assert_eq!(cfg["branch"], "release/v1");
    assert_eq!(
        m.call("devops_project", json!({"project":"demo","view":"issues"}))["issues"][0]["key"],
        "ABC-1"
    );
    assert_eq!(
        m.call("devops_project", json!({"project":"demo","view":"pages"}))["results"][0]["id"],
        "7"
    );
    let report = m.call("devops_diagnose", json!({"project":"demo"}));
    assert_eq!(report["evidence"]["jenkins"]["build"], 4);
    assert_eq!(report["evidence"]["github"]["run"], 9);
    assert_eq!(report["evidence"]["sonar"]["status"], "ERROR");
    assert_eq!(report["revision"]["sha"], "match");
    let pinned = m.call(
        "devops_diagnose",
        json!({"project":"demo","build":3,"run":10,"lookup_jira":true}),
    );
    assert_eq!(pinned["unavailable"], json!(["github"]));
    assert_eq!(pinned["evidence"]["jenkins"]["build"], 3);
    assert!(
        Command::new(BIN)
            .args([
                "project",
                "set",
                "partial",
                "--jenkins",
                "team/demo",
                "--github",
                "org/forbidden"
            ])
            .status()
            .unwrap()
            .success()
    );
    let partial = m.call(
        "devops_diagnose",
        json!({"project":"partial","history":false,"include_logs":false}),
    );
    assert_eq!(partial["unavailable"], json!(["github"]));
    assert_eq!(partial["evidence"]["jenkins"]["build"], 4);
    assert!(
        Command::new(BIN)
            .args(["project", "remove", "partial"])
            .status()
            .unwrap()
            .success()
    );
    for args in [
        json!({"project":"demo","jira":"XYZ-1"}),
        json!({"project":"demo","jira_draft":{"project":"XYZ","issue_type":"Bug"}}),
        json!({"project":"demo","build":0}),
        json!({"run":9}),
        json!({"project":"demo","jenkins":{"job":"other","build":4}}),
        json!({"project":"missing"}),
    ] {
        assert_eq!(
            m.send(
                "tools/call",
                json!({"name":"devops_diagnose","arguments":args})
            )["isError"],
            true
        );
    }
}

use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tiny_http::{Header, Request, Response};

pub struct State {
    pub renewed: bool,
    pub denied: bool,
    pub ticket: Value,
    pub pages: Value,
    pub writes: Vec<Value>,
    pub attachments: Vec<String>,
}
pub type Shared = Arc<Mutex<State>>;
pub fn new() -> Shared {
    Arc::new(Mutex::new(State {
        renewed: false,
        denied: false,
        writes: vec![],
        attachments: vec![],
        ticket: json!({"key":"ABC-1","id":"100","fields":{"updated":"first","summary":"sample","description":null,"status":{"name":"Open","id":"1"}}}),
        pages: json!({"7":{"id":"7","type":"page","title":"Guide","version":{"number":8},"space":{"key":"DOC","name":"Engineering"},"ancestors":[{"id":"1","title":"Platform"}],"body":{"view":{"value":"<h2>Start</h2><p>Hola 🦀</p><h2>End</h2>private-tail"},"storage":{"value":"<p>Existing</p>"}}}}),
    }))
}

pub fn handle(mut r: Request, state: &Shared) {
    let mut s = state.lock().unwrap();
    let url = r.url().to_string();
    let path = url.split('?').next().unwrap();
    let service = path.split('/').nth(1).unwrap();
    let auth = match service {
        "jenkins" => "Basic YWxpY2U6Zml4dHVyZS1qZW5raW5z".into(),
        "jira" if s.renewed => "Bearer fixture-renewed".into(),
        _ => format!("Bearer fixture-{service}"),
    };
    if (service == "sonar" && s.denied)
        || !r
            .headers()
            .iter()
            .any(|h| h.field.equiv("Authorization") && h.value.as_str() == auth)
    {
        return r.respond(Response::empty(401)).unwrap();
    }
    let method = r.method().to_string();
    let mut raw = Vec::new();
    r.as_reader().read_to_end(&mut raw).unwrap();
    let body = || serde_json::from_slice::<Value>(&raw).unwrap();
    let mut status = 200;
    let v = match (method.as_str(), path) {
        ("GET", "/jenkins/whoAmI/api/json") => json!({"authenticated":true,"name":"alice"}),
        ("GET", "/jira/rest/api/2/myself") => json!({"name":"alice"}),
        ("GET", "/github/user") => json!({"login":"alice"}),
        ("GET", "/confluence/rest/api/user/current") => json!({"username":"alice","type":"known"}),
        ("GET", "/sonar/api/authentication/validate") => json!({"valid":true}),
        ("GET", "/sonar/api/qualitygates/project_status") => {
            json!({"projectStatus":{"status":"OK"}})
        }
        ("GET", "/github/repos/org/demo/actions/runs/9") => json!({"status":"completed"}),
        ("GET", "/jenkins/job/team/job/demo/3/api/json") => {
            json!({"number":3,"building":false,"result":"SUCCESS","duration":123})
        }
        ("GET", "/jenkins/job/team/job/demo/3/logText/progressiveText") => {
            let first = url.ends_with("?start=0");
            assert!(first || url.ends_with("?start=41000"));
            let text = if first {
                "ok\n".repeat(10000)
                    + "password=hidden\nERROR compile\nfixture-jenkins\nERROR compile\n"
            } else {
                "warning: retry\n".into()
            };
            let mut response = Response::from_string(text).with_header(
                Header::from_bytes("X-Text-Size", if first { "41000" } else { "41020" }).unwrap(),
            );
            if first {
                response.add_header(Header::from_bytes("X-More-Data", "true").unwrap())
            }
            return r.respond(response).unwrap();
        }
        ("GET", "/jira/rest/api/2/search") => json!({"issues":[s.ticket],"total":2}),
        ("GET", "/jira/rest/api/2/issue/ABC-1") => s.ticket.clone(),
        ("GET", "/jira/rest/api/2/issue/ABC-1/transitions") => {
            json!({"transitions":[{"id":"31","name":"Close","to":{"id":"6","name":"Done"}}]})
        }
        ("POST", "/jira/rest/api/2/issue/ABC-1/comment") => {
            s.writes.push(body());
            status = 201;
            json!({"id":"99","body":body()["body"]})
        }
        ("PUT", "/jira/rest/api/2/issue/ABC-1")
        | ("POST", "/jira/rest/api/2/issue/ABC-1/transitions") => {
            s.writes.push(body());
            if method == "PUT" {
                for (k, v) in body()["fields"].as_object().unwrap() {
                    s.ticket["fields"][k] = v.clone()
                }
            } else {
                assert_eq!(body()["transition"]["id"], "31");
                s.ticket["fields"]["status"] = json!({"id":"6","name":"Done"});
            }
            return r.respond(Response::empty(204)).unwrap();
        }
        ("GET", "/confluence/rest/api/content/search") => {
            assert!(url.contains("limit=1") && url.contains("space%3D%22DOC%22"));
            json!({"results":[s.pages["7"]],"_links":{"next":"https://invalid.example/"}})
        }
        ("GET", "/confluence/rest/api/content/7") => s.pages["7"].clone(),
        ("GET", "/confluence/rest/api/content/8") => s.pages["8"].clone(),
        ("POST", "/confluence/rest/api/content") => {
            let mut data = body();
            assert_eq!(data["ancestors"], json!([{"id":"7"}]));
            data["id"] = json!("8");
            data["version"] = json!({"number":1});
            data["space"] = s.pages["7"]["space"].clone();
            data["ancestors"] = json!([{"id":"1","title":"Platform"},{"id":"7","title":"Guide"}]);
            s.pages["8"] = data.clone();
            data
        }
        ("POST", "/confluence/rest/api/content/8/child/attachment") => {
            assert!(
                r.headers()
                    .iter()
                    .any(|h| h.field.equiv("X-Atlassian-Token") && h.value.as_str() == "nocheck")
            );
            assert!(raw.windows(8).any(|w| w == b"\x89PNG\r\n\x1a\n"));
            let mime = String::from_utf8_lossy(&raw);
            assert!(mime.contains("image/png"));
            let filename = mime
                .split("filename=\"")
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap();
            s.attachments.push(filename.into());
            json!({"results":[{"title":filename}]})
        }
        ("PUT", "/confluence/rest/api/content/7" | "/confluence/rest/api/content/8") => {
            let id = path.rsplit('/').next().unwrap();
            let old = &mut s.pages[id];
            assert_eq!(
                body()["version"]["number"],
                old["version"]["number"].as_u64().unwrap() + 1
            );
            old["version"] = body()["version"].clone();
            old["body"] = body()["body"].clone();
            old.clone()
        }
        _ => panic!("unexpected request {method} {url}"),
    };
    r.respond(Response::from_string(v.to_string()).with_status_code(status))
        .unwrap()
}

use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tiny_http::{Header, Request, Response};

pub struct State {
    pub malformed_jira: bool,
    pub fail_space_page: bool,
    pub renewed: bool,
    pub sample: String,
    pub downloads: usize,
    pub rotated: bool,
    pub live: bool,
    pub refuse_log: bool,
    pub jira_reads: usize,
    pub incident: Option<Value>,
    pub create_count: usize,
    pub incident_conflict: bool,
    pub changed_choices: bool,
    pub page_bodies: usize,
    pub page_checks: usize,
    pub page_denied: bool,
    pub denied: bool,
    pub ticket: Value,
    pub pages: Value,
    pub writes: Vec<Value>,
    pub attachments: Vec<String>,
}
pub type Shared = Arc<Mutex<State>>;
pub fn new() -> Shared {
    Arc::new(Mutex::new(State {
        malformed_jira: false,
        fail_space_page: false,
        renewed: false,
        sample: String::new(),
        downloads: 0,
        rotated: false,
        live: false,
        refuse_log: false,
        jira_reads: 0,
        incident: None,
        create_count: 0,
        incident_conflict: false,
        changed_choices: false,
        page_bodies: 0,
        page_checks: 0,
        page_denied: false,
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
    if path == "/download" {
        assert_eq!(url, "/download?sig=private-test");
        assert!(!r.headers().iter().any(|h| h.field.equiv("Authorization")
            || h.field.equiv("Cookie")
            || h.field.equiv("Referer")));
        return r.respond(Response::from_string("password=hidden\n2026-01-01T10:00:00.001Z ##[error]compile\nfixture-github\n2026-01-01T10:00:02.201Z ##[error]compile\n")).unwrap();
    }
    let service = path.split('/').nth(1).unwrap();
    let auth = match service {
        "jenkins" => "Basic YWxpY2U6Zml4dHVyZS1qZW5raW5z".into(),
        "github" if s.rotated => "Bearer fixture-rotated".into(),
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
        ("GET", "/jenkins/api/json") if url.contains("jobs") => {
            json!({"jobs":[{"name":"team","jobs":[{"name":"demo","color":"blue"}]}]})
        }
        ("GET", "/github/user/repos") if url.contains("per_page=50") => {
            json!([{"full_name":"org/demo","default_branch":"release/v1"}])
        }
        ("GET", "/sonar/api/components/search") => {
            json!({"components":[{"key":"org:demo","name":"Demo","qualifier":"TRK"}]})
        }
        ("GET", "/confluence/rest/api/space") if url.contains("limit=50") => {
            if url.contains("start=0") {
                json!({"results":[{"key":"OTHER","name":"Other"}],"_links":{"next":"https://invalid.example/"}})
            } else {
                assert!(url.contains("start=1"));
                if s.fail_space_page {
                    return r.respond(Response::empty(429)).unwrap();
                }
                json!({"results":[{"key":"DOC","name":"Demo"}]})
            }
        }
        ("GET", "/jira/rest/api/2/project") if s.malformed_jira => {
            json!([{"name":"Demo","key":null}])
        }
        ("GET", "/jira/rest/api/2/project") => {
            json!([{"id":"100","key":"ABC","name":"Demo","self":"private-host"}])
        }
        ("GET", "/jira/rest/api/2/issue/createmeta/ABC/issuetypes") => {
            if url.contains("startAt=0") {
                json!({"startAt":0,"total":2,"values":[{"id":"1","name":"Task"}]})
            } else {
                assert!(url.contains("startAt=1"));
                json!({"startAt":1,"total":2,"values":[{"id":"2","name":"Bug","subtask":false}]})
            }
        }
        ("GET", "/jira/rest/api/2/issue/createmeta/ABC/issuetypes/2") => {
            let choices:Vec<_>=(1..=22).map(|id|json!({"id":id.to_string(),"value":format!("Region {id}"),"self":"private-host"})).collect();
            json!({"startAt":0,"total":4,"values":[
                {"fieldId":"summary","required":true,"operations":["set"]},
                {"fieldId":"description","required":false},
                {"fieldId":"labels","required":false},
                {"fieldId":"customfield_123","name":"Region","required":true,"schema":{"type":"option"},"allowedValues":if s.changed_choices {vec![json!({"id":"22","value":"Renamed region"})]} else {choices}}
            ]})
        }
        (
            "GET",
            "/jira/rest/api/2/issue/createmeta/OLD/issuetypes"
            | "/jira/rest/api/2/issue/createmeta/OLD/issuetypes/2",
        ) => return r.respond(Response::empty(404)).unwrap(),
        ("GET", "/jira/rest/api/2/issue/createmeta/NO/issuetypes") => {
            return r.respond(Response::empty(403)).unwrap();
        }
        ("GET", "/jira/rest/api/2/issue/createmeta") => {
            assert!(url.contains("projectKeys=OLD"));
            json!({"projects":[{"key":"OLD","issuetypes":[{"id":"2","name":"Bug","fields":{"customfield_42":{"required":true,"name":"Site","schema":{"type":"string"}}}}]}]})
        }
        ("GET", "/github/repos/org/demo/actions/jobs/99/logs") => {
            s.downloads += 1;
            if s.refuse_log {
                return r.respond(Response::empty(403)).unwrap();
            }
            return r.respond(Response::from_string(s.sample.clone())).unwrap();
        }
        ("GET", "/jenkins/job/demo/99/logText/progressiveText") => {
            s.downloads += 1;
            if s.refuse_log {
                return r.respond(Response::empty(403)).unwrap();
            }
            if s.live {
                let size = s.sample.len().to_string();
                if url.ends_with("?start=0") {
                    return r
                        .respond(
                            Response::from_string(s.sample.clone())
                                .with_header(Header::from_bytes("X-Text-Size", size).unwrap())
                                .with_header(Header::from_bytes("X-More-Data", "true").unwrap()),
                        )
                        .unwrap();
                }
                assert!(url.ends_with(&format!("?start={size}")));
                return r
                    .respond(
                        Response::from_string("ERROR new").with_header(
                            Header::from_bytes("X-Text-Size", (s.sample.len() + 9).to_string())
                                .unwrap(),
                        ),
                    )
                    .unwrap();
            }
            return r
                .respond(Response::from_string(s.sample.clone()).with_header(
                    Header::from_bytes("X-Text-Size", s.sample.len().to_string()).unwrap(),
                ))
                .unwrap();
        }
        ("GET", "/jenkins/job/team/job/demo/api/json") => {
            assert!(url.contains("lastBuild"));
            json!({"lastBuild":{"number":4}})
        }
        ("GET", "/jenkins/api/json") if url.ends_with("?tree=mode") => json!({"mode":"NORMAL"}),
        ("GET", "/jira/rest/api/2/mypermissions") => json!({"permissions":{
            "BROWSE_PROJECTS":{"havePermission":true},
            "EDIT_ISSUES":{"havePermission":false},
            "ADD_COMMENTS":{"havePermission":true}
        }}),
        ("GET", "/confluence/rest/api/space") if url.ends_with("?limit=1") => json!({"results":[]}),
        ("GET", "/sonar/api/issues/search") if url.ends_with("?ps=1") => json!({"issues":[]}),
        ("GET", "/github/user/repos") if url.ends_with("?per_page=1") => {
            json!([{"name":"private-repository"}])
        }
        ("GET", "/github/repos/org/demo/actions/runs")
            if url.contains("per_page=1")
                && !url.contains("per_page=10")
                && url.contains("branch=release%2Fv1") =>
        {
            json!({"workflow_runs":[{"id":9,"head_branch":"release/v1"}]})
        }
        ("GET", "/github/repos/org/demo/actions/runs") if url.ends_with("?per_page=1") => {
            json!({"workflow_runs":[]})
        }
        ("GET", "/github/repos/org/forbidden/actions/runs") => {
            return r
                .respond(Response::from_string("private-body").with_status_code(403))
                .unwrap();
        }
        ("GET", "/github/repos/org/demo/actions/runs") => {
            assert!(
                url.contains("branch=release%2Fv1")
                    && url.contains("head_sha=aaaa")
                    && url.contains("page=1")
            );
            json!({"total_count":11,"workflow_runs":[{"id":9,"name":"Build","head_branch":"release/v1","conclusion":"failure"}]})
        }
        ("GET", "/github/repos/org/demo/actions/runs/9/jobs") => json!({"total_count":2,"jobs":[
            {"id":22,"name":"Linux","conclusion":"failure","steps":[{"number":1,"conclusion":"success"},{"number":2,"name":"Compile","conclusion":"failure"}]},
            {"id":23,"name":"Windows","conclusion":"success"}
        ]}),
        ("GET", "/github/repos/org/demo/actions/jobs/22/steps/2/logs") => {
            return r
                .respond(Response::empty(302).with_header(
                    Header::from_bytes("Location", "/download?sig=private-test").unwrap(),
                ))
                .unwrap();
        }
        ("GET", "/github/repos/org/demo/actions/jobs/22/logs") => {
            return r.respond(Response::from_string("warning: test\n")).unwrap();
        }
        ("GET", "/github/repos/org/demo/actions/jobs/24/logs") => {
            return r
                .respond(
                    Response::empty(302).with_header(
                        Header::from_bytes(
                            "Location",
                            "https://untrusted.invalid/?sig=private-test",
                        )
                        .unwrap(),
                    ),
                )
                .unwrap();
        }
        ("GET", "/jenkins/whoAmI/api/json") => json!({"authenticated":true,"name":"alice"}),
        ("GET", "/jira/rest/api/2/myself") => json!({"name":"alice"}),
        ("GET", "/github/user") => json!({"login":"alice"}),
        ("GET", "/confluence/rest/api/user/current") => json!({"username":"alice","type":"known"}),
        ("GET", "/sonar/api/authentication/validate") => json!({"valid":true}),
        ("GET", "/sonar/api/measures/component") => {
            assert!(url.contains("branch=release%2Fv1"));
            if url.contains("component=test%3Asrc%2Flib.rs") {
                assert!(url.contains("new_technical_debt"));
                json!({"component":{"key":"test:src/lib.rs","measures":[
                    {"metric":"new_coverage","period":{"value":"0.0"}},
                    {"metric":"new_technical_debt","period":{"value":"30"}}
                ]}})
            } else {
                assert!(url.contains("component=test") && url.contains("sqale_index"));
                json!({"component":{"key":"test","measures":[
                    {"metric":"coverage","value":"82.5"},{"metric":"sqale_index","value":"120"},
                    {"metric":"duplicated_lines_density","value":"4.2"},{"metric":"vulnerabilities","value":"0"}
                ]}})
            }
        }
        ("GET", "/sonar/api/measures/component_tree") => {
            assert!(
                url.contains("q=lib.rs")
                    && url.contains("strategy=leaves")
                    && url.contains("qualifiers=FIL%2CUTS")
                    && url.contains("branch=release%2Fv1")
            );
            json!({"paging":{"pageIndex":1,"pageSize":10,"total":1},"components":[
                {"key":"test:src/lib.rs","path":"src/lib.rs","measures":[{"metric":"coverage","value":"96.5"}]}
            ]})
        }
        ("GET", "/sonar/api/issues/search") => {
            assert!(url.contains("resolved=false") && url.contains("ps=10"));
            if url.contains("impactSoftwareQualities=MAINTAINABILITY") {
                assert!(
                    url.contains("inNewCodePeriod=true")
                        && url.contains("componentKeys=test%3Asrc%2Flib.rs")
                        && url.contains("rules=rust%3AS100")
                        && url.contains("branch=release%2Fv1")
                );
                json!({"paging":{"pageIndex":1,"pageSize":10,"total":1},"issues":[
                    {"key":"AB","rule":"rust:S100","component":"test:src/lib.rs","line":5,"message":"Naming convention","effort":"5min","impacts":[{"softwareQuality":"MAINTAINABILITY","severity":"LOW"}],"flows":["unneeded-detail"]}
                ]})
            } else {
                assert!(url.contains("types=VULNERABILITY") && url.contains("componentKeys=test"));
                let page = if url.contains("&p=2&") { 2 } else { 1 };
                json!({"paging":{"pageIndex":page,"pageSize":10,"total":11},"issues":[
                    {"type":"VULNERABILITY","severity":"MAJOR","component":"test:src/lib.rs","message":"Review existing report"}
                ]})
            }
        }
        ("GET", "/sonar/api/project_analyses/search") if url.contains("branch=release%2Fv1") => {
            json!({"analyses":[{"key":"build-42","revision":"a".repeat(40)}]})
        }
        ("GET", "/sonar/api/project_analyses/search") => {
            return r.respond(Response::empty(403)).unwrap();
        }
        ("GET", "/sonar/api/qualitygates/project_status") => {
            if url.contains("branch=release%2Fv1") || url.ends_with("?analysisId=build-42") {
                return r.respond(Response::from_string(json!({"projectStatus":{"status":"ERROR","conditions":[{"status":"ERROR","metricKey":"new_coverage"}]}}).to_string())).unwrap();
            }
            json!({"projectStatus":{"status":"OK"}})
        }
        ("GET", "/github/repos/org/demo/actions/runs/9") => {
            json!({"status":"completed","conclusion":"failure","head_sha":"a".repeat(40),"head_branch":"release/v1","head_commit":{"message":"ABC-1 private-message"}})
        }
        ("GET", "/github/repos/org/demo/actions/runs/10") => {
            return r
                .respond(Response::from_string("private-body").with_status_code(403))
                .unwrap();
        }
        ("GET", "/jenkins/job/team/job/demo/5/api/json") => {
            json!({"number":5,"building":false,"result":"FAILURE","duration":231,"actions":[{"lastBuiltRevision":{"SHA1":"c".repeat(40),"branch":[{"name":"origin/release/v1"}]}}]})
        }
        ("GET", "/jenkins/job/team/job/demo/4/api/json") => {
            json!({"number":4,"building":false,"result":"FAILURE","duration":456,"actions":[{"lastBuiltRevision":{"SHA1":"a".repeat(40),"branch":[{"name":"origin/release/v1"}]}}],"previousBuild":{"number":3},"changeSets":[{"items":[{"commitId":"a".repeat(40),"msg":"ABC-1 private-message"}]}]})
        }
        (
            "GET",
            "/jenkins/job/team/job/demo/4/logText/progressiveText"
            | "/jenkins/job/team/job/demo/5/logText/progressiveText",
        ) => {
            let text =
                "password=hidden\nERROR compile ABC-1\nERROR Quality Gate failed\nERROR other\n";
            return r
                .respond(Response::from_string(text).with_header(
                    Header::from_bytes("X-Text-Size", text.len().to_string()).unwrap(),
                ))
                .unwrap();
        }
        ("GET", "/jenkins/job/team/job/demo/3/api/json") => {
            json!({"number":3,"building":false,"result":"SUCCESS","duration":123,"actions":[{"lastBuiltRevision":{"SHA1":"b".repeat(40),"branch":[{"name":"origin/release/v1"}]}}]})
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
        ("GET", "/jira/rest/api/2/search") if url.contains("adk-") => {
            assert!(url.contains("project+%3D+%22ABC%22+AND+resolution+IS+EMPTY+AND+labels+IN"));
            if s.incident.is_some() || s.incident_conflict {
                json!({"total":1,"issues":[{"key":"ABC-2"}]})
            } else {
                json!({"total":0,"issues":[]})
            }
        }
        ("POST", "/jira/rest/api/2/issue") => {
            s.create_count += 1;
            s.incident = Some(body()["fields"].clone());
            status = 201;
            json!({"key":"ABC-2","id":"102"})
        }
        ("GET", "/jira/rest/api/2/issue/ABC-2") => {
            json!({"key":"ABC-2","id":"102","fields":s.incident.as_ref().unwrap()})
        }
        ("GET", "/jira/rest/api/2/search") => json!({"issues":[s.ticket],"total":2}),
        ("GET", "/jira/rest/api/2/issue/ABC-1") => {
            s.jira_reads += 1;
            s.ticket.clone()
        }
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
        ("GET", "/confluence/rest/api/content/search") if url.contains("limit=5") => {
            assert!(url.contains("DOC"));
            json!({"results":[s.pages["7"]]})
        }
        ("GET", "/confluence/rest/api/content/search") => {
            assert!(url.contains("limit=1") && url.contains("space%3D%22DOC%22"));
            json!({"results":[s.pages["7"]],"_links":{"next":"https://invalid.example/"}})
        }
        ("GET", "/confluence/rest/api/content/7") => {
            if s.page_denied {
                return r.respond(Response::empty(403)).unwrap();
            }
            let mut page = s.pages["7"].clone();
            if url.contains("body.view") {
                s.page_bodies += 1;
            } else if !url.contains("body.storage") {
                s.page_checks += 1;
                page.as_object_mut().unwrap().remove("body");
            }
            page
        }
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

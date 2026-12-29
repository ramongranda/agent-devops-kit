"""Run only via desktop.sh, in a disposable desktop session."""
import base64
import json
import os
import ssl
import re
from urllib.parse import parse_qs, urlsplit
import subprocess
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import pexpect

if os.environ.get("ADK_DISPOSABLE") != "1":
    raise SystemExit("Run via bash tests/desktop.sh")
home = Path.home()
binary = "target/debug/agent-devops-kit"
services = ["jenkins", "jira", "confluence", "github", "sonar"]
tokens = {s: "fixture-" + s for s in services}
routes = {
    "whoAmI/api/json": dict(authenticated=True, name="alice"),
    "rest/api/2/myself": dict(name="alice"),
    "rest/api/user/current": dict(type="known", username="alice"),
    "user": dict(login="alice"),
    "api/authentication/validate": dict(valid=True),
    "job/team/job/demo/3/api/json": dict(number=3, building=False, result="SUCCESS", duration=123),
    "rest/api/2/issue/ABC-1": dict(key="ABC-1", fields=dict(summary="sample")),
    "rest/api/content/7": dict(title="Guide", version=dict(number=8)),
    "repos/org/demo/actions/runs/9": dict(status="completed"),
    "api/qualitygates/project_status": dict(projectStatus=dict(status="OK")),
}


ticket = routes["rest/api/2/issue/ABC-1"]
ticket["id"] = "100"
ticket["fields"].update(updated="first", description=None, status=dict(name="Open", id="1"))
routes["rest/api/2/issue/ABC-1/transitions"] = dict(transitions=[
    dict(id="31", name="Close", to=dict(id="6", name="Done"))])
routes["rest/api/2/search"] = dict(issues=[ticket], total=2)
writes = []
wiki = routes["rest/api/content/7"]
wiki.update(id="7", type="page", space={"key": "DOC", "name":"Engineering"}, ancestors=[dict(id="1", title="Platform")], body={
    "view": {"value": "<h2>Start</h2><p>Hola 🦀</p><h2>End</h2>private-tail"},
    "storage": {"value": "<p>Existing</p>"}})
attachments = []
wiki_writes = []


class Handler(BaseHTTPRequestHandler):
    def respond(self, obj):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(json.dumps(obj).encode())

    def confluence_write(self):
        assert self.headers["Authorization"] == "Bearer " + tokens["confluence"]
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        wiki_writes.append(self.path)
        root = "/confluence/rest/api/content"
        if self.path == root + "/8/child/attachment":
            assert self.headers["X-Atlassian-Token"] == "nocheck"
            assert b"image/png" in raw and bytes.fromhex("89504e470d0a1a0a") in raw
            name = re.search(rb'filename="([^"]+)"', raw)[1].decode()
            attachments.append(name)
            return self.respond(dict(results=[dict(title=name)]))
        data = json.loads(raw)
        if self.path == root:
            assert self.command == "POST" and data["ancestors"] == [{"id": "7"}]
            data.update(id="8", version={"number": 1}, space=wiki["space"],
                        ancestors=wiki["ancestors"] + [dict(id="7", title="Guide")])
        else:
            assert self.command == "PUT" and self.path == root + "/" + data["id"]
            old = routes["rest/api/content/" + data["id"]]
            assert data["version"]["number"] == old["version"]["number"] + 1
            data["space"] = old["space"]
            data["ancestors"] = old["ancestors"]
        routes["rest/api/content/" + data["id"]] = data
        self.respond(data)

    def do_POST(self):
        if self.path.startswith("/confluence/"):
            return self.confluence_write()
        assert self.headers["Authorization"] == "Bearer " + tokens["jira"]
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        writes.append((self.command, self.path, data))
        ticket["fields"]["updated"] = str(len(writes))
        root = "/jira/rest/api/2/issue/ABC-1"
        if self.path == root + "/comment":
            self.send_response(201)
            self.end_headers()
            self.wfile.write(json.dumps(dict(id="99", body=data["body"])).encode())
            return
        if self.path == root + "/transitions":
            assert data == {"transition": {"id": "31"}}
            ticket["fields"]["status"] = dict(id="6", name="Done")
        else:
            assert self.path == root and self.command == "PUT"
            ticket["fields"].update(data["fields"])
        self.send_response(204)
        self.end_headers()

    do_PUT = do_POST

    def do_GET(self):
        _, service, route = self.path.split("?", 1)[0].split("/", 2)
        token = tokens[service]
        auth = "Bearer " + token
        if service == "jenkins":
            auth = "Basic " + base64.b64encode(("alice:" + token).encode()).decode()
        if self.headers.get("Authorization") != auth:
            self.send_error(401)
            return
        if route == "job/team/job/demo/3/logText/progressiveText":
            self.send_response(200)
            self.send_header("Content-Type", "text/plain;charset=UTF-8")
            if self.path.endswith("?start=0"):
                body = b"ok\n" * 10000 + b"password=hidden\nERROR compile\nfixture-jenkins\nERROR compile\n"
                self.send_header("X-Text-Size", "41000")
                self.send_header("X-More-Data", "true")
            else:
                assert self.path.endswith("?start=41000")
                body = b"warning: retry\n"
                self.send_header("X-Text-Size", "41020")
            self.end_headers()
            self.wfile.write(body)
            return
        if route == "rest/api/content/search":
            q = parse_qs(urlsplit(self.path).query)
            assert q["cql"] == ['type=page AND space="DOC"'] and q["limit"] == ["1"]
            return self.respond({"results": [wiki], "_links": {"next": "https://invalid.example/"}})
        body = json.dumps(routes[route]).encode()
        self.send_response(200)
        self.end_headers()
        self.wfile.write(body)


http = HTTPServer(("127.0.0.1", 0), Handler)
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(home / "cert", home / "key")
http.socket = ctx.wrap_socket(http.socket, server_side=True)
threading.Thread(target=http.serve_forever, daemon=True).start()


def setup(mode):
    p = pexpect.spawn(binary, ["setup"] if mode != "renew" else ["renew", "jira"],
                      encoding="utf8", timeout=10)
    for service in (["jira"] if mode == "renew" else services):
        if mode == "first":
            p.expect_exact("Configure " + service)
            p.sendline("y")
            p.expect_exact("HTTPS")
            p.sendline(f"https://127.0.0.1:{http.server_port}/{service}")
            if service == "jenkins":
                p.expect_exact("user ID:")
                p.sendline("alice")
        if mode == "reuse":
            p.expect_exact("Enter=reuse")
            p.sendline("")
        else:
            p.expect_exact("API token (hidden):")
            assert p.waitnoecho()
            p.sendline(tokens[service])
        p.expect_exact(service + ": verified")
        assert tokens[service] not in p.before
    p.expect(pexpect.EOF)
    p.close()
    assert p.exitstatus == 0


setup("first")
bad = pexpect.spawn(binary, ["renew", "jira"], encoding="utf8", timeout=10)
bad.expect_exact("API token (hidden):")
assert bad.waitnoecho()
bad.sendline("rejected")
bad.expect_exact("access denied")
bad.expect(pexpect.EOF)
bad.close()
assert bad.exitstatus != 0
setup("reuse")
tokens["sonar"] = "denied"
denied = pexpect.spawn(binary, ["setup"], encoding="utf8", timeout=10)
for service in services:
    denied.expect_exact("Enter=reuse")
    denied.sendline("" if service == "sonar" else "skip")
denied.expect_exact("access denied")
assert "API token" not in denied.before
denied.expect(pexpect.EOF)
denied.close()
assert denied.exitstatus != 0
tokens["sonar"] = "fixture-sonar"
tokens["jira"] = "fixture-renewed"
setup("renew")
setup("reuse")
for path in (home / ".config/agent-devops-kit").glob("*.json"):
    assert "fixture-" not in path.read_text()

cases = [
    (dict(job="team/demo", build=3), "SUCCESS"),
    (dict(issue="ABC-1"), "sample"),
    (dict(page=7), "Guide"),
    (dict(owner="org", repo="demo", run=9), "completed"),
    (dict(project="test"), "OK"),
]
with subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
    def call(method, params, i=None):
        msg = dict(jsonrpc="2.0", method=method, params=params)
        if i:
            msg["id"] = i
        print(json.dumps(msg), file=proc.stdin, flush=True)
        if i:
            return proc.stdout.readline()

    call("initialize", dict(protocolVersion="2025-03-26", capabilities={},
                            clientInfo=dict(name="test", version="1")), 1)
    call("notifications/initialized", {})
    for i, (service, (params, expected)) in enumerate(zip(services, cases), 2):
        result = call("tools/call", dict(name="devops_read", arguments=dict(request=dict(service=service, **params))), i)
        assert expected in result and "fixture-" not in result, result
    args = dict(job="team/demo", build=3, context=True)
    raw = call("tools/call", dict(name="jenkins_log", arguments=args), 10)
    assert "hidden" not in raw and "fixture-" not in raw and len(raw) < 600
    chunk = json.loads(json.loads(raw)["result"]["content"][0]["text"])
    assert chunk["groups"] == [dict(line=10002, text="ERROR compile", count=2,
                                   before="[redacted]", after="[redacted]")]
    assert chunk["more_data"] and chunk["next_start"] == 41000
    rejected = call("tools/call", dict(name="jenkins_log", arguments=dict(args, start=5)), 12)
    assert "unknown log offset" in rejected
    args.update(start=chunk["next_start"], contains="WARNING")
    raw = call("tools/call", dict(name="jenkins_log", arguments=args), 11)
    chunk = json.loads(json.loads(raw)["result"]["content"][0]["text"])
    assert not chunk["more_data"] and chunk["groups"][0]["text"] == "warning: retry"
    def wiki_call(name, **args):
        reply = json.loads(call("tools/call", dict(name="confluence_" + name, arguments=args), 18))
        assert not reply["result"].get("isError"), reply
        return json.loads(reply["result"]["content"][0]["text"])

    results = wiki_call("search", cql='type=page AND space="DOC"', limit=1)
    assert results["next_start"] == 1 and "body" not in results["results"][0]
    outline = wiki_call("page", page=7)
    assert outline["outline"][1]["heading"] == "Start" and "private-tail" not in str(outline)
    part = wiki_call("page", page=7, version=8, section=1, chars=4)
    assert part["text"] == "Hola" and part["next_start"] == 4

    def publish(draft, answer="PUBLISH", expected="Published page"):
        child = pexpect.spawn(binary, ["approve", draft["approval_id"]], encoding="utf8", timeout=120)
        child.expect_exact("Type PUBLISH to approve:")
        child.sendline(answer)
        child.expect_exact(expected)
        child.expect(pexpect.EOF)
        child.close()
        assert (child.exitstatus == 0) == (expected == "Published page")

    target = dict(action="append", page=7, version=8)
    publish(wiki_call("preview", target=target, markdown="cancel"), "no", "cancelled")
    conflict = wiki_call("preview", target=target, markdown="outdated")
    wiki["version"]["number"] = 9
    publish(conflict, expected="page changed")
    assert not wiki_writes
    target["version"] = 9
    local = home / "example.md"
    local.write_text("**Additional**", encoding="utf-8")
    prepared = subprocess.check_output([binary, "confluence-draft", local, "append", "7", "9"])
    local.write_text("changed after preview", encoding="utf-8")
    publish(json.loads(prepared))
    assert routes["rest/api/content/7"]["body"]["storage"]["value"].startswith("<p>Existing</p><p><strong>")
    target = dict(action="create", space="DOC", title="Architecture", parent=7)
    draft = wiki_call("preview", target=target, markdown="# Flow\n\n```mermaid\nflowchart LR\n A --> B\n```")
    assert draft["png_count"] == 1
    publish(draft)
    storage = routes["rest/api/content/8"]["body"]["storage"]["value"]
    assert attachments[0] in storage and "<ac:image>" in storage and "flowchart" not in storage
    publish(wiki_call("preview", target=dict(action="replace", page=8, version=2), markdown="New"))
    assert routes["rest/api/content/8"]["body"]["storage"]["value"].strip() == "<p>New</p>"

    vault = home / "Obsidian/SharedAgentMemory/Projects/Confluence"
    def archived(page, version):
        snapshots = list((vault.parent / "Confluence History").glob(f"*/{page}/v{version}.md"))
        if not snapshots:
            leaf = "Guide.md" if page == 7 else "Guide/Architecture.md"
            snapshots = list(vault.glob("*/Engineering/Platform/" + leaf))
        assert len(snapshots) == 1
        return snapshots[0].read_text()
    assert not list(vault.glob("*/Engineering/Platform.md"))
    assert "private-tail" in archived(7, 8)
    assert "**Additional**" in archived(7, 10) and "Hola" in archived(7, 10)
    assert "```mermaid" in archived(8, 2) and "A --> B" in archived(8, 2)
    assert "New" in archived(8, 3) and "mermaid" not in archived(8, 3)
    assert not any("fixture-" in f.read_text() for f in vault.rglob("*.md"))

    def jira(name, **args):
        reply = json.loads(call("tools/call", dict(name="jira_" + name, arguments=args), 20))
        assert not reply["result"].get("isError"), reply
        return json.loads(reply["result"]["content"][0]["text"])

    assert jira("search", jql="project = ABC", limit=1)["next_start"] == 1
    assert jira("transitions", issue="ABC-1")[0]["id"] == "31"

    def propose(**change):
        return jira("preview", issue="ABC-1", change=change)["approval_id"]

    def review(draft, answer="ABC-1", expected="Jira change verified", conflict=False):
        child = pexpect.spawn(binary, ["approve", draft], encoding="utf8", timeout=10)
        if answer:
            child.expect_exact("Type ABC-1 to approve:")
            if conflict:
                ticket["fields"]["updated"] = "concurrent"
            child.sendline(answer)
        child.expect_exact(expected)
        child.expect(pexpect.EOF)
        child.close()
        assert (child.exitstatus == 0) == (expected == "Jira change verified")

    draft = propose(action="comment", body="cancel me")
    review(draft, "no", "cancelled")
    review(draft, None, "draft missing or consumed")
    review(propose(action="edit", summary="old"), expected="issue or account changed", conflict=True)
    assert not writes
    review(propose(action="edit", summary="updated", description="new description"))
    assert ticket["fields"]["summary"] == "updated"
    draft = propose(action="comment", body="sample comment")
    review(draft)
    review(draft, None, "draft missing or consumed")
    review(propose(action="transition", id="31"))
    assert len(writes) == 3 and writes[1][2]["body"] == "sample comment"
    proc.stdin.close()
    assert proc.wait(timeout=5) == 0
print("PASS: five enrollments, reuse, single rotation and five MCP reads and progressive Jenkins logs, Jira approvals, CQL, sections, Markdown and PNG publishing")

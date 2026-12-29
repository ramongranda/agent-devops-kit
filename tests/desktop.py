"""Run only via desktop.sh, in a disposable desktop session."""
import base64
import json
import os
import ssl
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
    "rest/api/user/current": dict(type="known"),
    "user": dict(login="alice"),
    "api/authentication/validate": dict(valid=True),
    "job/team/job/demo/3/api/json": dict(number=3, building=False, result="SUCCESS", duration=123),
    "rest/api/2/issue/ABC-1": dict(key="ABC-1", fields=dict(summary="sample")),
    "rest/api/content/7": dict(title="Guide", version=dict(number=8)),
    "repos/org/demo/actions/runs/9": dict(status="completed"),
    "api/qualitygates/project_status": dict(projectStatus=dict(status="OK")),
}


class Handler(BaseHTTPRequestHandler):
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
    proc.stdin.close()
    assert proc.wait(timeout=5) == 0
print("PASS: five enrollments, reuse, single rotation and five MCP reads and progressive Jenkins logs")

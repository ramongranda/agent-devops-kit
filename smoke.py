"""Run after cargo build."""
import json
import subprocess
from pathlib import Path
import os

binary = "agent-devops-kit" + (".exe" if os.name == "nt" else "")
with subprocess.Popen([Path("target/debug") / binary], stdin=subprocess.PIPE,
                      stdout=subprocess.PIPE, text=True) as server:
    def send(method, params, number=None):
        msg = dict(jsonrpc="2.0", method=method, params=params)
        if number:
            msg["id"] = number
        print(json.dumps(msg), file=server.stdin, flush=True)
        if number:
            return json.loads(server.stdout.readline())["result"]

    send("initialize", dict(protocolVersion="2025-03-26", capabilities={},
                            clientInfo=dict(name="smoke", version="1")), 1)
    send("notifications/initialized", {})
    assert {t["name"] for t in send("tools/list", {}, 2)["tools"]} == {"preview_log", "devops_read", "jenkins_log", "jira_search", "jira_transitions", "jira_preview", "confluence_search", "confluence_page", "confluence_preview"}
    result = send("tools/call", dict(name="preview_log", arguments={
        "sample": "ok\nERROR x\nERROR x"}), 3)
    print(result)
    assert json.loads(result["content"][0]["text"])["first_line_count_text"] == [[2, 2, "ERROR x"]]
    server.stdin.close()
    assert server.wait(timeout=5) == 0

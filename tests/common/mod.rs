use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdout, Command, Stdio},
};
pub const BIN: &str = env!("CARGO_BIN_EXE_agent-devops-kit");

pub struct Mcp {
    child: Child,
    _config: Option<tempfile::TempDir>,
    stdout: BufReader<ChildStdout>,
    id: u32,
}
impl Mcp {
    pub fn start() -> Self {
        Self::start_as("smoke")
    }
    pub fn start_as(name: &str) -> Self {
        let mut cmd = Command::new(BIN);
        let config = std::env::var_os("ADK_TEST_CHILD")
            .is_none()
            .then(|| tempfile::tempdir().unwrap());
        if let Some(dir) = &config {
            cmd.env("XDG_CONFIG_HOME", dir.path());
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut s = Self {
            _config: config,
            child,
            stdout,
            id: 0,
        };
        s.send("initialize",json!({"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":name,"version":"1"}}));
        writeln!(
            s.child.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .unwrap();
        s
    }
    pub fn send(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        writeln!(
            self.child.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","method":method,"params":params,"id":self.id})
        )
        .unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["id"], self.id);
        assert!(v["error"].is_null(), "{v}");
        v["result"].clone()
    }
    pub fn call(&mut self, name: &str, args: Value) -> Value {
        let v = self.send("tools/call", json!({"name":name,"arguments":args}));
        assert_ne!(v["isError"], true, "{v}");
        let text = v["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains("fixture-"));
        serde_json::from_str(text).unwrap()
    }
    pub fn close(mut self) {
        drop(self.child.stdin.take());
        assert!(self.child.wait().unwrap().success());
    }
}

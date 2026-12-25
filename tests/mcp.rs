//! Phase 4: `kernel mcp` over stdio, as an agent would use it.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    _index: tempfile::TempDir,
    next_id: u64,
}

impl Session {
    fn start(root: &Path) -> Self {
        let index = tempfile::tempdir().unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_kernel"))
            .arg("mcp")
            .arg("--root")
            .arg(root)
            .arg("--index")
            .arg(index.path().join("index.db"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut s = Session {
            child,
            stdin,
            stdout,
            _index: index,
            next_id: 0,
        };
        let init = s.request(
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }),
        );
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        s.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        s
    }

    fn send(&mut self, msg: Value) {
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], id, "replies come back in order");
        reply
    }

    /// Call a tool; returns (parsed JSON answer or error text, is_error).
    fn call(&mut self, tool: &str, args: Value) -> (Value, bool) {
        let r = self.request("tools/call", json!({ "name": tool, "arguments": args }));
        let result = &r["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        let is_error = result["isError"].as_bool().unwrap_or(false);
        let value = if is_error {
            Value::String(text.into())
        } else {
            serde_json::from_str(text).unwrap()
        };
        (value, is_error)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn paths(v: &Value) -> Vec<&str> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|h| h["path"].as_str().unwrap())
        .collect()
}

#[test]
fn lists_read_only_tools_with_schemas() {
    let mut s = Session::start(Path::new("tests/fixtures/barrel"));
    let r = s.request("tools/list", json!({}));
    let tools = r["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "kernel_impact",
            "kernel_find",
            "kernel_tests",
            "kernel_co_changes",
            "kernel_info",
            "kernel_scan"
        ]
    );
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object", "{t}");
        if t["name"] != "kernel_scan" {
            assert_eq!(t["annotations"]["readOnlyHint"], true, "{t}");
        }
    }
}

#[test]
fn answers_match_the_cli() {
    let mut s = Session::start(Path::new("tests/fixtures/barrel"));
    let (r, _) = s.call(
        "kernel_impact",
        json!({ "targets": ["src/auth/login.ts#login"] }),
    );
    assert_eq!(
        paths(&r["affected"]),
        [
            "src/auth/index.ts",
            "tests/login.test.ts",
            "src/api/routes.ts"
        ]
    );
    assert_eq!(r["tests"], json!(["tests/login.test.ts"]));

    let (r, _) = s.call(
        "kernel_impact",
        json!({ "targets": "src/auth/login.ts", "limit": 1 }),
    );
    assert_eq!(
        (r["total"].as_u64(), r["shown"].as_u64()),
        (Some(4), Some(1))
    );

    let (r, _) = s.call("kernel_find", json!({ "name": "logout" }));
    assert_eq!(r["results"][0]["uses"][0]["file"], "src/api/logout.ts");

    let (r, _) = s.call("kernel_tests", json!({ "targets": ["src/auth/login.ts"] }));
    assert_eq!(r["tests"], json!(["tests/login.test.ts"]));

    let (r, _) = s.call("kernel_info", json!({}));
    assert_eq!(r["source_files"], 6);
}

#[test]
fn mistakes_come_back_as_tool_errors_the_agent_can_read() {
    let mut s = Session::start(Path::new("tests/fixtures/barrel"));
    let (msg, err) = s.call("kernel_impact", json!({ "targets": ["nope.ts"] }));
    assert!(
        err && msg.as_str().unwrap().contains("no such file"),
        "{msg}"
    );
    let (msg, err) = s.call("kernel_find", json!({}));
    assert!(
        err && msg.as_str().unwrap().contains("`name` is required"),
        "{msg}"
    );
    let (msg, err) = s.call("kernel_impact", json!({ "limit": "ten" }));
    assert!(
        err && msg.as_str().unwrap().contains("whole number"),
        "{msg}"
    );
    let (msg, err) = s.call("kernel_nope", json!({}));
    assert!(
        err && msg.as_str().unwrap().contains("unknown tool"),
        "{msg}"
    );

    let r = s.request("bogus/method", json!({}));
    assert_eq!(r["error"]["code"], -32601);
    // Still alive after all that.
    assert!(s.request("ping", json!({}))["result"].is_object());
}

#[test]
fn edits_between_calls_are_picked_up() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("a.ts"), "export const a = 1;\n").unwrap();
    fs::write(d.join("b.ts"), "export const b = 2;\n").unwrap();
    let mut s = Session::start(d);
    let (r, _) = s.call("kernel_impact", json!({ "targets": ["a.ts"] }));
    assert_eq!(r["total"], 0);

    fs::write(
        d.join("b.ts"),
        "import { a } from './a';\nexport const b = a;\n",
    )
    .unwrap();
    let (r, _) = s.call("kernel_impact", json!({ "targets": ["a.ts"] }));
    assert_eq!(paths(&r["affected"]), ["b.ts"]);
    assert!(r["index_refreshed"].is_string());
}

#[test]
fn unknown_protocol_versions_get_the_newest() {
    let out = Command::new(env!("CARGO_BIN_EXE_kernel"))
        .args(["mcp", "--root", "tests/fixtures/barrel"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            let mut stdin = c.stdin.take().unwrap();
            writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"1999-01-01"}}}}"#)?;
            drop(stdin);
            c.wait_with_output()
        })
        .unwrap();
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(reply["result"]["serverInfo"]["name"], "kernel");
}

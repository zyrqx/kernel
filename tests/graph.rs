use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, ChildStdout, Command, Output, Stdio};

use serde_json::Value;

fn kernel(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kernel"))
        .args(args)
        .output()
        .expect("failed to run kernel")
}

fn graph(fixture: &str, extra: &[&str]) -> (tempfile::TempDir, Output) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("index.db");
    let root = format!("tests/fixtures/{fixture}");
    let mut args = vec!["--root", &root, "--index", db.to_str().unwrap(), "graph"];
    args.extend_from_slice(extra);
    let out = kernel(&args);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (dir, out)
}

#[test]
fn mermaid_draws_the_whole_small_project() {
    let (_dir, out) = graph("barrel", &["--mermaid"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("graph LR\n"), "{text}");
    assert!(text.contains("n2[\"src/auth/index.ts\"]"), "{text}");
    assert!(text.contains("n2 --> n3"), "{text}");
    assert!(text.contains("class n5 test"), "{text}");
    assert_eq!(text.matches("-->").count(), 4, "{text}");
}

#[test]
fn mermaid_with_a_target_keeps_only_what_it_reaches() {
    let (_dir, out) = graph("barrel", &["--mermaid", "src/auth/login.ts#login"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("class n0 target"), "{text}");
    assert!(!text.contains("Header.tsx"), "{text}");
    assert!(!text.contains("logout.ts"), "{text}");
}

#[test]
fn json_reports_cycles_and_project() {
    let (_dir, out) = graph("circular", &["--json"]);
    let data: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["cycles"], serde_json::json!([[0, 1, 2]]));
    assert_eq!(data["files"].as_array().unwrap().len(), 4);
    assert_eq!(data["project"]["name"], "circular");
}

#[test]
fn html_is_one_offline_file() {
    let out_dir = tempfile::tempdir().unwrap();
    let path = out_dir.path().join("map.html");
    let (_dir, out) = graph("barrel", &["--out", path.to_str().unwrap()]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("6 files and 4 imports"));
    let html = std::fs::read_to_string(&path).unwrap();
    assert!(html.starts_with("<!DOCTYPE html>"));
    assert!(html.contains("data-live=\"0\""));
    assert!(html.contains("\"src/auth/login.ts\""));
    assert!(html.contains("data:font/ttf;base64,"));
    for placeholder in [
        "__LIVE__",
        "__LOGO",
        "__FONT_",
        "/*__CSS__*/",
        "/*__JS__*/",
        "/*__DATA__*/",
    ] {
        assert!(
            !html.contains(placeholder),
            "{placeholder} left in the page"
        );
    }
    for remote in [
        "src=\"http",
        "href=\"http",
        "url(http",
        "url(\"http",
        "fetch(\"http",
    ] {
        assert!(!html.contains(remote), "page loads {remote}");
    }
}

#[test]
fn targets_need_mermaid() {
    let out = kernel(&[
        "--root",
        "tests/fixtures/barrel",
        "graph",
        "src/auth/login.ts",
    ]);
    assert!(!out.status.success());
}

struct Map {
    child: Child,
    port: u16,
    /// Kept open so the server can still write to its output.
    _stdout: BufReader<ChildStdout>,
    _dir: tempfile::TempDir,
}

impl Drop for Map {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_map(fixture: &str) -> Map {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("index.db");
    let root = format!("tests/fixtures/{fixture}");
    let mut child = Command::new(env!("CARGO_BIN_EXE_kernel"))
        .args([
            "--root",
            &root,
            "--index",
            db.to_str().unwrap(),
            "map",
            "--port",
            "0",
            "--no-open",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    stdout.read_line(&mut line).unwrap();
    let port = line
        .trim()
        .rsplit(':')
        .next()
        .and_then(|p| p.trim_end_matches('/').parse().ok())
        .unwrap_or_else(|| panic!("no port in {line:?}"));
    Map {
        child,
        port,
        _stdout: stdout,
        _dir: dir,
    }
}

fn request(port: u16, method: &str, path: &str, host: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).unwrap();
    let raw = String::from_utf8_lossy(&bytes);
    let status = raw[9..12].parse().unwrap();
    let body = raw
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    (status, body)
}

#[test]
fn map_serves_the_page_and_api() {
    let map = start_map("barrel");
    let host = format!("127.0.0.1:{}", map.port);
    let get = |path: &str| request(map.port, "GET", path, &host);

    let (status, page) = get("/");
    assert_eq!(status, 200);
    assert!(page.contains("data-live=\"1\""));

    let (status, body) = get("/api/version");
    assert_eq!(status, 200);
    assert!(serde_json::from_str::<Value>(&body).unwrap()["version"].is_number());

    let (status, body) = get("/api/graph");
    assert_eq!(status, 200);
    let data: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(data["files"].as_array().unwrap().len(), 6);

    let (status, body) = get("/api/impact?targets=src%2Fauth%2Flogin.ts%23login");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("src/auth/index.ts"), "{body}");

    let (status, body) = get("/api/source?path=src/auth/login.ts");
    assert_eq!(status, 200);
    assert!(
        serde_json::from_str::<Value>(&body).unwrap()["text"]
            .as_str()
            .unwrap()
            .contains("login")
    );

    let (status, _) = get("/fonts/regular.ttf");
    assert_eq!(status, 200);
}

#[test]
fn map_refuses_files_it_did_not_index() {
    let map = start_map("barrel");
    let host = format!("127.0.0.1:{}", map.port);
    for path in ["../../Cargo.toml", "/etc/passwd", "package.json"] {
        let (status, _) = request(map.port, "GET", &format!("/api/source?path={path}"), &host);
        assert_eq!(status, 404, "{path}");
    }
}

#[test]
fn map_refuses_other_hosts_and_methods() {
    let map = start_map("barrel");
    let (status, _) = request(map.port, "GET", "/api/graph", "evil.example:80");
    assert_eq!(status, 403);
    let host = format!("localhost:{}", map.port);
    let (status, _) = request(map.port, "POST", "/api/graph", &host);
    assert_eq!(status, 405);
}

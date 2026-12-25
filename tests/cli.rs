use std::process::{Command, Output};

use serde_json::Value;

fn kernel(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kernel"))
        .args(args)
        .output()
        .expect("failed to run kernel")
}

/// Run `kernel scan` on a fixture, keeping the index out of the fixture.
fn scan(fixture: &str, extra: &[&str]) -> (tempfile::TempDir, Output) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("index.db");
    let root = format!("tests/fixtures/{fixture}");
    let mut args = vec!["scan", "--root", &root, "--index", db.to_str().unwrap()];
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
fn scan_json_reports_files_imports_and_index() {
    let (dir, out) = scan("barrel", &["--json"]);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["total"], 6);
    assert_eq!(report["typescript"], 6);
    assert_eq!(report["javascript"], 0);
    assert_eq!(report["tests"], 1);
    assert_eq!(report["files"][0]["path"], "src/api/logout.ts");
    assert_eq!(report["files"][0]["language"], "typescript");
    assert_eq!(report["imports"]["total"], 4);
    assert_eq!(report["imports"]["project"], 4);
    assert_eq!(report["unresolved"], Value::Array(vec![]));
    assert!(dir.path().join("index.db").is_file());
}

#[test]
fn scan_text_output_is_readable() {
    let (_dir, out) = scan("circular", &[]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("4 source files: 4 TypeScript, 0 JavaScript (0 tests)"),
        "{text}"
    );
    assert!(
        text.contains("4 imports: 4 to project files, 0 to packages"),
        "{text}"
    );
    assert!(text.contains("Nothing unresolved"), "{text}");
}

#[test]
fn scan_lists_what_it_could_not_follow() {
    let (_dir, out) = scan("dynamic", &[]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("src/plugins/loader.ts:2  dynamic import with a non-literal path"),
        "{text}"
    );
}

#[test]
fn scan_of_missing_folder_fails_clearly() {
    let out = kernel(&["scan", "--root", "no/such/folder"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot open no/such/folder"));
}

#[test]
fn find_text_output_shows_definition_and_uses() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("index.db");
    let out = kernel(&[
        "find",
        "login",
        "--root",
        "tests/fixtures/rename",
        "--index",
        db.to_str().unwrap(),
    ]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("login  defined at src/auth/login.ts:1"),
        "{text}"
    );
    assert!(
        text.contains("src/admin/users.ts:5  return signIn(email, pw);  (as signIn)"),
        "{text}"
    );
}

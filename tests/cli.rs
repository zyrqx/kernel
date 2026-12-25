use std::process::{Command, Output};

use serde_json::Value;

fn kernel(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kernel"))
        .args(args)
        .output()
        .expect("failed to run kernel")
}

#[test]
fn scan_json_reports_counts_and_files() {
    let out = kernel(&["scan", "--root", "tests/fixtures/barrel", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["total"], 5);
    assert_eq!(report["typescript"], 5);
    assert_eq!(report["javascript"], 0);
    assert_eq!(report["tests"], 1);
    assert_eq!(report["files"][0]["path"], "src/api/routes.ts");
    assert_eq!(report["files"][0]["language"], "typescript");
}

#[test]
fn scan_text_output_is_readable() {
    let out = kernel(&["scan", "--root", "tests/fixtures/circular"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("4 source files: 4 TypeScript, 0 JavaScript (0 tests)"),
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
fn unbuilt_commands_say_so() {
    for args in [&["impact", "src/a.ts"][..], &["find", "login"], &["tests"]] {
        let out = kernel(args);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("is not built yet"));
    }
}

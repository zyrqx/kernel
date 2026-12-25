//! Phase 3: symbols, `find`, per-symbol impact, `tests` and co-changes.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use kernel::query::{self, Project, Scope};
use serde_json::Value;

const FIXTURES: &[&str] = &["barrel", "rename", "circular", "dynamic"];

fn open(root: &Path) -> (tempfile::TempDir, Project) {
    let out = tempfile::tempdir().unwrap();
    let project = Project::open(root, Some(out.path().join("index.db"))).unwrap();
    (out, project)
}

#[test]
fn references_match_every_fixture_expected_json() {
    for name in FIXTURES {
        let root = Path::new("tests/fixtures").join(name);
        let expected: Value =
            serde_json::from_str(&fs::read_to_string(root.join("expected.json")).unwrap()).unwrap();
        let (_dir, project) = open(&root);
        for case in expected["references"].as_array().unwrap() {
            let symbol = case["symbol"].as_str().unwrap();
            let report = query::find(&project, symbol).unwrap();
            assert_eq!(report.results.len(), 1, "{name}: {symbol}");
            let mut got: Vec<String> = report.results[0]
                .uses
                .iter()
                .flat_map(|u| u.refs.iter().map(move |r| format!("{}:{}", u.file, r.line)))
                .collect();
            got.sort();
            let mut want: Vec<String> = case["at"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap().to_string())
                .collect();
            want.sort();
            assert_eq!(got, want, "{name}: uses of {symbol}");
        }
    }
}

#[test]
fn find_by_name_shows_renames_barrels_and_the_definition() {
    let (_dir, p) = open(Path::new("tests/fixtures/rename"));
    let r = query::find(&p, "login").unwrap();
    // Only the exported login counts; the one in src/legacy/session.ts is private.
    assert_eq!(r.results.len(), 1);
    let s = &r.results[0];
    assert_eq!(
        (s.definition.file.as_str(), s.definition.line),
        ("src/auth/login.ts", 1)
    );
    assert_eq!(s.uses[0].local, "signIn");
    assert_eq!(s.uses[0].refs[0].code, "return signIn(email, pw);");

    let (_dir, p) = open(Path::new("tests/fixtures/barrel"));
    let s = &query::find(&p, "login").unwrap().results[0];
    assert_eq!(s.reexported_by[0].file, "src/auth/index.ts");
    let routes = s
        .uses
        .iter()
        .find(|u| u.file == "src/api/routes.ts")
        .unwrap();
    assert_eq!(routes.via, ["src/auth/index.ts", "src/auth/login.ts"]);
}

#[test]
fn find_suggests_names_when_nothing_matches() {
    let (_dir, p) = open(Path::new("tests/fixtures/barrel"));
    let r = query::find(&p, "log").unwrap();
    assert!(r.results.is_empty());
    assert_eq!(
        r.suggestions,
        ["login", "logout", "handleLogin", "handleLogout"]
    );
}

#[test]
fn symbol_targets_must_exist() {
    let (_dir, p) = open(Path::new("tests/fixtures/barrel"));
    let err = query::impact(
        &p,
        Scope::Files(vec!["src/auth/login.ts#nope".into()]),
        0,
        None,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("has no export named `nope`"),
        "{err}"
    );
}

// ---------- tests and co-changes, on a throwaway repo ----------

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write(dir: &Path, rel: &str, body: &str) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn commit(d: &Path, msg: &str) {
    git(d, &["add", "."]);
    git(d, &["commit", "-q", "-m", msg]);
}

/// A vitest project with pnpm. api.ts and schema.ts always change together
/// but never import each other.
fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    git(d, &["init", "-q", "-b", "main"]);
    git(d, &["config", "user.email", "test@example.com"]);
    git(d, &["config", "user.name", "Test"]);
    git(d, &["config", "commit.gpgsign", "false"]);
    write(d, ".gitignore", ".kernel/\n");
    write(d, "pnpm-lock.yaml", "");
    write(
        d,
        "package.json",
        r#"{"name":"demo","scripts":{"test":"vitest"},"devDependencies":{"vitest":"1"}}"#,
    );
    write(d, "src/api.ts", "export const api = 1;\n");
    write(d, "src/schema.ts", "export const schema = 1;\n");
    write(
        d,
        "src/api.test.ts",
        "import { test } from 'vitest';\nimport { api } from './api';\ntest('a', () => api);\n",
    );
    commit(d, "init");
    for i in 2..5 {
        write(d, "src/api.ts", &format!("export const api = {i};\n"));
        write(d, "src/schema.ts", &format!("export const schema = {i};\n"));
        commit(d, &format!("change {i}"));
    }
    dir
}

fn kernel(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kernel"))
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn json(out: &Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn tests_gives_the_command_for_just_those_tests() {
    let dir = repo();
    let r = json(&kernel(dir.path(), &["tests", "src/api.ts", "--json"]));
    assert_eq!(r["tests"], serde_json::json!(["src/api.test.ts"]));
    assert_eq!(r["test_runner"], "vitest");
    assert_eq!(r["command"], "pnpm exec vitest run src/api.test.ts");
    assert_eq!(r["test_script"], "vitest");

    let text = String::from_utf8(kernel(dir.path(), &["tests", "src/api.ts"]).stdout).unwrap();
    assert!(
        text.contains("pnpm exec vitest run src/api.test.ts"),
        "{text}"
    );
}

#[test]
fn impact_shows_files_that_change_together_without_an_import() {
    let dir = repo();
    let r = json(&kernel(dir.path(), &["impact", "src/api.ts", "--json"]));
    let co = &r["co_changed"][0];
    assert_eq!(co["file"], "src/schema.ts");
    assert_eq!(
        (co["together"].as_u64(), co["commits"].as_u64()),
        (Some(4), Some(4))
    );
    assert_eq!(co["linked"], false);

    let text = String::from_utf8(kernel(dir.path(), &["impact", "src/api.ts"]).stdout).unwrap();
    assert!(text.contains("no import between them"), "{text}");
    assert!(
        text.contains("src/schema.ts  100% of 4 commits to src/api.ts"),
        "{text}"
    );
}

#[test]
fn a_new_commit_refreshes_co_changes() {
    let dir = repo();
    let d = dir.path();
    json(&kernel(d, &["scan", "--json"]));
    write(d, "src/other.ts", "export const o = 1;\n");
    commit(d, "add other");
    let r = json(&kernel(d, &["impact", "src/api.ts", "--json"]));
    assert!(r["index_refreshed"].is_string(), "{r}");
}

#[test]
fn info_reports_package_manager_runner_and_scripts() {
    let dir = repo();
    let r = json(&kernel(dir.path(), &["info", "--json"]));
    assert_eq!(r["name"], "demo");
    assert_eq!(r["package_manager"], "pnpm");
    assert_eq!(r["test_runner"], "vitest");
    assert_eq!(r["scripts"]["test"], "vitest");
    assert_eq!(r["test_files"], 1);
}

#[test]
fn an_explicit_export_hides_the_same_name_from_export_star() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    write(d, "a.ts", "export const go = 1;\n");
    write(d, "b.ts", "export const go = 2;\n");
    write(
        d,
        "index.ts",
        "export * from './a';\nexport { go } from './b';\n",
    );
    write(d, "use.ts", "import { go } from './index';\ngo;\n");
    let (_db, p) = open(d);
    let r = query::find(&p, "a.ts#go").unwrap();
    assert!(r.results[0].uses.is_empty(), "{:?}", r.results[0].uses);
    let r = query::find(&p, "b.ts#go").unwrap();
    assert_eq!(r.results[0].uses[0].file, "use.ts");
}

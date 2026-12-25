//! Checks `impact` against the fixtures' known answers, git diff mode, and
//! automatic rescans.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use kernel::query::{self, Project, Scope};
use serde_json::Value;

const FIXTURES: &[&str] = &["barrel", "rename", "circular", "dynamic"];

/// Open a fixture with its index in a temp folder.
fn open(root: &Path) -> (tempfile::TempDir, Project) {
    let out = tempfile::tempdir().unwrap();
    let project = Project::open(root, Some(out.path().join("index.db"))).unwrap();
    (out, project)
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn impact_matches_every_fixture_expected_json() {
    for name in FIXTURES {
        let root = Path::new("tests/fixtures").join(name);
        let expected: Value =
            serde_json::from_str(&fs::read_to_string(root.join("expected.json")).unwrap()).unwrap();
        let (_dir, project) = open(&root);

        for case in expected["impact"].as_array().unwrap() {
            let target = case["target"].as_str().unwrap().to_string();
            let report =
                query::impact(&project, Scope::Files(vec![target.clone()]), 0, None).unwrap();
            let affected: Vec<&str> = report.affected.iter().map(|h| h.path.as_str()).collect();
            for want in strs(&case["must_include"]) {
                assert!(
                    affected.contains(&want.as_str()),
                    "{name}: {target} must affect {want}; got {affected:?}"
                );
            }
            for unwanted in strs(&case["must_exclude"]) {
                assert!(
                    !affected.contains(&unwanted.as_str()),
                    "{name}: {target} must not affect {unwanted}"
                );
            }
        }

        for case in expected["tests_for"].as_array().unwrap() {
            let target = case["target"].as_str().unwrap().to_string();
            let report = query::impact(&project, Scope::Files(vec![target]), 0, None).unwrap();
            assert_eq!(report.tests, strs(&case["tests"]), "{name}: tests");
        }
    }
}

#[test]
fn limit_caps_the_list_but_not_the_total() {
    let (_dir, project) = open(Path::new("tests/fixtures/circular"));
    let report = query::impact(&project, Scope::Files(vec!["src/c.ts".into()]), 1, None).unwrap();
    assert_eq!((report.total, report.shown), (3, 1));
    assert_eq!(report.affected[0].path, "src/b.ts");
}

#[test]
fn unknown_files_are_rejected() {
    let (_dir, project) = open(Path::new("tests/fixtures/barrel"));
    let err = query::impact(
        &project,
        Scope::Files(vec!["expected.json".into()]),
        0,
        None,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("not a source file Kernel indexed"),
        "{err}"
    );
    assert!(query::impact(&project, Scope::Files(vec!["nope.ts".into()]), 0, None).is_err());
}

// ---------- git diff mode and freshness, on a throwaway repo ----------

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

/// util.ts <- service.ts <- api.ts, plus a test of service.ts, committed.
fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    git(d, &["init", "-q", "-b", "main"]);
    git(d, &["config", "user.email", "test@example.com"]);
    git(d, &["config", "user.name", "Test"]);
    git(d, &["config", "commit.gpgsign", "false"]);
    write(d, ".gitignore", ".kernel/\n");
    write(d, "src/util.ts", "export const util = 1;\n");
    write(
        d,
        "src/service.ts",
        "import { util } from './util';\nexport const service = util;\n",
    );
    write(
        d,
        "src/api.ts",
        "import { service } from './service';\nexport const api = service;\n",
    );
    write(
        d,
        "src/service.test.ts",
        "import { service } from './service';\n",
    );
    write(d, "README.md", "# demo\n");
    git(d, &["add", "."]);
    git(d, &["commit", "-q", "-m", "init"]);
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
fn no_target_means_your_uncommitted_changes() {
    let dir = repo();
    let d = dir.path();
    let clean = json(&kernel(d, &["impact", "--json"]));
    assert_eq!(clean["targets"], Value::Array(vec![]));

    write(d, "src/util.ts", "export const util = 2;\n");
    write(d, "README.md", "# changed\n");
    let r = json(&kernel(d, &["impact", "--json"]));
    assert_eq!(r["targets"], serde_json::json!(["src/util.ts"]));
    assert_eq!(r["changes"]["skipped"], serde_json::json!(["README.md"]));
    let affected: Vec<&str> = r["affected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        affected,
        ["src/service.ts", "src/api.ts", "src/service.test.ts"]
    );
    assert_eq!(r["tests"], serde_json::json!(["src/service.test.ts"]));
}

#[test]
fn base_compares_a_branch_with_main() {
    let dir = repo();
    let d = dir.path();
    git(d, &["checkout", "-q", "-b", "feature"]);
    write(
        d,
        "src/api.ts",
        "import { service } from './service';\nexport const api = 2;\n",
    );
    git(d, &["commit", "-q", "-am", "change api"]);

    assert_eq!(
        json(&kernel(d, &["impact", "--json"]))["targets"],
        Value::Array(vec![])
    );
    let r = json(&kernel(d, &["impact", "--json", "--base", "main"]));
    assert_eq!(r["targets"], serde_json::json!(["src/api.ts"]));
    assert_eq!(r["total"], 0);
}

#[test]
fn index_is_rebuilt_when_the_code_changes() {
    let dir = repo();
    let d = dir.path();
    let first = json(&kernel(d, &["impact", "src/util.ts", "--json"]));
    assert_eq!(first["index_refreshed"], "no usable index");
    let again = json(&kernel(d, &["impact", "src/util.ts", "--json"]));
    assert!(
        again.get("index_refreshed").is_none(),
        "fresh index must be reused"
    );

    // api.ts stops depending on util.ts; a new file starts.
    write(d, "src/api.ts", "export const api = 3;\n");
    write(d, "src/new.ts", "import { util } from './util';\n");
    let after = json(&kernel(d, &["impact", "src/util.ts", "--json"]));
    assert!(after["index_refreshed"].is_string());
    let affected: Vec<&str> = after["affected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        affected,
        ["src/new.ts", "src/service.ts", "src/service.test.ts"]
    );
}

#[test]
fn text_output_shows_steps_paths_and_tests() {
    let dir = repo();
    let out = kernel(dir.path(), &["impact", "src/util.ts"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    for want in [
        "Impact of src/util.ts",
        "3 files affected (1 test among them)",
        "1 step away",
        "src/service.ts:1",
        "2 steps away",
        "src/api.ts:1",
        "via src/service.ts",
        "Tests to run (1)",
    ] {
        assert!(text.contains(want), "missing {want:?} in:\n{text}");
    }
}

/// A Vite app whose `@/` alias lives only in vite.config.js, with a test
/// helper in test/ and a test script that passes flags to its runner.
#[test]
fn vite_aliases_test_helpers_and_script_flags() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    write(
        d,
        "package.json",
        r#"{ "scripts": { "test": "node --test --test-concurrency=1 test/*.test.js" } }"#,
    );
    write(
        d,
        "vite.config.js",
        "import path from 'path';\nexport default { resolve: { alias: { '@': path.resolve(process.cwd(), 'src') } } };\n",
    );
    write(d, "src/lib/plans.js", "export const getPlan = (p) => p;\n");
    write(
        d,
        "src/app.js",
        "import { getPlan } from '@/lib/plans';\nexport const app = getPlan('pro');\n",
    );
    write(
        d,
        "test/setup.js",
        "import { getPlan } from '@/lib/plans';\nexport const ready = getPlan;\n",
    );
    write(
        d,
        "test/app.test.js",
        "import test from 'node:test';\nimport { app } from '../src/app.js';\nimport '../test/setup.js';\ntest('app', () => app);\n",
    );

    let scan = json(&kernel(d, &["--json", "scan"]));
    assert_eq!(scan["unresolved"].as_array().unwrap().len(), 0, "{scan}");

    let impact = json(&kernel(
        d,
        &["--json", "impact", "src/lib/plans.js#getPlan"],
    ));
    assert_eq!(strs(&impact["tests"]), ["test/app.test.js"]);
    assert_eq!(strs(&impact["test_helpers"]), ["test/setup.js"]);
    let affected: Vec<&str> = impact["affected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["path"].as_str().unwrap())
        .collect();
    assert!(affected.contains(&"src/app.js"), "{affected:?}");

    let tests = json(&kernel(d, &["--json", "tests", "src/lib/plans.js"]));
    assert_eq!(strs(&tests["tests"]), ["test/app.test.js"]);
    assert_eq!(strs(&tests["helpers"]), ["test/setup.js"]);
    assert_eq!(
        tests["command"],
        "node --test --test-concurrency=1 test/app.test.js"
    );
}

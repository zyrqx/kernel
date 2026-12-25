//! Keeps the fixture repos honest: every expected.json must parse, have the
//! agreed keys, and only name files that exist. tests/impact.rs and
//! tests/symbols.rs check Kernel's answers against them.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

const FIXTURES: &[&str] = &["barrel", "rename", "circular", "dynamic"];
const KEYS: &[&str] = &[
    "description",
    "impact",
    "references",
    "tests_for",
    "cycles",
    "unresolved",
];

fn expected(name: &str) -> (PathBuf, Value) {
    let root = Path::new("tests/fixtures").join(name);
    let text = fs::read_to_string(root.join("expected.json"))
        .unwrap_or_else(|e| panic!("{name}/expected.json: {e}"));
    let json = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name}/expected.json: {e}"));
    (root, json)
}

/// Every file path an expected.json mentions, with `#symbol` stripped.
fn named_paths(json: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let strs = |v: &Value| -> Vec<String> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str().map(String::from))
            .collect()
    };
    for case in json["impact"].as_array().into_iter().flatten() {
        out.extend(case["target"].as_str().map(String::from));
        out.extend(strs(&case["must_include"]));
        out.extend(strs(&case["must_exclude"]));
    }
    for case in json["references"].as_array().into_iter().flatten() {
        out.extend(case["symbol"].as_str().map(String::from));
        for at in strs(&case["at"]) {
            out.push(at.rsplit_once(':').unwrap().0.to_string());
        }
    }
    for case in json["tests_for"].as_array().into_iter().flatten() {
        out.extend(case["target"].as_str().map(String::from));
        out.extend(strs(&case["tests"]));
    }
    for cycle in json["cycles"].as_array().into_iter().flatten() {
        out.extend(strs(cycle));
    }
    for item in json["unresolved"].as_array().into_iter().flatten() {
        out.extend(item["file"].as_str().map(String::from));
    }
    out.into_iter()
        .map(|p| p.split('#').next().unwrap().to_string())
        .collect()
}

#[test]
fn every_fixture_has_a_valid_expected_json() {
    for name in FIXTURES {
        let (_, json) = expected(name);
        for key in KEYS {
            assert!(
                json.get(key).is_some(),
                "{name}/expected.json is missing \"{key}\""
            );
        }
    }
}

#[test]
fn expected_answers_only_name_files_that_exist() {
    for name in FIXTURES {
        let (root, json) = expected(name);
        let paths = named_paths(&json);
        assert!(!paths.is_empty(), "{name}/expected.json names no files");
        for path in paths {
            assert!(
                root.join(&path).is_file(),
                "{name}/expected.json names missing file {path}"
            );
        }
    }
}

#[test]
fn every_fixture_folder_is_listed() {
    let mut on_disk: Vec<_> = fs::read_dir("tests/fixtures")
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    on_disk.sort();
    let mut listed = FIXTURES.to_vec();
    listed.sort();
    assert_eq!(
        on_disk, listed,
        "add new fixtures to FIXTURES in tests/fixtures.rs"
    );
}

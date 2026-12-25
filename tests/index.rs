//! Phase 1: scan → resolve → SQLite, checked against the fixture repos.

use std::fs;
use std::path::Path;

use kernel::index;
use kernel::resolve::Target;
use kernel::scan::{Unresolved, scan};
use rusqlite::Connection;
use serde_json::Value;

/// Scan `root` and save the index to a temp folder (never into the fixture).
fn indexed(root: &Path) -> (tempfile::TempDir, Connection) {
    let out = tempfile::tempdir().unwrap();
    let db = out.path().join("index.db");
    index::save(&scan(root).unwrap(), &db).unwrap();
    let conn = index::open(&db).unwrap();
    (out, conn)
}

fn fixture(name: &str) -> (tempfile::TempDir, Connection) {
    indexed(&Path::new("tests/fixtures").join(name))
}

#[test]
fn barrel_reexport_is_an_edge() {
    let (_dir, db) = fixture("barrel");
    assert_eq!(
        index::importers(&db, "src/auth/index.ts").unwrap(),
        ["src/api/logout.ts", "src/api/routes.ts"]
    );
    assert_eq!(
        index::importers(&db, "src/auth/login.ts").unwrap(),
        ["src/auth/index.ts", "tests/login.test.ts"]
    );
    // Header.tsx only mentions the word "login".
    assert!(
        index::dependencies(&db, "src/ui/Header.tsx")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn tsconfig_alias_resolves() {
    let (_dir, db) = fixture("rename");
    assert_eq!(
        index::dependencies(&db, "src/admin/users.ts").unwrap(),
        ["src/auth/login.ts"]
    );
    assert!(
        index::importers(&db, "src/legacy/session.ts")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn cycle_edges_are_all_present() {
    let (_dir, db) = fixture("circular");
    let edges: Vec<(String, String)> = db
        .prepare("SELECT from_path, to_path FROM imports ORDER BY 1")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let pairs: Vec<(&str, &str)> = edges
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("src/a.ts", "src/b.ts"),
            ("src/b.ts", "src/c.ts"),
            ("src/c.ts", "src/a.ts"),
            ("src/d.ts", "src/a.ts"),
        ]
    );
}

#[test]
fn literal_dynamic_import_is_an_edge() {
    let (_dir, db) = fixture("dynamic");
    assert_eq!(
        index::importers(&db, "src/plugins/auth.ts").unwrap(),
        ["src/app.ts"]
    );
    let kind: String = db
        .query_row(
            "SELECT kind FROM imports WHERE from_path = 'src/app.ts'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kind, "dynamic");
}

#[test]
fn unresolved_matches_every_fixture_expected_json() {
    for name in ["barrel", "rename", "circular", "dynamic"] {
        let root = Path::new("tests/fixtures").join(name);
        let expected: Value =
            serde_json::from_str(&fs::read_to_string(root.join("expected.json")).unwrap()).unwrap();
        let want: Vec<Unresolved> = expected["unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| Unresolved {
                file: u["file"].as_str().unwrap().into(),
                line: u["line"].as_u64().unwrap() as u32,
                reason: u["reason"].as_str().unwrap().into(),
            })
            .collect();
        assert_eq!(scan(&root).unwrap().unresolved, want, "fixture {name}");
    }
}

/// A small project with every case the fixtures don't cover.
fn mixed_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let write = |rel: &str, body: &str| {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    };
    write(
        "src/main.ts",
        "\
import { util } from './util.js';
import type { Config } from './config';
import { helper } from './lib';
import React from 'react';
import { readFileSync } from 'node:fs';
import { thing } from 'installed-pkg/sub';
import { gone } from './missing';
const legacy = require('./legacy.cjs');
",
    );
    write("src/util.ts", "export const util = 1;");
    write("src/config.ts", "export type Config = {};");
    write("src/lib/index.ts", "export const helper = 1;");
    write("src/legacy.cjs", "module.exports = {};");
    write("src/broken.ts", "import { a } from './util';\nconst = ;\n");
    write(
        "node_modules/installed-pkg/package.json",
        r#"{"name":"installed-pkg"}"#,
    );
    write("node_modules/installed-pkg/sub.js", "exports.thing = 1;");
    dir
}

#[test]
fn resolves_packages_builtins_extensions_and_index_files() {
    let project = mixed_project();
    let s = scan(project.path()).unwrap();
    let main = s
        .files
        .iter()
        .find(|f| f.file.path == "src/main.ts")
        .unwrap();
    let targets: Vec<(&str, &Target, bool)> = main
        .imports
        .iter()
        .map(|i| (i.specifier.as_str(), &i.target, i.type_only))
        .collect();

    let file = |p: &str| Target::File(p.into());
    let pkg = |p: &str| Target::Package(p.into());
    assert_eq!(targets[0], ("./util.js", &file("src/util.ts"), false)); // .js means .ts
    assert_eq!(targets[1], ("./config", &file("src/config.ts"), true)); // import type
    assert_eq!(targets[2], ("./lib", &file("src/lib/index.ts"), false)); // folder index
    assert_eq!(targets[3], ("react", &pkg("react"), false)); // not installed
    assert_eq!(targets[4], ("node:fs", &pkg("node:fs"), false)); // built-in
    assert_eq!(
        targets[5],
        ("installed-pkg/sub", &pkg("installed-pkg"), false)
    );
    assert!(matches!(targets[6].1, Target::Unresolved(_))); // ./missing
    assert_eq!(targets[7], ("./legacy.cjs", &file("src/legacy.cjs"), false));

    let reasons: Vec<(&str, u32)> = s
        .unresolved
        .iter()
        .map(|u| (u.file.as_str(), u.line))
        .collect();
    assert_eq!(reasons, [("src/broken.ts", 2), ("src/main.ts", 7)]);
    assert!(s.unresolved[0].reason.starts_with("syntax error"));
    assert!(
        s.unresolved[1]
            .reason
            .starts_with("cannot resolve './missing'")
    );
}

#[test]
fn rescanning_replaces_the_old_index() {
    let project = mixed_project();
    let out = tempfile::tempdir().unwrap();
    let db = out.path().join("index.db");

    index::save(&scan(project.path()).unwrap(), &db).unwrap();
    fs::remove_file(project.path().join("src/util.ts")).unwrap();
    index::save(&scan(project.path()).unwrap(), &db).unwrap();

    let conn = index::open(&db).unwrap();
    let files: i64 = conn
        .query_row("SELECT COUNT(*) FROM files", [], |r| r.get(0))
        .unwrap();
    assert_eq!(files, 5); // 6 source files, one deleted
    let leftovers = fs::read_dir(out.path()).unwrap().count();
    assert_eq!(leftovers, 1, "temporary index files must be cleaned up");
}

#[test]
fn opening_a_missing_index_says_to_scan() {
    let err = index::open(Path::new("no/such/index.db")).unwrap_err();
    assert!(err.to_string().contains("run `kernel scan` first"));
}

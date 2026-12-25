use std::fs;
use std::path::Path;

use kernel::walk::{Language, walk};

fn paths(root: &Path) -> Vec<String> {
    walk(root).unwrap().into_iter().map(|f| f.path).collect()
}

#[test]
fn finds_every_source_file_in_barrel_fixture() {
    let files = walk(Path::new("tests/fixtures/barrel")).unwrap();
    let got: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        got,
        [
            "src/api/logout.ts",
            "src/api/routes.ts",
            "src/auth/index.ts",
            "src/auth/login.ts",
            "src/ui/Header.tsx",
            "tests/login.test.ts",
        ]
    );

    let header = files
        .iter()
        .find(|f| f.path == "src/ui/Header.tsx")
        .unwrap();
    assert_eq!(header.language, Language::Tsx);

    let tests: Vec<_> = files
        .iter()
        .filter(|f| f.is_test)
        .map(|f| f.path.as_str())
        .collect();
    assert_eq!(tests, ["tests/login.test.ts"]);
}

#[test]
fn skips_config_and_non_source_files() {
    // rename/ has a tsconfig.json; only the .ts files count.
    assert_eq!(
        paths(Path::new("tests/fixtures/rename")),
        [
            "src/admin/users.ts",
            "src/auth/login.ts",
            "src/legacy/session.ts"
        ]
    );
}

#[test]
fn skips_dependencies_build_output_and_gitignored_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let write = |rel: &str, body: &str| {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    };

    write("src/index.ts", "export const x = 1;");
    write("src/types.d.ts", "declare const y: number;");
    write("node_modules/left-pad/index.js", "module.exports = 1;");
    write("dist/index.js", "var x = 1;");
    write(".cache/tmp.js", "var x = 1;");
    write("generated/api.ts", "export const z = 1;");
    write(".gitignore", "generated/\n");

    // No git repo here: .gitignore must still be honored.
    assert_eq!(paths(root), ["src/index.ts"]);
}

#[test]
fn missing_root_is_an_error() {
    assert!(walk(Path::new("tests/fixtures/does-not-exist")).is_err());
}

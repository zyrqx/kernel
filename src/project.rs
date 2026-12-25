//! Facts about the project an agent needs before running anything: package
//! manager, scripts, and how to run a chosen set of tests.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use rusqlite::Connection;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Serialize)]
pub struct ProjectInfo {
    pub root: String,
    pub name: Option<String>,
    /// The package.json used, relative to the root ("package.json" or "../package.json").
    pub package_json: Option<String>,
    pub package_manager: String,
    /// Every script in package.json: run with `<package manager> run <name>`.
    pub scripts: BTreeMap<String, String>,
    /// vitest, jest, mocha, playwright, ava, node:test or bun:test.
    pub test_runner: Option<String>,
    pub source_files: i64,
    pub test_files: i64,
}

/// Look in `root` and its parent folders for the nearest package.json.
fn find_package_json(root: &Path) -> Option<PathBuf> {
    root.ancestors()
        .map(|d| d.join("package.json"))
        .find(|p| p.is_file())
}

fn package_manager(dir: &Path, pkg: &Value) -> String {
    let lockfiles = [
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
        ("package-lock.json", "npm"),
    ];
    for (file, pm) in lockfiles {
        if dir.join(file).is_file() {
            return pm.into();
        }
    }
    // "packageManager": "pnpm@9.1.0"
    pkg["packageManager"]
        .as_str()
        .and_then(|s| s.split('@').next())
        .filter(|s| !s.is_empty())
        .unwrap_or("npm")
        .into()
}

fn test_runner(conn: &Connection, pkg: &Value) -> Result<Option<String>> {
    // What the tests actually import wins over what is installed.
    let imported: Option<String> = conn
        .query_row(
            "SELECT i.package FROM imports i JOIN files f ON f.path = i.from_path
             WHERE f.is_test AND i.package IN ('vitest', '@jest/globals', 'node:test', 'bun:test', '@playwright/test', 'ava')
             GROUP BY i.package ORDER BY COUNT(*) DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok();
    if let Some(p) = imported {
        let runner = match p.as_str() {
            "@jest/globals" => "jest",
            "@playwright/test" => "playwright",
            other => other,
        };
        return Ok(Some(runner.into()));
    }

    let has = |name: &str| {
        ["dependencies", "devDependencies"]
            .iter()
            .any(|k| pkg[k].get(name).is_some())
    };
    let found = [
        ("vitest", "vitest"),
        ("jest", "jest"),
        ("mocha", "mocha"),
        ("@playwright/test", "playwright"),
        ("ava", "ava"),
    ]
    .into_iter()
    .find(|(dep, _)| has(dep))
    .map(|(_, runner)| runner.to_string());
    Ok(found)
}

pub fn detect(root: &Path, conn: &Connection) -> Result<ProjectInfo> {
    let pkg_path = find_package_json(root);
    let pkg: Value = pkg_path
        .as_ref()
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let pkg_dir = pkg_path.as_ref().and_then(|p| p.parent()).unwrap_or(root);

    let scripts = pkg["scripts"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();

    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0));
    Ok(ProjectInfo {
        root: root.display().to_string(),
        name: pkg["name"].as_str().map(String::from),
        package_json: pkg_path.as_ref().map(|p| relative_to(root, p)),
        package_manager: package_manager(pkg_dir, &pkg),
        scripts,
        test_runner: test_runner(conn, &pkg)?,
        source_files: count("SELECT COUNT(*) FROM files")?,
        test_files: count("SELECT COUNT(*) FROM files WHERE is_test")?,
    })
}

/// "package.json" or "../package.json", for display.
fn relative_to(root: &Path, file: &Path) -> String {
    for (up, dir) in root.ancestors().enumerate() {
        if let Ok(rest) = file.strip_prefix(dir) {
            return format!("{}{}", "../".repeat(up), rest.display());
        }
    }
    file.display().to_string()
}

/// Quote a path for a POSIX shell if it needs it.
fn shell_quote(s: &str) -> String {
    let safe = s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_./@:+=,".contains(c));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// A command that runs exactly `files`, from the project root.
pub fn test_command(info: &ProjectInfo, files: &[String]) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let base = test_prefix(info)?;
    let args: Vec<String> = files.iter().map(|f| shell_quote(f)).collect();
    Some(format!("{base} {}", args.join(" ")))
}

/// The start of a command that runs chosen test files: `pnpm exec vitest run`.
pub fn test_prefix(info: &ProjectInfo) -> Option<String> {
    let exec = match info.package_manager.as_str() {
        "pnpm" => "pnpm exec",
        "yarn" => "yarn",
        "bun" => "bunx",
        _ => "npx",
    };
    Some(match info.test_runner.as_deref()? {
        "vitest" => format!("{exec} vitest run"),
        "jest" => format!("{exec} jest"),
        "mocha" => format!("{exec} mocha"),
        "playwright" => format!("{exec} playwright test"),
        "ava" => format!("{exec} ava"),
        "node:test" => "node --test".into(),
        "bun:test" => "bun test".into(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(runner: &str, pm: &str) -> ProjectInfo {
        ProjectInfo {
            root: ".".into(),
            name: None,
            package_json: None,
            package_manager: pm.into(),
            scripts: BTreeMap::new(),
            test_runner: Some(runner.into()),
            source_files: 0,
            test_files: 0,
        }
    }

    #[test]
    fn commands_per_runner_with_quoted_paths() {
        let files = vec![
            "src/a.test.ts".to_string(),
            "src/app/(tabs)/b.test.ts".to_string(),
        ];
        assert_eq!(
            test_command(&info("vitest", "pnpm"), &files).unwrap(),
            "pnpm exec vitest run src/a.test.ts 'src/app/(tabs)/b.test.ts'"
        );
        assert_eq!(
            test_command(&info("jest", "npm"), &files[..1]).unwrap(),
            "npx jest src/a.test.ts"
        );
        assert_eq!(
            test_command(&info("node:test", "npm"), &files[..1]).unwrap(),
            "node --test src/a.test.ts"
        );
        assert_eq!(test_command(&info("vitest", "npm"), &[]), None);
    }

    #[test]
    fn package_json_paths() {
        assert_eq!(
            relative_to(Path::new("/a/b"), Path::new("/a/b/package.json")),
            "package.json"
        );
        assert_eq!(
            relative_to(Path::new("/a/b"), Path::new("/a/package.json")),
            "../package.json"
        );
    }
}

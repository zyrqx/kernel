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

/// The start of a command that runs chosen test files: `pnpm exec vitest run`,
/// plus the flags the project's own `test` script gives its runner, so
/// `node --test --test-concurrency=1 test/*.test.js` becomes
/// `node --test --test-concurrency=1`.
pub fn test_prefix(info: &ProjectInfo) -> Option<String> {
    let runner = info.test_runner.as_deref()?;
    let exec = match info.package_manager.as_str() {
        "pnpm" => "pnpm exec",
        "yarn" => "yarn",
        "bun" => "bunx",
        _ => "npx",
    };
    let base = match runner {
        "vitest" => format!("{exec} vitest run"),
        "jest" => format!("{exec} jest"),
        "mocha" => format!("{exec} mocha"),
        "playwright" => format!("{exec} playwright test"),
        "ava" => format!("{exec} ava"),
        "node:test" => "node --test".into(),
        "bun:test" => "bun test".into(),
        _ => return None,
    };
    let Some((env, flags)) = script_flags(&info.scripts, runner) else {
        return Some(base);
    };
    let mut parts = env;
    parts.push(base);
    parts.extend(flags);
    Some(parts.join(" "))
}

/// The words that start `runner` in a script, and the words after them that
/// are part of the command itself rather than flags.
fn runner_words(runner: &str) -> (&'static str, &'static [&'static str]) {
    match runner {
        "vitest" => ("vitest", &["run"]),
        "jest" => ("jest", &[]),
        "mocha" => ("mocha", &[]),
        "playwright" => ("playwright", &["test"]),
        "ava" => ("ava", &[]),
        "node:test" => ("node", &["--test"]),
        "bun:test" => ("bun", &["test"]),
        _ => ("", &[]),
    }
}

/// From the `test` script (following `npm run other` a few levels): the
/// environment variables set before the runner, and the flags given to it.
/// File and folder arguments are left out, since the caller names its own
/// files, and so are watch and coverage flags, which make no sense for a
/// few chosen files. None when the script doesn't call `runner`.
fn script_flags(
    scripts: &BTreeMap<String, String>,
    runner: &str,
) -> Option<(Vec<String>, Vec<String>)> {
    let (word, extra) = runner_words(runner);
    let mut name = "test".to_string();
    for _ in 0..4 {
        let script = scripts.get(&name)?;
        let mut next = None;
        for segment in script.split(['&', '|', ';']) {
            let tokens = shell_words(segment);
            if let Some(target) = run_target(&tokens, scripts) {
                next = Some(target);
                continue;
            }
            let Some(start) = tokens.iter().position(|t| t == word) else {
                continue;
            };
            if runner == "node:test" && !tokens[start..].iter().any(|t| t == "--test") {
                continue;
            }
            if runner == "bun:test" && tokens.get(start + 1).map(String::as_str) != Some("test") {
                continue;
            }
            let env = tokens[..start]
                .iter()
                .filter(|t| is_env_assignment(t))
                .cloned()
                .collect();
            return Some((env, runner_flags(&tokens[start + 1..], extra)));
        }
        name = next?;
    }
    None
}

/// `npm run x`, `pnpm x`, `yarn run x`, `bun run x`: the script it runs.
fn run_target(tokens: &[String], scripts: &BTreeMap<String, String>) -> Option<String> {
    let words: Vec<&str> = tokens.iter().map(String::as_str).collect();
    let target = match words.as_slice() {
        ["npm" | "pnpm" | "yarn" | "bun", "run" | "run-script", t, ..] => *t,
        ["pnpm" | "yarn", t, ..] => *t,
        _ => return None,
    };
    scripts.contains_key(target).then(|| target.to_string())
}

fn runner_flags(args: &[String], extra: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut value_may_follow = false;
    for arg in args {
        if arg == "--" {
            break;
        }
        if extra.contains(&arg.as_str()) {
            value_may_follow = false;
            continue;
        }
        if arg.starts_with('-') {
            let name = arg.split('=').next().unwrap_or(arg);
            let dropped = name == "-w"
                || name.starts_with("--watch")
                || name.starts_with("--coverage")
                || name == "--experimental-test-coverage";
            value_may_follow = !dropped && !arg.contains('=');
            if !dropped {
                out.push(arg.clone());
            }
            continue;
        }
        if value_may_follow && !looks_like_test_files(arg) {
            out.push(arg.clone());
        }
        value_may_follow = false;
    }
    out
}

/// `test/*.test.js`, `test`, `src/a.spec.ts`: which tests to run, as opposed
/// to the value of a flag.
fn looks_like_test_files(arg: &str) -> bool {
    let bare = arg.trim_matches(['\'', '"']).trim_end_matches('/');
    bare.contains('*')
        || ["test", "tests", "__tests__", "spec", "e2e"].contains(&bare)
        || bare.contains(".test.")
        || bare.contains(".spec.")
}

fn is_env_assignment(t: &str) -> bool {
    let Some((name, _)) = t.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit())
}

/// Split a shell command into words, keeping quotes as written so each word
/// can be pasted back into a command.
fn shell_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    for c in s.chars() {
        match quote {
            Some(q) => {
                word.push(c);
                if c == q {
                    quote = None;
                }
            }
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                word.push(c);
            }
            None if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            None => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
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

    fn with_test_script(runner: &str, pm: &str, scripts: &[(&str, &str)]) -> ProjectInfo {
        let mut i = info(runner, pm);
        i.scripts = scripts
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        i
    }

    #[test]
    fn commands_keep_the_test_scripts_flags() {
        let files = vec!["test/a.test.js".to_string()];
        let cases = [
            (
                "node:test",
                vec![("test", "node --test --test-concurrency=1 test/*.test.js")],
                "node --test --test-concurrency=1 test/a.test.js",
            ),
            (
                "node:test",
                vec![(
                    "test",
                    "NODE_ENV=test node --import ./test/setup.js --test 'test/**/*.test.js'",
                )],
                "NODE_ENV=test node --test --import ./test/setup.js test/a.test.js",
            ),
            (
                "vitest",
                vec![("test", "vitest --coverage --config vitest.unit.ts")],
                "npx vitest run --config vitest.unit.ts test/a.test.js",
            ),
            (
                "jest",
                vec![
                    ("test", "npm run build && npm run test:unit"),
                    ("test:unit", "jest --runInBand --watch"),
                ],
                "npx jest --runInBand test/a.test.js",
            ),
            (
                "mocha",
                vec![("test", "mocha --recursive test")],
                "npx mocha --recursive test/a.test.js",
            ),
            (
                "vitest",
                vec![("test", "eslint . && echo done")],
                "npx vitest run test/a.test.js",
            ),
        ];
        for (runner, scripts, want) in cases {
            let i = with_test_script(runner, "npm", &scripts);
            assert_eq!(test_command(&i, &files).unwrap(), want, "{scripts:?}");
        }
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

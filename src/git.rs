//! Read changes from git by running the `git` command.
//!
//! The `git` CLI is on every machine that has a repo, handles every repo
//! layout, and keeps Kernel's build small.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// Files changed in the working tree, relative to the project root.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// Added, modified or untracked files that exist now.
    pub changed: Vec<String>,
    /// Files that were deleted.
    pub deleted: Vec<String>,
    /// What the changes are compared against, for display.
    pub against: String,
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .context("cannot run git; is it installed?")?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

fn nul_split(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

/// Uncommitted changes (staged, unstaged and untracked) under `root`.
/// With `base`, also everything committed since this branch left `base`.
pub fn changes(root: &Path, base: Option<&str>) -> Result<Changes> {
    if git(root, &["rev-parse", "--is-inside-work-tree"]).is_err() {
        bail!(
            "{} is not in a git repository; name a file instead",
            root.display()
        );
    }
    let has_head = git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok();

    let (from, against) = match base {
        Some(b) => {
            let mb = git(root, &["merge-base", b, "HEAD"])
                .with_context(|| format!("cannot compare with '{b}'"))?;
            (
                Some(String::from_utf8_lossy(&mb).trim().to_string()),
                b.to_string(),
            )
        }
        None if has_head => (Some("HEAD".to_string()), "HEAD".to_string()),
        None => (None, "an empty repository".to_string()),
    };

    let mut diff_args = vec!["diff", "--name-status", "-z", "--no-renames", "--relative"];
    match &from {
        Some(rev) => diff_args.push(rev),
        None => diff_args.push("--cached"),
    }
    let mut changes = Changes {
        against,
        ..Changes::default()
    };
    let fields = nul_split(&git(root, &diff_args)?);
    for pair in fields.chunks(2) {
        if let [status, path] = pair {
            if status.starts_with('D') {
                changes.deleted.push(path.clone());
            } else {
                changes.changed.push(path.clone());
            }
        }
    }

    let untracked = git(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    changes.changed.extend(nul_split(&untracked));
    changes.changed.sort();
    changes.changed.dedup();
    changes.deleted.sort();
    Ok(changes)
}

/// The current commit, or `None` outside a repo or before the first commit.
pub fn head(root: &Path) -> Option<String> {
    let out = git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok()?;
    Some(String::from_utf8_lossy(&out).trim().to_string())
}

/// The files changed by each of the last `max` commits (merges skipped),
/// relative to `root` and limited to files under it.
pub fn history(root: &Path, max: usize) -> Result<Vec<Vec<String>>> {
    let max = max.to_string();
    let out = git(
        root,
        &[
            "-c",
            "core.quotePath=false",
            "log",
            "--no-merges",
            "--format=%x1e",
            "--name-only",
            "--relative",
            "-n",
            &max,
            "--",
            ".",
        ],
    )?;
    let text = String::from_utf8_lossy(&out);
    Ok(text
        .split('\u{1e}')
        .map(|commit| {
            commit
                .lines()
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .filter(|files| !files.is_empty())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn run(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            ok.status.success(),
            "{}",
            String::from_utf8_lossy(&ok.stderr)
        );
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        run(d, &["init", "-q", "-b", "main"]);
        run(d, &["config", "user.email", "test@example.com"]);
        run(d, &["config", "user.name", "Test"]);
        run(d, &["config", "commit.gpgsign", "false"]);
        dir
    }

    #[test]
    fn finds_modified_deleted_staged_and_untracked_files() {
        let dir = repo();
        let d = dir.path();
        for f in ["a.ts", "b.ts", "c.ts"] {
            fs::write(d.join(f), "x").unwrap();
        }
        run(d, &["add", "."]);
        run(d, &["commit", "-q", "-m", "one"]);

        fs::write(d.join("a.ts"), "changed").unwrap(); // unstaged
        fs::write(d.join("b.ts"), "changed").unwrap();
        run(d, &["add", "b.ts"]); // staged
        fs::remove_file(d.join("c.ts")).unwrap(); // deleted
        fs::write(d.join("new.ts"), "x").unwrap(); // untracked

        let c = changes(d, None).unwrap();
        assert_eq!(c.changed, ["a.ts", "b.ts", "new.ts"]);
        assert_eq!(c.deleted, ["c.ts"]);
        assert_eq!(c.against, "HEAD");
    }

    #[test]
    fn base_includes_committed_changes() {
        let dir = repo();
        let d = dir.path();
        fs::write(d.join("a.ts"), "x").unwrap();
        run(d, &["add", "."]);
        run(d, &["commit", "-q", "-m", "one"]);
        run(d, &["checkout", "-q", "-b", "feature"]);
        fs::write(d.join("b.ts"), "x").unwrap();
        run(d, &["add", "."]);
        run(d, &["commit", "-q", "-m", "two"]);

        assert!(changes(d, None).unwrap().changed.is_empty());
        assert_eq!(changes(d, Some("main")).unwrap().changed, ["b.ts"]);
    }

    #[test]
    fn history_lists_files_per_commit_newest_first() {
        let dir = repo();
        let d = dir.path();
        assert_eq!(head(d), None);
        fs::write(d.join("a.ts"), "1").unwrap();
        fs::write(d.join("b.ts"), "1").unwrap();
        run(d, &["add", "."]);
        run(d, &["commit", "-q", "-m", "one"]);
        fs::write(d.join("a.ts"), "2").unwrap();
        run(d, &["commit", "-q", "-am", "two"]);

        assert!(head(d).is_some());
        assert_eq!(
            history(d, 10).unwrap(),
            [vec!["a.ts".to_string()], vec!["a.ts".into(), "b.ts".into()]]
        );
        assert_eq!(history(d, 1).unwrap().len(), 1);
    }

    #[test]
    fn outside_a_repo_is_a_clear_error() {
        let dir = tempfile::tempdir().unwrap();
        let err = changes(dir.path(), None).unwrap_err().to_string();
        assert!(err.contains("not in a git repository"), "{err}");
    }
}

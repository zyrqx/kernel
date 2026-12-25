//! Find every JS/TS source file in a project, fast.
//!
//! Uses the `ignore` crate (the walker behind ripgrep): it runs on all CPU
//! cores and respects `.gitignore`, even outside a git repo. Folders that never
//! hold project source (`node_modules`, build output, ...) are always skipped.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Result, ensure};
use ignore::{WalkBuilder, WalkState};
use serde::Serialize;

/// Folders skipped everywhere, whatever `.gitignore` says.
pub const SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    ".kernel",
    "dist",
    "build",
    "out",
    "coverage",
    ".next",
    ".nuxt",
    ".turbo",
    "target",
];

/// Folder names whose files count as tests.
const TEST_DIRS: &[&str] = &["__tests__", "test", "tests", "e2e"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    TypeScript,
    Tsx,
    JavaScript,
    Jsx,
}

impl Language {
    /// The language of a file, or `None` if Kernel doesn't analyze it.
    ///
    /// Declaration files (`.d.ts`) are skipped: they hold types, not code
    /// that runs.
    pub fn from_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        if [".d.ts", ".d.mts", ".d.cts"]
            .iter()
            .any(|d| name.ends_with(d))
        {
            return None;
        }
        match path.extension()?.to_str()? {
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "mjs" | "cjs" => Some(Self::JavaScript),
            "jsx" => Some(Self::Jsx),
            _ => None,
        }
    }

    pub fn is_typescript(self) -> bool {
        matches!(self, Self::TypeScript | Self::Tsx)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceFile {
    /// Path relative to the project root, always with `/` separators.
    pub path: String,
    pub language: Language,
    pub is_test: bool,
}

/// The absolute, real path of `path`. On Windows, `canonicalize` gives
/// `\\?\C:\...`, which git and other paths don't match; this gives `C:\...`.
pub fn canonical(path: &Path) -> std::io::Result<PathBuf> {
    Ok(strip_verbatim(path.canonicalize()?))
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        if let Some(share) = rest.strip_prefix(r"UNC\") {
            return PathBuf::from(format!(r"\\{share}"));
        }
        if rest.as_bytes().get(1) == Some(&b':') {
            return PathBuf::from(rest);
        }
    }
    path
}

/// True for `*.test.*`, `*.spec.*`, and files under a test folder.
pub fn is_test_path(rel: &str) -> bool {
    let mut parts = rel.split('/').collect::<Vec<_>>();
    let file = parts.pop().unwrap_or_default();
    file.contains(".test.")
        || file.contains(".spec.")
        || parts.iter().any(|dir| TEST_DIRS.contains(dir))
}

/// A file a test runner would pick up by name (`a.test.ts`, `__tests__/a.ts`),
/// as opposed to a helper that merely lives in a `test/` folder.
pub fn is_runnable_test(rel: &str) -> bool {
    let mut parts = rel.split('/').collect::<Vec<_>>();
    let file = parts.pop().unwrap_or_default();
    file.contains(".test.") || file.contains(".spec.") || parts.contains(&"__tests__")
}

/// Every source file under `root`, sorted by path.
pub fn walk(root: &Path) -> Result<Vec<SourceFile>> {
    ensure!(root.is_dir(), "not a directory: {}", root.display());

    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(true) // skip dotfiles and dot-folders
        .require_git(false) // honor .gitignore even outside a git repo
        .filter_entry(|e| {
            let is_dir = e.file_type().is_some_and(|t| t.is_dir());
            let skip = e
                .file_name()
                .to_str()
                .is_some_and(|n| SKIP_DIRS.contains(&n));
            e.depth() == 0 || !(is_dir && skip)
        });

    let found = Mutex::new(Vec::new());
    builder.build_parallel().run(|| {
        let found = &found;
        Box::new(move |entry| {
            // Unreadable entries are skipped rather than failing the scan.
            let Ok(entry) = entry else {
                return WalkState::Continue;
            };
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                return WalkState::Continue;
            }
            if let Some(language) = Language::from_path(entry.path()) {
                let path = relative(root, entry.path());
                let file = SourceFile {
                    is_test: is_test_path(&path),
                    path,
                    language,
                };
                found.lock().expect("walker thread panicked").push(file);
            }
            WalkState::Continue
        })
    });

    let mut files = found.into_inner().expect("walker thread panicked");
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn relative(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_verbatim_prefix_is_dropped() {
        let strip = |s: &str| {
            strip_verbatim(PathBuf::from(s))
                .to_string_lossy()
                .into_owned()
        };
        assert_eq!(strip(r"\\?\C:\code\app"), r"C:\code\app");
        assert_eq!(strip(r"\\?\UNC\server\share\app"), r"\\server\share\app");
        assert_eq!(strip("/home/me/app"), "/home/me/app");
    }

    #[test]
    fn languages() {
        assert_eq!(
            Language::from_path(Path::new("a.ts")),
            Some(Language::TypeScript)
        );
        assert_eq!(Language::from_path(Path::new("a.tsx")), Some(Language::Tsx));
        assert_eq!(
            Language::from_path(Path::new("a.mjs")),
            Some(Language::JavaScript)
        );
        assert_eq!(Language::from_path(Path::new("a.jsx")), Some(Language::Jsx));
        assert_eq!(Language::from_path(Path::new("types.d.ts")), None);
        assert_eq!(Language::from_path(Path::new("style.css")), None);
        assert_eq!(Language::from_path(Path::new("Makefile")), None);
    }

    #[test]
    fn test_paths() {
        assert!(is_test_path("src/auth/login.test.ts"));
        assert!(is_test_path("src/auth/login.spec.tsx"));
        assert!(is_test_path("src/auth/__tests__/login.ts"));
        assert!(is_test_path("tests/login.ts"));
        assert!(!is_test_path("src/auth/login.ts"));
        assert!(!is_test_path("src/testing-utils.ts"));
    }
}

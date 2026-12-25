//! The scan pipeline: walk → read → parse → resolve, on every CPU core, plus
//! which files change together in git history.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use rayon::prelude::*;
use serde::Serialize;

use crate::git;
use crate::parse::{self, Binding, Export, ImportKind};
use crate::resolve::{ImportResolver, Target};
use crate::walk::{self, SourceFile};

#[derive(Debug, Clone)]
pub struct ResolvedImport {
    pub specifier: String,
    pub kind: ImportKind,
    pub type_only: bool,
    pub line: u32,
    pub target: Target,
    pub names: Vec<Binding>,
}

#[derive(Debug, Clone)]
pub struct IndexedFile {
    pub file: SourceFile,
    pub imports: Vec<ResolvedImport>,
    pub exports: Vec<Export>,
    pub syntax_errors: usize,
}

/// Something Kernel saw but could not follow. Every answer lists these, so
/// a missing edge is never silent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unresolved {
    pub file: String,
    pub line: u32,
    pub reason: String,
}

/// `a` and `b` were changed in the same commit `together` times; `a` was
/// changed in `a_commits` commits overall.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CoChange {
    pub a: String,
    pub b: String,
    pub together: u32,
    pub a_commits: u32,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct Timings {
    pub walk_ms: u128,
    pub parse_ms: u128,
    pub history_ms: u128,
}

#[derive(Debug)]
pub struct Scan {
    pub root: PathBuf,
    pub files: Vec<IndexedFile>,
    pub unresolved: Vec<Unresolved>,
    pub co_changes: Vec<CoChange>,
    /// The git commit the history was read at, if the project is in a repo.
    pub git_head: Option<String>,
    pub timings: Timings,
}

impl Scan {
    pub fn imports(&self) -> impl Iterator<Item = (&SourceFile, &ResolvedImport)> {
        self.files
            .iter()
            .flat_map(|f| f.imports.iter().map(move |i| (&f.file, i)))
    }
}

/// How many recent commits to learn co-changes from.
pub const HISTORY_COMMITS: usize = 1000;
/// Commits touching more source files than this are bulk edits (renames,
/// formatting) and say nothing about which files belong together.
const BULK_COMMIT: usize = 40;
/// Pairs seen together fewer times than this are noise.
const MIN_TOGETHER: u32 = 2;

/// Scan the project at `root`. Nothing is written; see [`crate::index::save`].
pub fn scan(root: &Path) -> Result<Scan> {
    let root = root
        .canonicalize()
        .with_context(|| format!("cannot open {}", root.display()))?;

    let start = Instant::now();
    let files = walk::walk(&root)?;
    let walk_ms = start.elapsed().as_millis();

    let start = Instant::now();
    let resolver = ImportResolver::new(&root);
    let results: Vec<(IndexedFile, Vec<Unresolved>)> = files
        .into_par_iter()
        .map(|file| index_file(&root, &resolver, file))
        .collect();
    let parse_ms = start.elapsed().as_millis();

    let mut files = Vec::with_capacity(results.len());
    let mut unresolved = Vec::new();
    for (file, problems) in results {
        files.push(file);
        unresolved.extend(problems);
    }
    unresolved.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));

    let start = Instant::now();
    let git_head = git::head(&root);
    let co_changes = match &git_head {
        Some(_) => {
            let known: HashSet<&str> = files.iter().map(|f| f.file.path.as_str()).collect();
            co_changes(&git::history(&root, HISTORY_COMMITS)?, &known)
        }
        None => vec![],
    };
    let history_ms = start.elapsed().as_millis();

    Ok(Scan {
        root,
        files,
        unresolved,
        co_changes,
        git_head,
        timings: Timings {
            walk_ms,
            parse_ms,
            history_ms,
        },
    })
}

/// Count how often each pair of known files appears in the same commit.
pub fn co_changes(commits: &[Vec<String>], known: &HashSet<&str>) -> Vec<CoChange> {
    let mut commits_of: HashMap<&str, u32> = HashMap::new();
    let mut pairs: HashMap<(&str, &str), u32> = HashMap::new();
    for commit in commits {
        let mut files: Vec<&str> = commit
            .iter()
            .map(String::as_str)
            .filter(|f| known.contains(f))
            .collect();
        files.sort_unstable();
        files.dedup();
        for f in &files {
            *commits_of.entry(f).or_default() += 1;
        }
        if files.len() > BULK_COMMIT {
            continue;
        }
        for (i, a) in files.iter().enumerate() {
            for b in &files[i + 1..] {
                *pairs.entry((a, b)).or_default() += 1;
            }
        }
    }

    let mut out = Vec::new();
    for ((a, b), together) in pairs {
        if together < MIN_TOGETHER {
            continue;
        }
        for (x, y) in [(a, b), (b, a)] {
            out.push(CoChange {
                a: x.to_string(),
                b: y.to_string(),
                together,
                a_commits: commits_of[x],
            });
        }
    }
    out.sort_by(|p, q| (&p.a, &p.b).cmp(&(&q.a, &q.b)));
    out
}

fn index_file(
    root: &Path,
    resolver: &ImportResolver,
    file: SourceFile,
) -> (IndexedFile, Vec<Unresolved>) {
    let abs = root.join(&file.path);
    let mut problems = Vec::new();
    let mut problem = |line: u32, reason: String| {
        problems.push(Unresolved {
            file: file.path.clone(),
            line,
            reason,
        });
    };

    let source = match fs::read_to_string(&abs) {
        Ok(s) => s,
        Err(e) => {
            problem(0, format!("cannot read file: {e}"));
            let indexed = IndexedFile {
                file: file.clone(),
                imports: vec![],
                exports: vec![],
                syntax_errors: 0,
            };
            return (indexed, problems);
        }
    };

    let parsed = parse::parse(&abs, file.language, &source);
    for o in &parsed.opaque {
        problem(o.line, o.reason.to_string());
    }

    let imports = parsed
        .imports
        .into_iter()
        .map(|i| {
            let target = resolver.resolve(&abs, &i.specifier);
            if let Target::Unresolved(reason) = &target {
                problem(i.line, reason.clone());
            }
            ResolvedImport {
                specifier: i.specifier,
                kind: i.kind,
                type_only: i.type_only,
                line: i.line,
                target,
                names: i.names,
            }
        })
        .collect();

    let indexed = IndexedFile {
        file,
        imports,
        exports: parsed.exports,
        syntax_errors: parsed.errors,
    };
    (indexed, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn co_changes_count_pairs_skip_noise_and_bulk_commits() {
        let c = |files: &[&str]| files.iter().map(|f| f.to_string()).collect::<Vec<_>>();
        let mut bulk: Vec<String> = (0..50).map(|i| format!("f{i}.ts")).collect();
        bulk.extend(c(&["a.ts", "b.ts"]));
        let commits = vec![
            c(&["a.ts", "b.ts", "README.md"]),
            c(&["a.ts", "b.ts"]),
            c(&["a.ts", "c.ts"]), // only once: noise
            c(&["a.ts"]),
            bulk,
        ];
        let mut known: HashSet<&str> = ["a.ts", "b.ts", "c.ts"].into_iter().collect();
        let names: Vec<String> = (0..50).map(|i| format!("f{i}.ts")).collect();
        known.extend(names.iter().map(String::as_str));

        let got = co_changes(&commits, &known);
        assert_eq!(
            got,
            [
                CoChange {
                    a: "a.ts".into(),
                    b: "b.ts".into(),
                    together: 2,
                    a_commits: 5
                },
                CoChange {
                    a: "b.ts".into(),
                    b: "a.ts".into(),
                    together: 2,
                    a_commits: 3
                },
            ]
        );
    }
}

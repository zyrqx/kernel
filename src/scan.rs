//! The scan pipeline: walk → read → parse → resolve, on every CPU core.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use rayon::prelude::*;
use serde::Serialize;

use crate::parse::{self, ImportKind};
use crate::resolve::{ImportResolver, Target};
use crate::walk::{self, SourceFile};

#[derive(Debug, Clone)]
pub struct ResolvedImport {
    pub specifier: String,
    pub kind: ImportKind,
    pub type_only: bool,
    pub line: u32,
    pub target: Target,
}

#[derive(Debug, Clone)]
pub struct IndexedFile {
    pub file: SourceFile,
    pub imports: Vec<ResolvedImport>,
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

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct Timings {
    pub walk_ms: u128,
    pub parse_ms: u128,
}

#[derive(Debug)]
pub struct Scan {
    pub root: PathBuf,
    pub files: Vec<IndexedFile>,
    pub unresolved: Vec<Unresolved>,
    pub timings: Timings,
}

impl Scan {
    pub fn imports(&self) -> impl Iterator<Item = (&SourceFile, &ResolvedImport)> {
        self.files
            .iter()
            .flat_map(|f| f.imports.iter().map(move |i| (&f.file, i)))
    }
}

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

    Ok(Scan {
        root,
        files,
        unresolved,
        timings: Timings { walk_ms, parse_ms },
    })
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
            }
        })
        .collect();

    let indexed = IndexedFile {
        file,
        imports,
        syntax_errors: parsed.errors,
    };
    (indexed, problems)
}

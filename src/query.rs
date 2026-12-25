//! Questions Kernel answers. The CLI and the MCP server both call these, and
//! every answer is a plain serializable struct.

use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use rusqlite::Connection;
use serde::Serialize;

use crate::graph::Graph;
use crate::impact::{Hit, file_impact};
use crate::scan::Unresolved;
use crate::{git, index};

/// An opened project: its root, a fresh index, and the loaded graph.
pub struct Project {
    pub root: PathBuf,
    pub db: PathBuf,
    pub conn: Connection,
    pub graph: Graph,
    /// Why the index was rebuilt before answering, if it was.
    pub refreshed: Option<&'static str>,
}

impl Project {
    /// Open the project at `root`, rescanning first if the index is stale.
    pub fn open(root: &Path, db: Option<PathBuf>) -> Result<Self> {
        let root = root
            .canonicalize()
            .with_context(|| format!("cannot open {}", root.display()))?;
        let db = db.unwrap_or_else(|| index::default_path(&root));
        let refreshed = index::refresh_if_stale(&root, &db)?;
        let conn = index::open(&db)?;
        let graph = Graph::load(&conn)?;
        Ok(Self {
            root,
            db,
            conn,
            graph,
            refreshed,
        })
    }

    /// Turn a user-typed path (relative to the root or the current folder,
    /// or absolute) into the index's form: relative to the root, `/` separated.
    pub fn normalize(&self, input: &str) -> Result<String> {
        let p = Path::new(input);
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else if self.root.join(p).exists() {
            self.root.join(p)
        } else {
            std::env::current_dir()?.join(p)
        };
        let abs = abs
            .canonicalize()
            .with_context(|| format!("no such file: {input}"))?;
        let rel = abs
            .strip_prefix(&self.root)
            .with_context(|| format!("{input} is outside the project ({})", self.root.display()))?;
        Ok(rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s.to_string_lossy()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/"))
    }
}

/// What to measure the impact of.
pub enum Scope {
    /// Named files (a `#symbol` suffix is accepted; see notes in the report).
    Files(Vec<String>),
    /// The git working tree, optionally plus commits since `base`.
    Diff { base: Option<String> },
}

#[derive(Debug, Serialize)]
pub struct ChangeInfo {
    pub against: String,
    /// Changed source files: the targets.
    pub changed: Vec<String>,
    pub deleted: Vec<String>,
    /// Changed files Kernel doesn't analyze (docs, styles, config...).
    pub skipped: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ImpactReport {
    pub targets: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<ChangeInfo>,
    /// All affected files, before `limit`.
    pub total: usize,
    pub shown: usize,
    pub affected: Vec<Hit>,
    /// Test files that reach a target, including targets that are tests.
    pub tests: Vec<String>,
    /// Places in the whole project Kernel could not follow. Any of them
    /// might also depend on a target.
    pub unresolved: Vec<Unresolved>,
    pub notes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_refreshed: Option<String>,
}

/// `limit` caps `affected` (0 = no cap); `depth` caps the walk.
pub fn impact(p: &Project, scope: Scope, limit: usize, depth: Option<u32>) -> Result<ImpactReport> {
    let mut notes = Vec::new();
    let (targets, changes) = match scope {
        Scope::Files(inputs) => {
            let mut targets = Vec::new();
            for input in inputs {
                let (file, symbol) = match input.split_once('#') {
                    Some((f, s)) => (f.to_string(), Some(s.to_string())),
                    None => (input, None),
                };
                let path = p.normalize(&file)?;
                if !p.graph.knows(&path) {
                    bail!("{path} is not a source file Kernel indexed");
                }
                if let Some(s) = symbol {
                    notes.push(format!(
                        "showing every user of {path}; per-symbol impact for `{s}` is not built yet"
                    ));
                }
                targets.push(path);
            }
            (targets, None)
        }
        Scope::Diff { base } => {
            let c = git::changes(&p.root, base.as_deref())?;
            let (targets, skipped): (Vec<_>, Vec<_>) =
                c.changed.into_iter().partition(|f| p.graph.knows(f));
            if !c.deleted.is_empty() {
                notes.push("files that imported a deleted file show up under unresolved".into());
            }
            let info = ChangeInfo {
                against: c.against,
                changed: targets.clone(),
                deleted: c.deleted,
                skipped,
            };
            (targets, Some(info))
        }
    };

    let hits = file_impact(&p.graph, &targets, depth);
    let mut tests: Vec<String> = targets
        .iter()
        .filter(|t| p.graph.tests.contains(*t))
        .cloned()
        .chain(hits.iter().filter(|h| h.is_test).map(|h| h.path.clone()))
        .collect();
    tests.sort();
    tests.dedup();

    let total = hits.len();
    let affected: Vec<Hit> = if limit == 0 {
        hits
    } else {
        hits.into_iter().take(limit).collect()
    };
    Ok(ImpactReport {
        targets,
        changes,
        total,
        shown: affected.len(),
        affected,
        tests,
        unresolved: index::unresolved(&p.conn)?,
        notes,
        index_refreshed: p.refreshed.map(String::from),
    })
}

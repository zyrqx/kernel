//! Questions Kernel answers. The CLI and the MCP server both call these, and
//! every answer is a plain serializable struct.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use rusqlite::Connection;
use serde::Serialize;

use crate::graph::Graph;
use crate::impact::{Hit, Seed, file_impact, walk_from};
use crate::project::{self, ProjectInfo};
use crate::scan::Unresolved;
use crate::symbols::{self, Definition, Face, Use};
use crate::{git, index, walk};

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

    /// A path Kernel indexed, or a clear error.
    fn known_file(&self, input: &str) -> Result<String> {
        let path = self.normalize(input)?;
        if !self.graph.knows(&path) {
            bail!("{path} is not a source file Kernel indexed");
        }
        Ok(path)
    }

    fn refreshed(&self) -> Option<String> {
        self.refreshed.map(String::from)
    }
}

/// What to measure the impact of.
pub enum Scope {
    /// Files, or symbols written `file#name`.
    Files(Vec<String>),
    /// The git working tree, optionally plus commits since `base`.
    Diff { base: Option<String> },
}

#[derive(Debug, Serialize)]
pub struct ChangeInfo {
    pub against: String,
    /// Changed files Kernel tracks. Same as the report's `targets`, so not
    /// repeated in JSON.
    #[serde(skip)]
    pub changed: Vec<String>,
    pub deleted: Vec<String>,
    /// Changed files Kernel doesn't analyze (docs, styles, config...).
    pub skipped: Vec<String>,
}

/// A file that history says usually changes along with a target.
#[derive(Debug, Clone, Serialize)]
pub struct CoChangeHit {
    pub file: String,
    /// The target it changes with.
    pub with: String,
    /// Commits that changed both.
    pub together: u32,
    /// Commits that changed the target.
    pub commits: u32,
    /// together / commits.
    pub score: f64,
    /// An import connects the two directly.
    pub linked: bool,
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
    /// For `file#name` targets: every place the symbol is used.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub symbol_uses: Vec<Use>,
    /// Test files that reach a target, including targets that are tests.
    pub tests: Vec<String>,
    /// Files that usually change in the same commits as a target.
    pub co_changed: Vec<CoChangeHit>,
    /// Places in the whole project Kernel could not follow. Any of them
    /// might also depend on a target.
    pub unresolved: Vec<Unresolved>,
    pub notes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_refreshed: Option<String>,
}

/// Co-change is shown only when the pair changed together at least this often.
const MIN_SCORE: f64 = 0.3;
const MAX_CO_CHANGED: usize = 8;

/// `limit` caps `affected` (0 = no cap); `depth` caps the walk.
pub fn impact(p: &Project, scope: Scope, limit: usize, depth: Option<u32>) -> Result<ImpactReport> {
    let mut notes = Vec::new();
    let mut files = Vec::new(); // file targets
    let mut symbols_wanted = Vec::new(); // (file, name)
    let mut changes = None;

    match scope {
        Scope::Files(inputs) => {
            for input in inputs {
                match input.split_once('#') {
                    Some((f, name)) => {
                        let file = p.known_file(f)?;
                        if symbols::definitions(&p.conn, name, Some(&file))?.is_empty() {
                            bail!("{file} has no export named `{name}`");
                        }
                        symbols_wanted.push((file, name.to_string()));
                    }
                    None => files.push(p.known_file(&input)?),
                }
            }
        }
        Scope::Diff { base } => {
            let c = git::changes(&p.root, base.as_deref())?;
            let (tracked, skipped): (Vec<_>, Vec<_>) =
                c.changed.into_iter().partition(|f| p.graph.knows(f));
            if !c.deleted.is_empty() {
                notes.push("files that imported a deleted file show up under unresolved".into());
            }
            files = tracked.clone();
            changes = Some(ChangeInfo {
                against: c.against,
                changed: tracked,
                deleted: c.deleted,
                skipped,
            });
        }
    }

    let mut hits = file_impact(&p.graph, &files, depth);
    let mut symbol_uses = Vec::new();
    for (file, name) in &symbols_wanted {
        let (direct, uses) = symbol_hits(p, file, name)?;
        let seeds: Vec<Seed> = direct
            .iter()
            .filter(|h| h.kind != "reexport")
            .map(|h| Seed {
                path: h.path.clone(),
                distance: h.distance,
                via: h.via.clone(),
            })
            .collect();
        let mut skip: HashSet<String> = direct.iter().map(|h| h.path.clone()).collect();
        skip.insert(file.clone());
        let further = walk_from(&p.graph, &seeds, &skip, depth);
        hits.extend(
            direct
                .into_iter()
                .filter(|h| depth.is_none_or(|d| h.distance <= d)),
        );
        hits.extend(further);
        symbol_uses.extend(uses);
    }

    // A file reached several ways keeps its shortest route.
    hits.sort_by(|a, b| (&a.path, a.distance).cmp(&(&b.path, b.distance)));
    hits.dedup_by(|later, first| later.path == first.path);
    let all_targets: Vec<String> = files
        .iter()
        .cloned()
        .chain(symbols_wanted.iter().map(|(f, _)| f.clone()))
        .collect();
    hits.retain(|h| !all_targets.contains(&h.path));
    hits.sort_by(|a, b| (a.distance, &a.path).cmp(&(b.distance, &b.path)));

    let mut tests: Vec<String> = all_targets
        .iter()
        .filter(|t| p.graph.tests.contains(*t))
        .cloned()
        .chain(hits.iter().filter(|h| h.is_test).map(|h| h.path.clone()))
        .collect();
    tests.sort();
    tests.dedup();

    let mut co_changed = Vec::new();
    let mut seen_targets = HashSet::new();
    for t in &all_targets {
        if seen_targets.insert(t) {
            co_changed.extend(
                co_changes(p, t)?
                    .into_iter()
                    .filter(|c| !all_targets.contains(&c.file)),
            );
        }
    }
    co_changed.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.together.cmp(&a.together))
            .then(a.file.cmp(&b.file))
    });
    let mut seen = HashSet::new();
    co_changed.retain(|c| seen.insert(c.file.clone()));
    co_changed.truncate(MAX_CO_CHANGED);

    let total = hits.len();
    let affected: Vec<Hit> = if limit == 0 {
        hits
    } else {
        hits.into_iter().take(limit).collect()
    };
    let targets = files
        .into_iter()
        .chain(symbols_wanted.iter().map(|(f, n)| format!("{f}#{n}")))
        .collect();
    Ok(ImpactReport {
        targets,
        changes,
        total,
        shown: affected.len(),
        affected,
        symbol_uses,
        tests,
        co_changed,
        unresolved: index::unresolved(&p.conn)?,
        notes,
        index_refreshed: p.refreshed(),
    })
}

/// Files that re-export or use `name` from `file`, as hits, plus the uses.
fn symbol_hits(p: &Project, file: &str, name: &str) -> Result<(Vec<Hit>, Vec<Use>)> {
    let faces = symbols::faces(&p.conn, file, name)?;
    let uses = symbols::uses(&p.conn, &faces)?;
    let mut hits: Vec<Hit> = faces
        .iter()
        .filter(|f| f.depth > 0)
        .map(|f| Hit {
            path: f.file.clone(),
            distance: f.depth,
            line: f.line,
            specifier: f.specifier.clone(),
            kind: "reexport".into(),
            type_only: false,
            is_test: p.graph.tests.contains(&f.file),
            via: f.via.clone(),
        })
        .collect();
    hits.extend(uses.iter().map(|u| Hit {
        path: u.file.clone(),
        distance: u.face_depth + 1,
        line: u.refs.first().map_or(u.import_line, |r| r.line),
        specifier: u.specifier.clone(),
        kind: u.kind.clone(),
        type_only: u.type_only,
        is_test: p.graph.tests.contains(&u.file),
        via: u.via.clone(),
    }));
    Ok((hits, uses))
}

/// Files that usually change in the same commits as `file`, strongest first.
pub fn co_changes(p: &Project, file: &str) -> Result<Vec<CoChangeHit>> {
    let mut stmt = p
        .conn
        .prepare("SELECT b, together, a_commits FROM co_changes WHERE a = ?1")?;
    let rows = stmt.query_map([file], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, u32>(1)?,
            r.get::<_, u32>(2)?,
        ))
    })?;
    let linked = |other: &str| {
        let imports = |a: &str, b: &str| {
            p.graph
                .importers
                .get(a)
                .is_some_and(|es| es.iter().any(|e| e.from == b))
        };
        imports(file, other) || imports(other, file)
    };
    let mut out = Vec::new();
    for row in rows {
        let (other, together, commits) = row?;
        let score = f64::from(together) / f64::from(commits.max(1));
        if score >= MIN_SCORE {
            out.push(CoChangeHit {
                linked: linked(&other),
                file: other,
                with: file.to_string(),
                together,
                commits,
                score: (score * 100.0).round() / 100.0,
            });
        }
    }
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.together.cmp(&a.together))
            .then(a.file.cmp(&b.file))
    });
    Ok(out)
}

// ---------------------------------------------------------------- find

#[derive(Debug, Serialize)]
pub struct SymbolReport {
    pub definition: Definition,
    /// Files that re-export it (barrels), nearest first.
    pub reexported_by: Vec<Face>,
    pub uses: Vec<Use>,
    /// Distinct files that use it.
    pub files: usize,
    /// Lines that use it.
    pub places: usize,
    /// Some uses or lines were left out to keep the answer short.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

impl SymbolReport {
    /// Keep at most `max_uses` imports (0 = all) and `max_refs` lines each.
    pub fn shorten(&mut self, max_uses: usize, max_refs: usize) {
        if max_uses > 0 && self.uses.len() > max_uses {
            self.uses.truncate(max_uses);
            self.truncated = true;
        }
        for u in &mut self.uses {
            if u.refs.len() > max_refs {
                u.refs.truncate(max_refs);
                self.truncated = true;
            }
        }
    }
}

#[derive(Debug, Serialize)]
pub struct FindReport {
    pub query: String,
    pub results: Vec<SymbolReport>,
    /// Exported names like the query, when nothing matched.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_refreshed: Option<String>,
}

/// Where `name` (or `file#name`) is defined, re-exported and used.
pub fn find(p: &Project, query: &str) -> Result<FindReport> {
    let (file, name) = match query.split_once('#') {
        Some((f, n)) => (Some(p.known_file(f)?), n),
        None => (None, query),
    };
    let defs = symbols::definitions(&p.conn, name, file.as_deref())?;
    let mut results = Vec::new();
    for definition in defs {
        let faces = symbols::faces(&p.conn, &definition.file, &definition.name)?;
        let uses = symbols::uses(&p.conn, &faces)?;
        let files = uses.iter().map(|u| &u.file).collect::<HashSet<_>>().len();
        let places = uses.iter().map(|u| u.refs.len().max(1)).sum();
        let reexported_by = faces.into_iter().filter(|f| f.depth > 0).collect();
        results.push(SymbolReport {
            definition,
            reexported_by,
            uses,
            files,
            places,
            truncated: false,
        });
    }
    let suggestions = if results.is_empty() {
        symbols::similar_names(&p.conn, name)?
    } else {
        vec![]
    };
    Ok(FindReport {
        query: query.to_string(),
        results,
        suggestions,
        index_refreshed: p.refreshed(),
    })
}

// ---------------------------------------------------------------- tests

#[derive(Debug, Serialize)]
pub struct TestsReport {
    pub targets: Vec<String>,
    /// Test files that reach a target.
    pub tests: Vec<String>,
    /// Files in test folders that reach a target but aren't tests themselves
    /// (fixtures, helpers). Not in `command`.
    pub helpers: Vec<String>,
    /// Runs exactly these tests, from the project root.
    pub command: Option<String>,
    pub test_runner: Option<String>,
    /// The project's own `test` script, for comparison.
    pub test_script: Option<String>,
    pub notes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_refreshed: Option<String>,
}

/// The tests that reach a change, and the command that runs just those.
pub fn tests(p: &Project, scope: Scope) -> Result<TestsReport> {
    let report = impact(p, scope, 0, None)?;
    let info = project::detect(&p.root, &p.conn)?;
    let mut notes = report.notes;
    if info.test_runner.is_none() && !report.tests.is_empty() {
        notes.push("could not tell which test runner this project uses".into());
    }
    // If the project names its tests `*.test.*`, other files in test folders
    // are helpers. If it doesn't (e.g. mocha's test/*.js), they're all tests.
    let named = p.graph.tests.iter().any(|t| walk::is_runnable_test(t));
    let (tests, helpers): (Vec<String>, Vec<String>) = report
        .tests
        .into_iter()
        .partition(|t| !named || walk::is_runnable_test(t));
    Ok(TestsReport {
        command: project::test_command(&info, &tests),
        targets: report.targets,
        tests,
        helpers,
        test_runner: info.test_runner,
        test_script: info.scripts.get("test").cloned(),
        notes,
        index_refreshed: report.index_refreshed,
    })
}

// ---------------------------------------------------------------- project info

#[derive(Debug, Serialize)]
pub struct PackageUse {
    pub name: String,
    pub files: i64,
}

#[derive(Debug, Serialize)]
pub struct InfoReport {
    #[serde(flatten)]
    pub info: ProjectInfo,
    /// Packages imported by the most files, most used first.
    pub top_packages: Vec<PackageUse>,
    pub unresolved: usize,
}

pub fn project_info(p: &Project) -> Result<InfoReport> {
    let info = project::detect(&p.root, &p.conn)?;
    let mut stmt = p.conn.prepare(
        "SELECT package, COUNT(DISTINCT from_path) n FROM imports WHERE package IS NOT NULL
         GROUP BY package ORDER BY n DESC, package LIMIT 15",
    )?;
    let top_packages = stmt
        .query_map([], |r| {
            Ok(PackageUse {
                name: r.get(0)?,
                files: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let unresolved = p
        .conn
        .query_row("SELECT COUNT(*) FROM unresolved", [], |r| {
            r.get::<_, i64>(0)
        })? as usize;
    Ok(InfoReport {
        info,
        top_packages,
        unresolved,
    })
}

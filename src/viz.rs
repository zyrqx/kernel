//! Pictures of the graph: the data behind the map page, the page itself
//! (live for `kernel map`, self-contained for `kernel graph --html`), and
//! Mermaid diagrams for READMEs and pull requests.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use anyhow::Result;
use serde::Serialize;

use crate::project;
use crate::query::{self, Project, Scope};
use crate::scan::Unresolved;
use crate::{git, index, walk};

#[derive(Debug, Serialize)]
pub struct ProjectMeta {
    /// package.json name, or the folder name. Never the full path, so an
    /// exported page doesn't leak where the project lives.
    pub name: String,
    pub package_manager: String,
    pub test_runner: Option<String>,
    /// `pnpm exec vitest run`: append test files to run just those.
    pub test_prefix: Option<String>,
    /// Test files are named `*.test.*` / `*.spec.*`, so others in test
    /// folders are helpers.
    pub named_tests: bool,
}

#[derive(Debug, Serialize)]
pub struct FileNode {
    pub path: String,
    pub test: bool,
    pub lang: String,
    pub exports: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ChangeSet {
    pub against: String,
    /// Indexes into `files`.
    pub files: Vec<u32>,
    pub deleted: Vec<String>,
    pub skipped: usize,
}

#[derive(Debug, Serialize)]
pub struct GraphData {
    pub kernel: &'static str,
    pub project: ProjectMeta,
    pub files: Vec<FileNode>,
    /// `[from, to, kind, type_only, line]`: `from` imports `to`. Kind is
    /// 0 import, 1 re-export, 2 dynamic import, 3 require.
    pub edges: Vec<(u32, u32, u8, bool, u32)>,
    /// `[a, b, together, commits]`: a and b changed in the same commit
    /// `together` times out of a's `commits`.
    pub co_changes: Vec<(u32, u32, u32, u32)>,
    /// Import cycles, each a list of file indexes.
    pub cycles: Vec<Vec<u32>>,
    pub unresolved: Vec<Unresolved>,
    /// Uncommitted changes when the data was made, if in a git repo.
    pub changes: Option<ChangeSet>,
    /// Seconds since the epoch.
    pub generated_at: u64,
}

fn kind_code(kind: &str) -> u8 {
    match kind {
        "reexport" => 1,
        "dynamic" => 2,
        "require" => 3,
        _ => 0,
    }
}

/// Everything the map page draws.
pub fn graph_data(p: &Project) -> Result<GraphData> {
    let info = project::detect(&p.root, &p.conn)?;
    let name = info.name.clone().unwrap_or_else(|| {
        p.root
            .file_name()
            .map_or("project".into(), |n| n.to_string_lossy().into_owned())
    });

    let mut stmt = p
        .conn
        .prepare("SELECT path, is_test, language FROM files ORDER BY path")?;
    let mut files: Vec<FileNode> = stmt
        .query_map([], |r| {
            Ok(FileNode {
                path: r.get(0)?,
                test: r.get(1)?,
                lang: r.get(2)?,
                exports: vec![],
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let index_of: HashMap<String, u32> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.clone(), i as u32))
        .collect();

    let mut stmt = p
        .conn
        .prepare("SELECT file, name FROM exports ORDER BY file, line")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (file, name) = row?;
        if let Some(&i) = index_of.get(&file) {
            let list = &mut files[i as usize].exports;
            if !list.contains(&name) {
                list.push(name);
            }
        }
    }

    // One edge per file pair: the first import line, type-only if all are.
    let mut pairs: BTreeMap<(u32, u32), (u8, bool, u32)> = BTreeMap::new();
    for edges in p.graph.importers.values() {
        for e in edges {
            let (Some(&from), Some(&to)) = (index_of.get(&e.from), index_of.get(&e.to)) else {
                continue;
            };
            pairs
                .entry((from, to))
                .and_modify(|v| {
                    v.1 &= e.type_only;
                    if e.line < v.2 {
                        *v = (kind_code(&e.kind), v.1, e.line);
                    }
                })
                .or_insert((kind_code(&e.kind), e.type_only, e.line));
        }
    }
    let edges: Vec<_> = pairs
        .iter()
        .map(|(&(f, t), &(k, ty, l))| (f, t, k, ty, l))
        .collect();

    let mut co: BTreeMap<(u32, u32), (u32, u32)> = BTreeMap::new();
    let mut stmt = p
        .conn
        .prepare("SELECT a, b, together, a_commits FROM co_changes")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, u32>(2)?,
            r.get::<_, u32>(3)?,
        ))
    })?;
    for row in rows {
        let (a, b, together, commits) = row?;
        let (Some(&a), Some(&b)) = (index_of.get(&a), index_of.get(&b)) else {
            continue;
        };
        if f64::from(together) / f64::from(commits.max(1)) >= 0.3 {
            co.insert((a, b), (together, commits));
        }
    }
    let co_changes = co
        .into_iter()
        .map(|((a, b), (t, c))| (a, b, t, c))
        .collect();

    let cycles = cycles(files.len(), &edges);

    let changes = match git::changes(&p.root, None) {
        Ok(c) => {
            let tracked: Vec<u32> = c
                .changed
                .iter()
                .filter_map(|f| index_of.get(f).copied())
                .collect();
            Some(ChangeSet {
                skipped: c.changed.len() - tracked.len(),
                files: tracked,
                deleted: c.deleted,
                against: c.against,
            })
        }
        Err(_) => None, // not a git repo: the page starts in Explore
    };

    let named_tests = files
        .iter()
        .any(|f| f.test && walk::is_runnable_test(&f.path));
    Ok(GraphData {
        kernel: env!("CARGO_PKG_VERSION"),
        project: ProjectMeta {
            name,
            test_prefix: project::test_prefix(&info),
            package_manager: info.package_manager,
            test_runner: info.test_runner,
            named_tests,
        },
        files,
        edges,
        co_changes,
        cycles,
        unresolved: index::unresolved(&p.conn)?,
        changes,
        generated_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    })
}

/// Import cycles: strongly connected groups of two or more files (Tarjan,
/// without recursion so deep graphs can't overflow the stack).
pub fn cycles(n: usize, edges: &[(u32, u32, u8, bool, u32)]) -> Vec<Vec<u32>> {
    let mut out_edges = vec![Vec::new(); n];
    for &(f, t, ..) in edges {
        out_edges[f as usize].push(t as usize);
    }
    const UNSEEN: usize = usize::MAX;
    let (mut index, mut low) = (vec![UNSEEN; n], vec![0; n]);
    let mut on_stack = vec![false; n];
    let (mut stack, mut groups, mut counter) = (Vec::new(), Vec::new(), 0);

    for start in 0..n {
        if index[start] != UNSEEN {
            continue;
        }
        let mut work = vec![(start, 0usize)];
        index[start] = counter;
        low[start] = counter;
        counter += 1;
        stack.push(start);
        on_stack[start] = true;
        while let Some(&mut (v, ref mut next)) = work.last_mut() {
            if let Some(&w) = out_edges[v].get(*next) {
                *next += 1;
                if index[w] == UNSEEN {
                    index[w] = counter;
                    low[w] = counter;
                    counter += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    work.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == index[v] {
                let mut group = Vec::new();
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    group.push(w as u32);
                    if w == v {
                        break;
                    }
                }
                if group.len() > 1 {
                    group.sort_unstable();
                    groups.push(group);
                }
            }
        }
    }
    groups.sort();
    groups
}

/// Mermaid diagrams stay readable up to about this many boxes.
pub const MAX_MERMAID: usize = 60;

/// A Mermaid `graph LR`: the targets and what they affect, or the whole
/// project (grouped by folder when it is large). Arrows point from a file to
/// what it imports.
pub fn mermaid(p: &Project, targets: Vec<String>, depth: Option<u32>) -> Result<String> {
    let mut out = String::from("graph LR\n");
    let mut nodes: Vec<String> = Vec::new();
    let mut marked: HashSet<String> = HashSet::new();
    let mut note = None;

    if !targets.is_empty() {
        let r = query::impact(p, Scope::Files(targets), 0, depth)?;
        for t in &r.targets {
            let file = t.split('#').next().unwrap_or(t).to_string();
            marked.insert(file.clone());
            nodes.push(file);
        }
        nodes.extend(r.affected.iter().map(|h| h.path.clone()));
        nodes.dedup();
        if nodes.len() > MAX_MERMAID {
            note = Some(format!(
                "showing the nearest {MAX_MERMAID} of {} files; use --depth to narrow it",
                nodes.len()
            ));
            nodes.truncate(MAX_MERMAID);
        }
    } else if p.graph.files.len() <= MAX_MERMAID {
        nodes = p.graph.files.iter().cloned().collect();
        nodes.sort();
    } else {
        return Ok(folder_mermaid(p));
    }

    let ids: HashMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i))
        .collect();
    if let Some(note) = note {
        let _ = writeln!(out, "  %% {note}");
    }
    for (i, n) in nodes.iter().enumerate() {
        let _ = writeln!(out, "  n{i}[\"{}\"]", label(n));
    }
    let mut lines = Vec::new();
    for to in &nodes {
        for e in p.graph.importers.get(to).into_iter().flatten() {
            if let (Some(f), Some(t)) = (ids.get(e.from.as_str()), ids.get(e.to.as_str())) {
                let arrow = if e.type_only { "-.->" } else { "-->" };
                lines.push(format!("  n{f} {arrow} n{t}"));
            }
        }
    }
    lines.sort();
    lines.dedup();
    for l in lines {
        let _ = writeln!(out, "{l}");
    }
    styles(&mut out);
    for (i, n) in nodes.iter().enumerate() {
        if marked.contains(n) {
            let _ = writeln!(out, "  class n{i} target");
        } else if p.graph.tests.contains(n) || p.graph.helpers.contains(n) {
            let _ = writeln!(out, "  class n{i} test");
        }
    }
    Ok(out)
}

/// The folder a file is shown under: its first two path segments.
fn folder_of(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    match parts.len() {
        1 => ".".into(),
        2 => parts[0].into(),
        _ => format!("{}/{}", parts[0], parts[1]),
    }
}

fn folder_mermaid(p: &Project) -> String {
    let mut count: BTreeMap<String, usize> = BTreeMap::new();
    for f in &p.graph.files {
        *count.entry(folder_of(f)).or_default() += 1;
    }
    let mut links: BTreeMap<(String, String), usize> = BTreeMap::new();
    for edges in p.graph.importers.values() {
        for e in edges {
            if !p.graph.files.contains(&e.to) {
                continue;
            }
            let (a, b) = (folder_of(&e.from), folder_of(&e.to));
            if a != b {
                *links.entry((a, b)).or_default() += 1;
            }
        }
    }
    let ids: HashMap<&str, usize> = count
        .keys()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i))
        .collect();
    let mut out = String::from("graph LR\n");
    let _ = writeln!(
        out,
        "  %% {} files grouped by folder; pass a file to see its own graph",
        p.graph.files.len()
    );
    for (name, n) in &count {
        let _ = writeln!(out, "  f{}[\"{}/ ({n})\"]", ids[name.as_str()], label(name));
    }
    for ((a, b), n) in &links {
        let _ = writeln!(out, "  f{} -->|{n}| f{}", ids[a.as_str()], ids[b.as_str()]);
    }
    styles(&mut out);
    out
}

fn label(s: &str) -> String {
    s.replace('"', "#quot;")
}

fn styles(out: &mut String) {
    out.push_str("  classDef target fill:#7c3aed,stroke:#7c3aed,color:#ffffff\n");
    out.push_str("  classDef test stroke:#06b6d4,stroke-width:2px\n");
}

const PAGE: &str = include_str!("../ui/index.html");
const CSS: &str = include_str!("../ui/app.css");
const JS: &str = include_str!("../ui/app.js");
pub const LOGO: &str = include_str!("../assets/mark.svg");
pub const FONT_REGULAR: &[u8] = include_bytes!("../assets/fonts/DejaVuSansMono.ttf");
pub const FONT_BOLD: &[u8] = include_bytes!("../assets/fonts/DejaVuSansMono-Bold.ttf");
pub const FONT_LICENSE: &str = include_str!("../assets/fonts/DejaVu-LICENSE.txt");

/// The map page. With `data` it is one self-contained offline file (fonts and
/// data inlined); without, it is the live page that `kernel map` serves,
/// which fetches both.
pub fn page(data: Option<&GraphData>) -> Result<String> {
    let (regular, bold, payload, live) = match data {
        Some(d) => (
            format!("data:font/ttf;base64,{}", base64(FONT_REGULAR)),
            format!("data:font/ttf;base64,{}", base64(FONT_BOLD)),
            // `</` would end the script tag early.
            serde_json::to_string(d)?.replace("</", "<\\/"),
            "0",
        ),
        None => (
            "/fonts/regular.ttf".into(),
            "/fonts/bold.ttf".into(),
            "null".into(),
            "1",
        ),
    };
    let logo = format!("data:image/svg+xml;base64,{}", base64(LOGO.as_bytes()));
    Ok(PAGE
        .replace("/*__CSS__*/", CSS)
        .replace("__FONT_REGULAR__", &regular)
        .replace("__FONT_BOLD__", &bold)
        .replace("__LOGO_SVG__", LOGO)
        .replace("__LOGO__", &logo)
        .replace("__LIVE__", live)
        .replace("/*__DATA__*/null", &payload)
        .replace("/*__JS__*/", JS))
}

pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(f: u32, t: u32) -> (u32, u32, u8, bool, u32) {
        (f, t, 0, false, 1)
    }

    #[test]
    fn finds_cycles_and_ignores_chains() {
        // 0→1→2→0 is a cycle, 3→0 is not part of it, 4↔5 is a second cycle.
        let edges = [e(0, 1), e(1, 2), e(2, 0), e(3, 0), e(4, 5), e(5, 4)];
        assert_eq!(cycles(6, &edges), [vec![0, 1, 2], vec![4, 5]]);
        assert!(cycles(3, &[e(0, 1), e(1, 2)]).is_empty());
    }

    #[test]
    fn deep_chains_do_not_overflow() {
        let edges: Vec<_> = (0..200_000).map(|i| e(i, i + 1)).collect();
        assert!(cycles(200_001, &edges).is_empty());
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn folders_use_two_segments() {
        assert_eq!(folder_of("a.ts"), ".");
        assert_eq!(folder_of("src/a.ts"), "src");
        assert_eq!(folder_of("src/data/x/a.ts"), "src/data");
    }
}

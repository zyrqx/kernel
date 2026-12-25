//! What a change affects: walk the import graph backwards from the targets.

use std::collections::{HashMap, VecDeque};

use serde::Serialize;

use crate::graph::{Edge, Graph};

/// One affected file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hit {
    pub path: String,
    /// Import steps between this file and the nearest target.
    pub distance: u32,
    /// The import in this file that leads toward the target.
    pub line: u32,
    pub specifier: String,
    pub kind: String,
    pub type_only: bool,
    pub is_test: bool,
    /// Files between this one and the target, nearest first, ending with the target.
    pub via: Vec<String>,
}

/// Every file that depends on any of `targets`, nearest first.
///
/// `max_depth` stops the walk after that many steps (`None` = no limit).
pub fn file_impact(graph: &Graph, targets: &[String], max_depth: Option<u32>) -> Vec<Hit> {
    // file -> (distance, the edge we reached it by)
    let mut seen: HashMap<&str, (u32, Option<&Edge>)> = HashMap::new();
    let mut queue = VecDeque::new();
    for t in targets {
        if seen.insert(t.as_str(), (0, None)).is_none() {
            queue.push_back((t.as_str(), 0));
        }
    }

    while let Some((file, dist)) = queue.pop_front() {
        if max_depth.is_some_and(|max| dist >= max) {
            continue;
        }
        for edge in graph.importers.get(file).into_iter().flatten() {
            if !seen.contains_key(edge.from.as_str()) {
                seen.insert(edge.from.as_str(), (dist + 1, Some(edge)));
                queue.push_back((edge.from.as_str(), dist + 1));
            }
        }
    }

    let mut hits: Vec<Hit> = seen
        .iter()
        .filter_map(|(&path, &(distance, edge))| {
            let edge = edge?; // targets have no edge
            Some(Hit {
                path: path.to_string(),
                distance,
                line: edge.line,
                specifier: edge.specifier.clone(),
                kind: edge.kind.clone(),
                type_only: edge.type_only,
                is_test: graph.tests.contains(path),
                via: chain(&seen, &edge.to),
            })
        })
        .collect();
    hits.sort_by(|a, b| (a.distance, &a.path).cmp(&(b.distance, &b.path)));
    hits
}

/// The files from `start` to its target, following the edges we came by.
fn chain(seen: &HashMap<&str, (u32, Option<&Edge>)>, start: &str) -> Vec<String> {
    let mut out = vec![start.to_string()];
    let mut cur = start;
    while let Some(&(_, Some(edge))) = seen.get(cur) {
        cur = &edge.to;
        out.push(cur.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(edges: &[(&str, &str)], tests: &[&str]) -> Graph {
        let mut g = Graph::default();
        for (from, to) in edges {
            g.files.insert(from.to_string());
            g.files.insert(to.to_string());
            g.importers.entry(to.to_string()).or_default().push(Edge {
                from: from.to_string(),
                to: to.to_string(),
                line: 1,
                specifier: format!("./{to}"),
                kind: "import".into(),
                type_only: false,
            });
        }
        g.tests = tests.iter().map(|t| t.to_string()).collect();
        g
    }

    fn summary(hits: &[Hit]) -> Vec<(&str, u32, Vec<&str>)> {
        hits.iter()
            .map(|h| {
                (
                    h.path.as_str(),
                    h.distance,
                    h.via.iter().map(String::as_str).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn walks_backwards_nearest_first_with_the_path_taken() {
        let g = graph(&[("b", "a"), ("c", "b"), ("t", "a"), ("x", "y")], &["t"]);
        let hits = file_impact(&g, &["a".into()], None);
        assert_eq!(
            summary(&hits),
            [
                ("b", 1, vec!["a"]),
                ("t", 1, vec!["a"]),
                ("c", 2, vec!["b", "a"])
            ]
        );
        assert!(hits[1].is_test);
    }

    #[test]
    fn survives_cycles() {
        let g = graph(&[("a", "b"), ("b", "c"), ("c", "a"), ("d", "a")], &[]);
        let hits = file_impact(&g, &["c".into()], None);
        assert_eq!(
            summary(&hits),
            [
                ("b", 1, vec!["c"]),
                ("a", 2, vec!["b", "c"]),
                ("d", 3, vec!["a", "b", "c"])
            ]
        );
    }

    #[test]
    fn depth_limit_and_several_targets() {
        let g = graph(&[("b", "a"), ("c", "b"), ("e", "d")], &[]);
        let hits = file_impact(&g, &["a".into(), "d".into()], Some(1));
        assert_eq!(summary(&hits), [("b", 1, vec!["a"]), ("e", 1, vec!["d"])]);
    }
}

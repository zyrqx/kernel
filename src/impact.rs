//! What a change affects: walk the import graph backwards from the targets.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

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

/// Where a walk starts: a file already known to be affected.
#[derive(Debug, Clone)]
pub struct Seed {
    pub path: String,
    pub distance: u32,
    /// The seed's own path back to the target (empty for a target itself).
    pub via: Vec<String>,
}

/// Every file that depends on any of `targets`, nearest first.
///
/// `max_depth` stops the walk after that many steps (`None` = no limit).
pub fn file_impact(graph: &Graph, targets: &[String], max_depth: Option<u32>) -> Vec<Hit> {
    let seeds: Vec<Seed> = targets
        .iter()
        .map(|t| Seed {
            path: t.clone(),
            distance: 0,
            via: vec![],
        })
        .collect();
    walk_from(graph, &seeds, &HashSet::new(), max_depth)
}

/// Every file that depends on a seed, excluding the seeds and `skip`.
///
/// Seeds may start at different distances, so this is a shortest-path walk:
/// each file gets the distance of its nearest seed.
pub fn walk_from(
    graph: &Graph,
    seeds: &[Seed],
    skip: &HashSet<String>,
    max_depth: Option<u32>,
) -> Vec<Hit> {
    // file -> (distance, edge we reached it by, seed it came from)
    let mut best: HashMap<&str, (u32, Option<&Edge>, usize)> = HashMap::new();
    let mut heap = BinaryHeap::new();
    for (i, s) in seeds.iter().enumerate() {
        let better = best
            .get(s.path.as_str())
            .is_none_or(|&(d, ..)| s.distance < d);
        if better {
            best.insert(s.path.as_str(), (s.distance, None, i));
            heap.push(Reverse((s.distance, s.path.as_str())));
        }
    }

    while let Some(Reverse((dist, file))) = heap.pop() {
        let &(known, _, seed) = &best[file];
        if dist > known || max_depth.is_some_and(|max| dist >= max) {
            continue;
        }
        if skip.contains(file) && seeds.iter().all(|s| s.path != file) {
            continue; // reported elsewhere; don't spread through it
        }
        for edge in graph.importers.get(file).into_iter().flatten() {
            let next = dist + 1;
            let better = best.get(edge.from.as_str()).is_none_or(|&(d, ..)| next < d);
            if better {
                best.insert(edge.from.as_str(), (next, Some(edge), seed));
                heap.push(Reverse((next, edge.from.as_str())));
            }
        }
    }

    let is_seed: HashSet<&str> = seeds.iter().map(|s| s.path.as_str()).collect();
    let mut hits: Vec<Hit> = best
        .iter()
        .filter(|(path, _)| !is_seed.contains(**path) && !skip.contains(**path))
        .filter_map(|(&path, &(distance, edge, seed))| {
            let edge = edge?;
            let mut via = chain(&best, &edge.to);
            via.extend(seeds[seed].via.iter().cloned());
            Some(Hit {
                path: path.to_string(),
                distance,
                line: edge.line,
                specifier: edge.specifier.clone(),
                kind: edge.kind.clone(),
                type_only: edge.type_only,
                is_test: graph.tests.contains(path),
                via,
            })
        })
        .collect();
    hits.sort_by(|a, b| (a.distance, &a.path).cmp(&(b.distance, &b.path)));
    hits
}

/// The files from `start` back to its seed, following the edges we came by.
fn chain(best: &HashMap<&str, (u32, Option<&Edge>, usize)>, start: &str) -> Vec<String> {
    let mut out = vec![start.to_string()];
    let mut cur = start;
    while let Some(&(_, Some(edge), _)) = best.get(cur) {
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

    #[test]
    fn seeds_at_different_distances_and_skipped_files() {
        // u2 is a seed 2 steps from the target; far (3+) is reached through it.
        // barrel is skipped: its other importer must not be pulled in.
        let g = graph(&[("x", "u2"), ("y", "barrel"), ("z", "x")], &[]);
        let seeds = vec![Seed {
            path: "u2".into(),
            distance: 2,
            via: vec!["barrel".into(), "t".into()],
        }];
        let skip = HashSet::from(["barrel".to_string()]);
        let hits = walk_from(&g, &seeds, &skip, None);
        assert_eq!(
            summary(&hits),
            [
                ("x", 3, vec!["u2", "barrel", "t"]),
                ("z", 4, vec!["x", "u2", "barrel", "t"])
            ]
        );
    }
}

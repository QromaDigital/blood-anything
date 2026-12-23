use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{Key, Report, relative};
use crate::lang::Lang;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Complete,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Nesting {
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Above {
    pub name: String,
    pub file: String,
    pub line: u32,
}

impl Nesting {
    fn unknown(reason: impl Into<String>) -> Self {
        Nesting {
            status: Status::Unknown,
            reason: Some(reason.into()),
        }
    }

    pub(crate) fn unproven(lang: Lang) -> Self {
        Self::unknown(match lang {
            Lang::Ruby => {
                "the Ruby tracer does not check for fibers, which can hide what a method ran inside"
            }
            _ => "the profile is made of stack samples, which can miss a call or cut a deep stack",
        })
    }
}

#[derive(Deserialize)]
pub(super) struct Graph {
    nodes: Vec<Node>,
    edges: Vec<(usize, usize, u64)>,
    greenlet: bool,
}

#[derive(Deserialize)]
struct Node {
    file: String,
    line: u32,
    name: String,
    calls: u64,
}

impl Graph {
    fn gap(&self) -> Option<String> {
        let built_in = |part: &str| {
            self.nodes
                .iter()
                .any(|n| n.file == "~" && n.name.contains(part))
        };
        if self
            .edges
            .iter()
            .any(|(a, b, _)| *a.max(b) >= self.nodes.len())
        {
            return Some("the call graph could not be read".into());
        }
        if built_in("_thread.start_") {
            return Some("the run started threads, and their calls lose their callers".into());
        }
        if built_in("posix.fork") {
            return Some("the run forked, and the child can save over the profile".into());
        }
        if self.greenlet {
            return Some("the run loaded greenlet, which switches stacks".into());
        }
        if ["sys.setprofile", "sys.monitoring", "'enable' of '_lsprof"]
            .iter()
            .any(|part| built_in(part))
        {
            return Some("the run changed the profiler while it was measured".into());
        }
        let mut called = vec![0u64; self.nodes.len()];
        for (_, callee, calls) in &self.edges {
            called[*callee] += calls;
        }
        let mut starts = 0;
        for (node, called) in self.nodes.iter().zip(called) {
            let own_stop = node.file == "~" && node.name.contains("'disable' of '_lsprof");
            if own_stop && called > 0 {
                return Some("the run changed the profiler while it was measured".into());
            }
            match node.calls.checked_sub(called) {
                Some(missing) if own_stop && missing <= 1 => {}
                Some(missing) => starts += missing,
                None => return Some("the call counts do not add up".into()),
            }
        }
        (starts != 1).then(|| {
            format!(
                "{starts} calls have no recorded caller, where only the start of the run should"
            )
        })
    }

    fn above(&self, start: &[usize], callers: &[Vec<usize>]) -> HashSet<usize> {
        let mut seen = HashSet::new();
        let mut todo = start.to_vec();
        while let Some(i) = todo.pop() {
            for caller in &callers[i] {
                if seen.insert(*caller) {
                    todo.push(*caller);
                }
            }
        }
        seen
    }
}

pub(super) fn apply(root: &Path, report: &mut Report, graph: Option<Graph>) {
    let Some(graph) = graph else {
        report.nesting = Nesting::unknown("the call graph could not be read");
        return;
    };
    if let Some(reason) = graph.gap() {
        report.nesting = Nesting::unknown(reason);
        return;
    }
    let mut files: HashMap<&str, Option<String>> = HashMap::new();
    let keys: Vec<Option<Key>> = graph
        .nodes
        .iter()
        .map(|n| {
            let file = files
                .entry(&n.file)
                .or_insert_with(|| relative(root, &n.file))
                .clone()?;
            Some((file, n.name.clone(), n.line))
        })
        .collect();
    let mut callers = vec![Vec::new(); graph.nodes.len()];
    for (caller, callee, _) in &graph.edges {
        callers[*callee].push(*caller);
    }
    let hot: HashSet<Key> = report.hot.iter().map(key).collect();
    let mut found = Vec::with_capacity(report.hot.len());
    for h in &report.hot {
        let own = key(h);
        let nodes: Vec<usize> = (0..keys.len())
            .filter(|i| keys[*i].as_ref() == Some(&own))
            .collect();
        if nodes.is_empty() {
            report.nesting =
                Nesting::unknown(format!("`{}` is missing from the call graph", h.name));
            return;
        }
        let mut above: Vec<Above> = graph
            .above(&nodes, &callers)
            .into_iter()
            .filter_map(|i| keys[i].as_ref())
            .filter(|k| **k != own && hot.contains(*k))
            .map(|(file, name, line)| Above {
                name: name.clone(),
                file: file.clone(),
                line: *line,
            })
            .collect();
        above.sort();
        above.dedup();
        found.push(above);
    }
    for (h, above) in report.hot.iter_mut().zip(found) {
        h.above = Some(above);
    }
    report.nesting = Nesting {
        status: Status::Complete,
        reason: None,
    };
}

fn key(h: &super::Hot) -> Key {
    (h.file.clone(), h.name.clone(), h.line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn graph(nodes: &[(&str, u64)], edges: &[(usize, usize, u64)]) -> Graph {
        let nodes: Vec<_> = nodes
            .iter()
            .map(|(name, calls)| {
                let file = if name.starts_with('<') { "~" } else { "lib.py" };
                json!({ "file": file, "line": 1, "name": name, "calls": calls })
            })
            .collect();
        serde_json::from_value(json!({ "nodes": nodes, "edges": edges, "greenlet": false }))
            .unwrap()
    }

    #[test]
    fn one_start_and_every_other_call_accounted_for_is_complete() {
        let g = graph(
            &[
                ("<exec>", 1),
                ("v", 2),
                ("<method 'disable' of '_lsprof.Profiler' objects>", 1),
            ],
            &[(0, 1, 2)],
        );
        assert_eq!(g.gap(), None);
        let by_the_run = graph(
            &[
                ("<exec>", 1),
                ("v", 1),
                ("<method 'disable' of '_lsprof.Profiler' objects>", 1),
            ],
            &[(0, 1, 1), (1, 2, 1)],
        );
        assert!(
            by_the_run
                .gap()
                .unwrap()
                .contains("the run changed the profiler")
        );
    }

    #[test]
    fn missing_or_extra_callers_are_a_gap() {
        let lost = graph(&[("<exec>", 1), ("v", 2)], &[(0, 1, 1)]);
        assert!(
            lost.gap()
                .unwrap()
                .starts_with("2 calls have no recorded caller")
        );
        let extra = graph(&[("<exec>", 1), ("v", 1)], &[(0, 1, 2)]);
        assert!(extra.gap().unwrap().contains("do not add up"));
        let none = graph(&[], &[]);
        assert!(none.gap().is_some());
        let outside = graph(&[("<exec>", 1)], &[(0, 7, 1)]);
        assert!(outside.gap().unwrap().contains("could not be read"));
    }

    #[test]
    fn threads_forks_greenlets_and_a_second_profiler_are_gaps() {
        for (name, said) in [
            ("<built-in method _thread.start_new_thread>", "threads"),
            ("<built-in method _thread.start_joinable_thread>", "threads"),
            ("<built-in method posix.fork>", "forked"),
            ("<built-in method sys.setprofile>", "profiler"),
            ("<built-in method sys.monitoring.set_events>", "profiler"),
            (
                "<method 'enable' of '_lsprof.Profiler' objects>",
                "profiler",
            ),
        ] {
            let g = graph(&[("<exec>", 1), (name, 1)], &[(0, 1, 1)]);
            assert!(g.gap().unwrap().contains(said), "{name}");
        }
        let mut g = graph(&[("<exec>", 1)], &[]);
        assert_eq!(g.gap(), None);
        g.greenlet = true;
        assert!(g.gap().unwrap().contains("greenlet"));
    }

    #[test]
    fn two_copies_of_a_helper_keep_their_own_callers() {
        let nested = graph(
            &[
                ("<exec>", 1),
                ("main", 1),
                ("v", 1),
                ("w", 1),
                ("w", 1),
                ("u", 2),
            ],
            &[
                (0, 1, 1),
                (1, 2, 1),
                (1, 3, 1),
                (2, 4, 1),
                (3, 5, 1),
                (4, 5, 1),
            ],
        );
        assert_eq!(nested.gap(), None);
        let callers = vec![vec![], vec![0], vec![1], vec![1], vec![2], vec![3, 4]];
        assert!(nested.above(&[5], &callers).contains(&2));
    }

    #[test]
    fn only_a_traced_run_can_be_more_than_unknown() {
        for lang in [Lang::Ts, Lang::Go, Lang::Java, Lang::Ruby, Lang::Python] {
            let n = Nesting::unproven(lang);
            assert_eq!(n.status, Status::Unknown);
            assert!(n.reason.is_some());
        }
    }
}

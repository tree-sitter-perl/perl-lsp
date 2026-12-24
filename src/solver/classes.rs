//! Which nodes of a finite graph are one value.

use super::{HashMap, HashSet};

/// The coarsest partition of the nodes that refines `label` and in which two
/// nodes of one class have, successor by successor, successors of one class:
/// each node's class, numbered in the order the nodes first show them.
///
/// A class that splits keeps its name for its largest part, and only the
/// nodes that lead into a renamed part are looked at again. A node is thus
/// renamed at most log N times, whatever the graph's depth, where a pass over
/// every node per round takes as many rounds as the graph is deep.
pub(super) fn coarsest(label: Vec<usize>, succs: &[Vec<usize>]) -> Vec<usize> {
    let n = label.len();
    let mut into: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, s) in succs.iter().enumerate() {
        for &j in s {
            into[j].push(i);
        }
    }
    let mut class = label;
    let mut held: Vec<Vec<usize>> = vec![Vec::new(); class.iter().max().map_or(0, |m| m + 1)];
    // where each node stands in its class's list
    let mut place: Vec<usize> = vec![0; n];
    for (i, &c) in class.iter().enumerate() {
        place[i] = held[c].len();
        held[c].push(i);
    }
    let mut again: Vec<usize> = (0..n).collect();
    while !again.is_empty() {
        // The nodes to look at, by class and by what they now lead into. The
        // others of a class lead into no renamed part, so they stay together,
        // and apart from every node that does.
        let mut leads: HashMap<(usize, Vec<usize>), Vec<usize>> = HashMap::default();
        for i in again.drain(..) {
            leads.entry((class[i], succs[i].iter().map(|&j| class[j]).collect())).or_default().push(i);
        }
        let mut split: HashMap<usize, Vec<Vec<usize>>> = HashMap::default();
        for ((c, _), part) in leads {
            split.entry(c).or_default().push(part);
        }
        for (c, mut parts) in split {
            let seen: usize = parts.iter().map(Vec::len).sum();
            let largest = (0..parts.len()).max_by_key(|&p| parts[p].len()).expect("a class with a node to look at");
            if held[c].len() - seen < parts[largest].len() {
                let keeps = parts.swap_remove(largest);
                let looked: HashSet<usize> = parts.iter().flatten().chain(&keeps).copied().collect();
                let others: Vec<usize> = held[c].iter().copied().filter(|i| !looked.contains(i)).collect();
                if !others.is_empty() {
                    parts.push(others);
                }
            }
            for part in parts {
                for &i in &part {
                    // out of its class in one step: the last takes its place
                    let last = *held[c].last().expect("the class holds the node");
                    held[c].swap_remove(place[i]);
                    place[last] = place[i];
                    class[i] = held.len();
                    again.extend(&into[i]);
                }
                part.iter().enumerate().for_each(|(at, &i)| place[i] = at);
                held.push(part);
            }
        }
        again.sort_unstable();
        again.dedup();
    }
    let mut first: HashMap<usize, usize> = HashMap::default();
    for c in &mut class {
        let l = first.len();
        *c = *first.entry(*c).or_insert(l);
    }
    class
}

#[cfg(test)]
mod tests {
    use super::coarsest;
    use crate::solver::HashMap;

    /// The definition, a pass over every node per round.
    fn by_rounds(mut class: Vec<usize>, succs: &[Vec<usize>]) -> Vec<usize> {
        loop {
            let mut names: HashMap<(usize, Vec<usize>), usize> = HashMap::default();
            let next: Vec<usize> = (0..class.len())
                .map(|i| {
                    let l = names.len();
                    *names.entry((class[i], succs[i].iter().map(|&j| class[j]).collect())).or_insert(l)
                })
                .collect();
            if next == class {
                return class;
            }
            class = next;
        }
    }

    #[test]
    fn looking_at_what_changed_finds_the_classes_a_pass_over_all_finds() {
        let mut seed = 7u64;
        let mut upto = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let mut merged = 0;
        for _ in 0..4000 {
            let n = 1 + upto(12);
            let (labels, most) = (1 + upto(3), 1 + upto(3));
            let label: Vec<usize> = (0..n).map(|_| upto(labels)).collect();
            let succs: Vec<Vec<usize>> = label.iter().map(|l| (0..l % (most + 1)).map(|_| upto(n)).collect()).collect();
            let class = coarsest(label.clone(), &succs);
            merged += usize::from(class.iter().max().is_some_and(|m| m + 1 < n));
            assert_eq!(class, by_rounds(label, &succs), "{succs:?}");
        }
        assert!(merged > 1000, "graphs with equal nodes: {merged}");
    }

    #[test]
    fn a_deep_chain_is_not_gone_over_once_per_level() {
        let n = 200_000;
        let succs: Vec<Vec<usize>> = (0..n).map(|i| if i == 0 { vec![] } else { vec![i - 1] }).collect();
        let label = (0..n).map(|i| usize::from(i > 0)).collect();
        assert_eq!(coarsest(label, &succs), (0..n).collect::<Vec<_>>());
    }
}

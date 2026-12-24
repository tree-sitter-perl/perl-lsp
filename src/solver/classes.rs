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
    looked_at(label, succs).0
}

/// `coarsest`, and how many times it looked at a node.
fn looked_at(label: Vec<usize>, succs: &[Vec<usize>]) -> (Vec<usize>, usize) {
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
    let mut looked = 0;
    while !again.is_empty() {
        looked += again.len();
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
    (class, looked)
}

#[cfg(test)]
mod tests {
    use super::{coarsest, looked_at};

    #[test]
    fn nodes_are_one_value_where_they_lead_to_the_same() {
        for (what, label, succs, class) in [
            ("alike, with nothing below", vec![0, 0, 1], vec![vec![], vec![], vec![]], vec![0, 0, 1]),
            ("alike above two that are", vec![1, 1, 0, 0], vec![vec![2], vec![3], vec![], vec![]], vec![0, 0, 1, 1]),
            ("apart above two that are not", vec![1, 1, 0, 2], vec![vec![2], vec![3], vec![], vec![]], vec![0, 1, 2, 3]),
            ("their successors in another order", vec![1, 1, 0, 2], vec![vec![2, 3], vec![3, 2], vec![], vec![]], vec![0, 1, 2, 3]),
            ("two loops of one shape", vec![0, 0, 0], vec![vec![0], vec![2], vec![1]], vec![0, 0, 0]),
            ("a loop entered from outside it", vec![0, 0, 0, 1], vec![vec![1], vec![0], vec![3], vec![]], vec![0, 0, 1, 2]),
            ("a split two levels down reaches the top", vec![0, 0, 0, 0, 1, 2], vec![vec![2], vec![3], vec![4], vec![5], vec![], vec![]], vec![0, 1, 2, 3, 4, 5]),
        ] {
            assert_eq!(coarsest(label, &succs), class, "{what}");
        }
    }

    /// Each round splits one node off a chain, and only the one above it is
    /// looked at again: twice each, whatever the depth.
    #[test]
    fn a_deep_chain_is_not_gone_over_once_per_level() {
        let n = 1_000;
        let succs: Vec<Vec<usize>> = (0..n).map(|i| if i == 0 { vec![] } else { vec![i - 1] }).collect();
        let label = (0..n).map(|i| usize::from(i > 0)).collect();
        let (class, looked) = looked_at(label, &succs);
        assert_eq!(class, (0..n).collect::<Vec<_>>());
        assert!(looked <= 2 * n, "{looked} looks at {n} nodes");
    }
}

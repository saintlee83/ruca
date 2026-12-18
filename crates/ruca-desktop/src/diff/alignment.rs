//! Compare display keys only. The strings that own line numbers and editor
//! offsets are never normalized or used as replacement text.
use std::collections::HashMap;

pub(crate) fn key(text: &str, show_whitespace: bool) -> &str {
    if show_whitespace {
        text
    } else {
        text.trim_matches([' ', '\t'])
    }
}

// Hunt–Szymanski: find a longest increasing sequence of matching line
// positions. Limit very repetitive inputs to avoid a quadratic match list.
// Unmatched regions still display every line on both sides.
pub(crate) fn matches<T: Copy + Eq + std::hash::Hash>(
    left: &[T],
    right: &[T],
) -> Vec<(usize, usize)> {
    let mut positions = HashMap::<T, Vec<usize>>::new();
    for (i, &text) in right.iter().enumerate() {
        positions.entry(text).or_default().push(i);
    }
    let mut tails = Vec::<(usize, usize)>::new();
    let mut nodes = Vec::new();
    for (i, text) in left.iter().enumerate() {
        let Some(at) = positions.get(text) else {
            continue;
        };
        if at.len() > 64 || nodes.len() + at.len() > 500_000 {
            continue;
        }
        for &j in at.iter().rev() {
            let n = tails.partition_point(|&(end, _)| end < j);
            let previous = n.checked_sub(1).map(|prev| tails[prev].1);
            let new = (j, nodes.len());
            nodes.push(((i, j), previous));
            if n == tails.len() {
                tails.push(new);
            } else {
                tails[n] = new;
            }
        }
    }
    let mut anchors = Vec::with_capacity(tails.len());
    let mut next = tails.last().map(|t| t.1);
    while let Some(n) = next {
        let (pair, prev) = nodes[n];
        anchors.push(pair);
        next = prev;
    }
    anchors.reverse();
    anchors
}

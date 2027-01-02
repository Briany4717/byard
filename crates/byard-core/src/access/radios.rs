//! Radio groups in the accessibility tree (RFC-0042 §2).
//!
//! `byld` says which radio buttons belong together by the `var` they bind. A
//! reader is told the same with a node around them, so it can say "2 of 3". The
//! walk records the buttons as it meets them; once it is over, and every one of
//! a group is known, the node is put around what holds them. A program that
//! names a group writes it, with `a11y_role: radio_group` and an
//! `a11y_label:`.

use super::{
    AccessActions, AccessFlags, AccessId, AccessLive, AccessNode, AccessRole, AccessTree, Rect,
};

/// Marks the id of a group, which no element has.
const GROUP_ID: u32 = 1 << 31;

/// One group that is to be put in the tree.
struct Group {
    /// The node around it, and the places of the nodes that go under it.
    node: AccessNode,
    tops: Vec<usize>,
}

/// Puts a `RadioGroup` node around the buttons of each `var` in `radios`, each
/// the index of its node in `tree` and what tells its `var` from the others. Buttons already written inside an element
/// with that role are in the group the program made, and one button alone is no
/// group.
pub fn group<K: Copy + PartialEq>(tree: &mut AccessTree, radios: &[(usize, K)]) {
    if radios.is_empty() {
        return;
    }
    let nodes = &tree.nodes;
    let index_of = |id: AccessId| nodes.iter().position(|n| n.id == id);
    // A node's ancestors, itself first.
    let line = |from: usize| {
        let mut line = vec![from];
        while let Some(up) = nodes[line[line.len() - 1]].parent.and_then(index_of) {
            line.push(up);
        }
        line
    };

    let mut by_var: Vec<(K, Vec<usize>)> = Vec::new();
    for &(node, var) in radios {
        let grouped = line(node)
            .iter()
            .any(|&i| nodes[i].role == AccessRole::RadioGroup);
        if grouped || node >= nodes.len() {
            continue;
        }
        match by_var.iter_mut().find(|(v, _)| *v == var) {
            Some((_, members)) => members.push(node),
            None => by_var.push((var, vec![node])),
        }
    }

    let mut taken: Vec<usize> = Vec::new();
    let mut groups = Vec::new();
    for (_, members) in by_var.iter().filter(|(_, m)| m.len() > 1) {
        let lines: Vec<Vec<usize>> = members.iter().map(|&m| line(m)).collect();
        // The nearest node that holds all of them, if any does.
        let holder = lines[0][1..]
            .iter()
            .copied()
            .find(|a| lines.iter().all(|l| l[1..].contains(a)));
        // What hangs from it with a button of the group inside.
        let mut tops: Vec<usize> = lines
            .iter()
            .map(|l| {
                let end = holder.and_then(|h| l.iter().position(|&i| i == h));
                l[end.unwrap_or(l.len()) - 1]
            })
            .collect();
        tops.dedup();
        // A node that holds buttons of two groups goes with neither: each
        // takes just its own.
        let shared = tops.iter().any(|t| {
            taken.contains(t)
                || by_var
                    .iter()
                    .flat_map(|(_, m)| m)
                    .any(|other| !members.contains(other) && line(*other).contains(t))
        });
        if shared {
            tops.clone_from(members);
        }
        taken.extend(&tops);

        let first = members[0];
        let bounds = tops
            .iter()
            .map(|&t| nodes[t].bounds)
            .reduce(around)
            .unwrap_or(nodes[first].bounds);
        groups.push(Group {
            node: AccessNode {
                id: AccessId(GROUP_ID | nodes[first].id.0),
                parent: holder.map(|h| nodes[h].id),
                role: AccessRole::RadioGroup,
                name: None,
                description: None,
                value: None,
                text: None,
                bounds,
                flags: AccessFlags::empty(),
                actions: AccessActions::empty(),
                live: AccessLive::Off,
                described_by: None,
                position: super::AccessPosition::default(),
                foreign: None,
            },
            tops,
        });
    }

    for group in &groups {
        for &top in &group.tops {
            tree.nodes[top].parent = Some(group.node.id);
        }
    }
    // Parents precede children: each goes before the first node under it, the
    // last first so the places of the others do not move.
    groups.sort_by_key(|g| std::cmp::Reverse(g.tops.iter().min().copied()));
    for group in groups {
        let at = group.tops.iter().min().copied().unwrap_or(0);
        tree.nodes.insert(at, group.node);
    }
}

/// The smallest rectangle around two.
fn around(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect::new(
        x,
        y,
        (a.x + a.width).max(b.x + b.width) - x,
        (a.y + a.height).max(b.y + b.height) - y,
    )
}

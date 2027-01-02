//! How the windows that split a screen do it: each split is in two, of a window or
//! of another split.

use super::{Edges, Rect, Side, WindowId};

/// The least of a split that one of its halves has.
const LEAST: f32 = 0.1;

/// Which way the halves of a split are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    /// One beside the other.
    Across,
    /// One over the other.
    Down,
}

#[derive(Debug)]
enum Node {
    Window(WindowId),
    Split {
        way: Way,
        /// How much of it the first has.
        share: f32,
        halves: Box<[Node; 2]>,
    },
}

/// A split from the whole: the first half or the second, and so on into it.
pub(super) type Path = Vec<usize>;

/// The windows that split a screen.
#[derive(Debug, Default)]
pub(super) struct Tree(Option<Node>);

impl Tree {
    /// The windows, each after those before it on the screen.
    pub(super) fn ids(&self) -> Vec<WindowId> {
        fn walk(node: &Node, into: &mut Vec<WindowId>) {
            match node {
                Node::Window(id) => into.push(*id),
                Node::Split { halves, .. } => halves.iter().for_each(|half| walk(half, into)),
            }
        }
        let mut ids = Vec::new();
        if let Some(root) = &self.0 {
            walk(root, &mut ids);
        }
        ids
    }

    pub(super) fn contains(&self, id: WindowId) -> bool {
        self.path(id).is_some()
    }

    /// Puts a window in, on a side of another. Without one it is beside the last.
    pub(super) fn add(&mut self, id: WindowId, beside: Option<WindowId>, side: Side) {
        let Some(path) = beside
            .and_then(|other| self.path(other))
            .or_else(|| self.path(*self.ids().last()?))
        else {
            self.0 = Some(Node::Window(id));
            return;
        };
        if let Some(node) = self.node_mut(&path) {
            let there = std::mem::replace(node, Node::Window(id));
            let new = Node::Window(id);
            let (way, halves) = match side {
                Side::Left => (Way::Across, [new, there]),
                Side::Right => (Way::Across, [there, new]),
                Side::Top => (Way::Down, [new, there]),
                Side::Bottom => (Way::Down, [there, new]),
            };
            *node = Node::Split {
                way,
                share: 0.5,
                halves: Box::new(halves),
            };
        }
    }

    /// Takes a window out. What it split takes its room.
    pub(super) fn remove(&mut self, id: WindowId) {
        fn without(node: Node, id: WindowId) -> Option<Node> {
            match node {
                Node::Window(here) => (here != id).then_some(node),
                Node::Split { way, share, halves } => {
                    let [first, second] = *halves;
                    match (without(first, id), without(second, id)) {
                        (Some(first), Some(second)) => Some(Node::Split {
                            way,
                            share,
                            halves: Box::new([first, second]),
                        }),
                        (one, other) => one.or(other),
                    }
                }
            }
        }
        self.0 = self.0.take().and_then(|root| without(root, id));
    }

    /// Trades the places of two windows.
    pub(super) fn swap(&mut self, one: WindowId, other: WindowId) {
        fn walk(node: &mut Node, one: WindowId, other: WindowId) {
            match node {
                Node::Window(id) if *id == one => *id = other,
                Node::Window(id) if *id == other => *id = one,
                Node::Window(_) => {}
                Node::Split { halves, .. } => {
                    halves.iter_mut().for_each(|half| walk(half, one, other));
                }
            }
        }
        if self.contains(one)
            && self.contains(other)
            && let Some(root) = &mut self.0
        {
            walk(root, one, other);
        }
    }

    /// Turns the split a window is in: what was beside it is under it.
    pub(super) fn turn(&mut self, id: WindowId) {
        let Some(mut path) = self.path(id) else {
            return;
        };
        path.pop();
        if let Some(Node::Split { way, .. }) = self.node_mut(&path) {
            *way = match way {
                Way::Across => Way::Down,
                Way::Down => Way::Across,
            };
        }
    }

    /// Gives every window as much room as the next, as far as how they are split
    /// allows it.
    pub(super) fn even(&mut self) {
        /// How many windows there are one after the other, each way.
        fn walk(node: &mut Node) -> (f32, f32) {
            let Node::Split { way, share, halves } = node else {
                return (1.0, 1.0);
            };
            let [first, second] = halves.as_mut();
            let (first, second) = (walk(first), walk(second));
            match way {
                Way::Across => {
                    *share = first.0 / (first.0 + second.0);
                    (first.0 + second.0, first.1.max(second.1))
                }
                Way::Down => {
                    *share = first.1 / (first.1 + second.1);
                    (first.0.max(second.0), first.1 + second.1)
                }
            }
        }
        if let Some(root) = &mut self.0 {
            walk(root);
        }
    }

    /// Where each window is, in `area` and with `gap` between two.
    pub(super) fn rects(&self, area: Rect, gap: i32) -> Vec<(WindowId, Rect)> {
        fn walk(node: &Node, area: Rect, gap: i32, into: &mut Vec<(WindowId, Rect)>) {
            match node {
                Node::Window(id) => into.push((*id, area)),
                Node::Split { way, share, halves } => {
                    let [first, second] = halves.as_ref();
                    let (one, other) = split(area, *way, *share, gap);
                    walk(first, one, gap, into);
                    walk(second, other, gap, into);
                }
            }
        }
        let mut rects = Vec::new();
        if let Some(root) = &self.0 {
            walk(root, area, gap, &mut rects);
        }
        rects
    }

    /// The splits whose line is at the sides `edges` of a window, one each way, and
    /// how each is shared.
    pub(super) fn lines(&self, id: WindowId, edges: Edges) -> [Option<(Path, f32)>; 2] {
        let path = self.path(id).unwrap_or_default();
        [(Way::Across, edges.x), (Way::Down, edges.y)].map(|(way, edge)| {
            if edge == 0 {
                return None;
            }
            // The line at the right of a window is that of the nearest split that
            // has it in its first half.
            let half = usize::from(edge < 0);
            (0..path.len()).rev().find_map(|depth| {
                let at = &path[..depth];
                match self.node(at)? {
                    Node::Split { way: is, share, .. } if *is == way && path[depth] == half => {
                        Some((at.to_vec(), *share))
                    }
                    _ => None,
                }
            })
        })
    }

    /// Moves the line of a split so many pixels from where `share` has it.
    #[allow(clippy::cast_precision_loss)]
    pub(super) fn move_line(
        &mut self,
        path: &[usize],
        from: f32,
        by: (i32, i32),
        area: Rect,
        gap: i32,
    ) {
        let mut area = area;
        let Some(mut node) = self.0.as_ref() else {
            return;
        };
        for half in path {
            let Node::Split { way, share, halves } = node else {
                return;
            };
            let (one, other) = split(area, *way, *share, gap);
            area = [one, other][*half];
            node = &halves[*half];
        }
        if let Some(Node::Split { way, share, .. }) = self.node_mut(path) {
            let (by, whole) = match way {
                Way::Across => (by.0, area.w - gap),
                Way::Down => (by.1, area.h - gap),
            };
            *share = (from + by as f32 / whole.max(1) as f32).clamp(LEAST, 1.0 - LEAST);
        }
    }

    fn path(&self, id: WindowId) -> Option<Path> {
        fn walk(node: &Node, id: WindowId, path: &mut Path) -> bool {
            match node {
                Node::Window(here) => *here == id,
                Node::Split { halves, .. } => (0..2).any(|half| {
                    path.push(half);
                    let found = walk(&halves[half], id, path);
                    if !found {
                        path.pop();
                    }
                    found
                }),
            }
        }
        let mut path = Path::new();
        walk(self.0.as_ref()?, id, &mut path).then_some(path)
    }

    fn node(&self, path: &[usize]) -> Option<&Node> {
        path.iter()
            .try_fold(self.0.as_ref()?, |node, half| match node {
                Node::Split { halves, .. } => halves.get(*half),
                Node::Window(_) => None,
            })
    }

    fn node_mut(&mut self, path: &[usize]) -> Option<&mut Node> {
        path.iter()
            .try_fold(self.0.as_mut()?, |node, half| match node {
                Node::Split { halves, .. } => halves.get_mut(*half),
                Node::Window(_) => None,
            })
    }
}

/// The two parts of an area. What does not divide goes to the second, which ends
/// where the area does.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn split(area: Rect, way: Way, share: f32, gap: i32) -> (Rect, Rect) {
    let part = |whole: i32| (((whole - gap) as f32 * share).round() as i32).max(1);
    match way {
        Way::Across => {
            let w = part(area.w);
            let x = w + gap;
            (
                Rect { w, ..area },
                Rect::new(area.x + x, area.y, (area.w - x).max(1), area.h),
            )
        }
        Way::Down => {
            let h = part(area.h);
            let y = h + gap;
            (
                Rect { h, ..area },
                Rect::new(area.x, area.y + y, area.w, (area.h - y).max(1)),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Edges, Rect, Side};
    use super::Tree;

    const AREA: Rect = Rect::new(0, 0, 1010, 610);

    /// A window at the left and two at the right, one over the other.
    fn three() -> Tree {
        let mut tree = Tree::default();
        tree.add(1, None, Side::Right);
        tree.add(2, Some(1), Side::Right);
        tree.add(3, Some(2), Side::Bottom);
        tree
    }

    fn at(tree: &Tree, id: u64) -> Rect {
        let rects = tree.rects(AREA, 10);
        rects
            .iter()
            .find(|(window, _)| *window == id)
            .expect("it is in")
            .1
    }

    #[test]
    fn each_window_takes_half_of_the_one_it_is_put_beside() {
        let tree = three();
        assert_eq!(tree.ids(), [1, 2, 3]);
        assert_eq!(at(&tree, 1), Rect::new(0, 0, 500, 610));
        assert_eq!(at(&tree, 2), Rect::new(510, 0, 500, 300));
        assert_eq!(at(&tree, 3), Rect::new(510, 310, 500, 300));
    }

    #[test]
    fn what_closes_leaves_its_room_to_what_it_split() {
        let mut tree = three();
        tree.remove(2);
        assert_eq!(at(&tree, 3), Rect::new(510, 0, 500, 610));
        tree.remove(1);
        assert_eq!(at(&tree, 3), AREA);
        tree.remove(3);
        assert_eq!(tree.ids(), Vec::<u64>::new());
        tree.remove(3);
    }

    #[test]
    fn two_trade_places_and_a_split_turns() {
        let mut tree = three();
        tree.swap(1, 3);
        assert_eq!(tree.ids(), [3, 2, 1]);
        tree.swap(1, 9);
        assert_eq!(tree.ids(), [3, 2, 1], "there is no such window");
        tree.turn(2);
        assert_eq!(at(&tree, 2), Rect::new(510, 0, 245, 610));
    }

    #[test]
    fn a_line_is_moved_from_either_side_of_it() {
        let mut tree = three();
        let right = Edges { x: 1, y: 0 };
        let [across, down] = tree.lines(1, right);
        let (path, share) = across.expect("there is one at its right");
        assert!(down.is_none());
        tree.move_line(&path, share, (100, 50), AREA, 10);
        assert_eq!(at(&tree, 1).w, 600);
        // From the corner between the two at the right, both lines.
        let [across, down] = tree.lines(3, Edges { x: -1, y: -1 });
        let (path, share) = down.expect("it is under the other");
        tree.move_line(&path, share, (0, -60), AREA, 10);
        assert_eq!(at(&tree, 3).h, 360);
        assert!(across.is_some());
        assert!(
            tree.lines(1, Edges { x: -1, y: 0 })[0].is_none(),
            "that side is the end of the screen"
        );
        // It leaves something of each.
        let (path, share) = tree.lines(1, right)[0].take().expect("the same");
        tree.move_line(&path, share, (9000, 0), AREA, 10);
        assert_eq!(at(&tree, 2).w, 100);
    }

    #[test]
    fn all_are_made_as_wide_as_the_next() {
        let mut tree = Tree::default();
        for id in 1..=4 {
            tree.add(id, None, Side::Right);
        }
        tree.even();
        let widths: Vec<i32> = tree.rects(AREA, 10).iter().map(|(_, r)| r.w).collect();
        assert!(
            widths.iter().all(|w| (w - 245).abs() <= 5),
            "they are {widths:?}"
        );
    }
}

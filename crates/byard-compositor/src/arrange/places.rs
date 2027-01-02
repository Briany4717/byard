//! Places that are worked out at once for many windows: a part of the screen by its
//! name, all the windows apart from each other, and the ones that wait at a side.

use super::{Rect, Side};

/// A part of the screen, in twelfths of it, since those make halves, thirds and
/// quarters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    /// Where it begins.
    pub x: u8,
    /// Where its top is.
    pub y: u8,
    /// How wide it is.
    pub w: u8,
    /// How high it is.
    pub h: u8,
}

/// The parts a person can ask for, by the name byld gives them.
const PARTS: [(&str, Part); 14] = [
    ("left", part(0, 0, 6, 12)),
    ("right", part(6, 0, 6, 12)),
    ("top", part(0, 0, 12, 6)),
    ("bottom", part(0, 6, 12, 6)),
    ("top_left", part(0, 0, 6, 6)),
    ("top_right", part(6, 0, 6, 6)),
    ("bottom_left", part(0, 6, 6, 6)),
    ("bottom_right", part(6, 6, 6, 6)),
    ("first_third", part(0, 0, 4, 12)),
    ("middle_third", part(4, 0, 4, 12)),
    ("last_third", part(8, 0, 4, 12)),
    ("first_two_thirds", part(0, 0, 8, 12)),
    ("last_two_thirds", part(4, 0, 8, 12)),
    ("middle", part(2, 1, 8, 10)),
];

const fn part(x: u8, y: u8, w: u8, h: u8) -> Part {
    Part { x, y, w, h }
}

impl Part {
    /// The part with a name.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        PARTS
            .iter()
            .find(|(is, _)| *is == name)
            .map(|(_, part)| *part)
    }

    /// The name of this part.
    #[must_use]
    pub fn name(self) -> &'static str {
        PARTS
            .iter()
            .find(|(_, part)| *part == self)
            .map_or("", |(name, _)| *name)
    }

    /// Where it is in `room`, with `gap` round it and between it and the next.
    #[must_use]
    pub fn of(self, room: Rect, gap: i32) -> Rect {
        let along = |from: i32, size: i32, at: u8, span: u8| {
            // Two parts that meet leave one gap between them, as the sides do.
            let line = |at: i32| from + gap + (size - gap) * at / 12;
            let (begin, end) = (line(i32::from(at)), line(i32::from(at) + i32::from(span)));
            (begin, (end - gap - begin).max(1))
        };
        let (x, w) = along(room.x, room.w, self.x, self.w);
        let (y, h) = along(room.y, room.h, self.y, self.h);
        Rect::new(x, y, w, h)
    }
}

/// Where a window is shown smaller than it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Small {
    /// Its left side.
    pub x: i32,
    /// Its top, with its bar.
    pub y: i32,
    /// How large it is, of its own size.
    pub zoom: f64,
}

/// Puts windows apart from each other in `area`, as large as they fit and near where
/// they were. A window is its whole frame, and comes out in the order it came in.
#[must_use]
pub fn spread(frames: &[Rect], area: Rect, gap: i32) -> Vec<Small> {
    let count = frames.len();
    let best = (1..=count)
        .map(|rows| {
            let rows = in_rows(frames, rows);
            let zoom = zoom_of(frames, &rows, area, gap);
            (rows, zoom)
        })
        .max_by(|one, other| one.1.total_cmp(&other.1));
    let mut small = vec![
        Small {
            x: area.x,
            y: area.y,
            zoom: 1.0
        };
        count
    ];
    let Some((rows, zoom)) = best else {
        return small;
    };
    let height = |row: &[usize]| row.iter().map(|i| frames[*i].h).max().unwrap_or(0);
    let all: i32 = rows.iter().map(|row| scaled(height(row), zoom)).sum();
    let gaps = gap * i32::try_from(rows.len() - 1).unwrap_or(0);
    let mut y = area.y + (area.h - all - gaps) / 2;
    for row in &rows {
        let tall = scaled(height(row), zoom);
        let wide: i32 = row.iter().map(|i| scaled(frames[*i].w, zoom)).sum();
        let gaps = gap * i32::try_from(row.len() - 1).unwrap_or(0);
        let mut x = area.x + (area.w - wide - gaps) / 2;
        for i in row {
            small[*i] = Small {
                x,
                y: y + (tall - scaled(frames[*i].h, zoom)) / 2,
                zoom,
            };
            x += scaled(frames[*i].w, zoom) + gap;
        }
        y += tall + gap;
    }
    small
}

/// The windows in so many rows, by where the middle of each is.
fn in_rows(frames: &[Rect], rows: usize) -> Vec<Vec<usize>> {
    let middle = |i: &usize| {
        let r = frames[*i];
        (r.x + r.w / 2, r.y + r.h / 2)
    };
    let mut order: Vec<usize> = (0..frames.len()).collect();
    order.sort_by_key(|i| middle(i).1);
    let each = order.len().div_ceil(rows);
    order
        .chunks(each.max(1))
        .map(|row| {
            let mut row = row.to_vec();
            row.sort_by_key(|i| middle(i).0);
            row
        })
        .collect()
}

/// How large windows in rows can be and fit, never larger than they are.
fn zoom_of(frames: &[Rect], rows: &[Vec<usize>], area: Rect, gap: i32) -> f64 {
    let room = |whole: i32, count: usize| {
        f64::from((whole - gap * i32::try_from(count.saturating_sub(1)).unwrap_or(0)).max(1))
    };
    let high: i32 = rows
        .iter()
        .map(|row| row.iter().map(|i| frames[*i].h).max().unwrap_or(1))
        .sum();
    rows.iter()
        .map(|row| {
            let wide: i32 = row.iter().map(|i| frames[*i].w).sum();
            room(area.w, row.len()) / f64::from(wide.max(1))
        })
        .fold(room(area.h, rows.len()) / f64::from(high.max(1)), f64::min)
        .min(1.0)
}

/// Where the groups that wait at a side of the screen are: one over the other, each
/// with its windows a little apart. There are as many as fit, and the rest are not
/// seen.
#[must_use]
pub fn strip(groups: &[Vec<Rect>], area: Rect, side: Side, gap: i32) -> Vec<Vec<Option<Small>>> {
    /// How high the place of each group is, for how wide it is.
    const SHAPE: f64 = 0.68;
    /// How far the windows of a group are from each other.
    const APART: i32 = 8;

    let cell = (area.w, scaled(area.w, SHAPE));
    let fit = usize::try_from((area.h + gap) / (cell.1 + gap)).unwrap_or(0);
    let shown = groups.len().min(fit);
    let count = i32::try_from(shown).unwrap_or(0);
    let top = area.y + (area.h - count * (cell.1 + gap) + gap) / 2;
    groups
        .iter()
        .enumerate()
        .map(|(at, group)| {
            if at >= shown {
                return vec![None; group.len()];
            }
            let y = top + i32::try_from(at).unwrap_or(0) * (cell.1 + gap);
            let more = i32::try_from(group.len().min(3)).unwrap_or(1) - 1;
            let room = (cell.0 - more * APART, cell.1 - more * APART);
            group
                .iter()
                .enumerate()
                .map(|(i, frame)| {
                    let zoom = (f64::from(room.0) / f64::from(frame.w.max(1)))
                        .min(f64::from(room.1) / f64::from(frame.h.max(1)));
                    let (w, h) = (scaled(frame.w, zoom), scaled(frame.h, zoom));
                    // The last is the one in front, and the ones behind look out.
                    let off = (more - i32::try_from(i).unwrap_or(0)).max(0) * APART;
                    let x = match side {
                        Side::Right => area.x + area.w - w - off,
                        _ => area.x + off,
                    };
                    let y = y + (cell.1 - h) / 2 - off / 2;
                    Some(Small { x, y, zoom })
                })
                .collect()
        })
        .collect()
}

#[allow(clippy::cast_possible_truncation)]
fn scaled(size: i32, zoom: f64) -> i32 {
    (f64::from(size) * zoom).round() as i32
}

#[cfg(test)]
mod tests {
    use super::{PARTS, Part, Rect, Side, scaled, spread, strip};

    const ROOM: Rect = Rect::new(100, 0, 1210, 610);

    #[test]
    fn two_halves_leave_one_gap_between_them_and_one_at_each_side() {
        let [left, right] =
            ["left", "right"].map(|name| Part::named(name).expect("a part").of(ROOM, 10));
        assert_eq!(left, Rect::new(110, 10, 590, 590));
        assert_eq!(right, Rect::new(710, 10, 590, 590));
        let whole = Part::named("first_two_thirds")
            .expect("a part")
            .of(ROOM, 10);
        let last = Part::named("last_third").expect("a part").of(ROOM, 10);
        assert_eq!(whole.x + whole.w + 10, last.x);
        assert_eq!(Part::named("corner"), None);
    }

    #[test]
    fn every_part_is_called_what_it_is_asked_by() {
        for (name, part) in PARTS {
            assert_eq!(part.name(), name);
            assert!(part.x + part.w <= 12 && part.y + part.h <= 12);
        }
    }

    fn seen(frame: Rect, small: super::Small) -> Rect {
        Rect::new(
            small.x,
            small.y,
            scaled(frame.w, small.zoom),
            scaled(frame.h, small.zoom),
        )
    }

    fn meet(one: Rect, other: Rect) -> bool {
        one.x < other.x + other.w
            && other.x < one.x + one.w
            && one.y < other.y + other.h
            && other.y < one.y + one.h
    }

    #[test]
    fn windows_that_cover_each_other_are_put_apart_inside_of_the_screen() {
        for count in 1..=12 {
            let frames: Vec<Rect> = (0..count)
                .map(|i| Rect::new(100 + i * 40, 30 + i * 30, 700 - i * 20, 400 + i * 10))
                .collect();
            let places: Vec<Rect> = spread(&frames, ROOM, 20)
                .into_iter()
                .zip(&frames)
                .map(|(small, frame)| seen(*frame, small))
                .collect();
            for (i, one) in places.iter().enumerate() {
                assert!(
                    one.x >= ROOM.x - 1 && one.x + one.w <= ROOM.x + ROOM.w + 1,
                    "{one:?} of {count}"
                );
                assert!(one.y >= ROOM.y - 1 && one.y + one.h <= ROOM.y + ROOM.h + 1);
                assert!(places[i + 1..].iter().all(|other| !meet(*one, *other)));
            }
        }
        assert_eq!(spread(&[], ROOM, 20), []);
    }

    #[test]
    fn a_window_alone_is_never_made_larger() {
        let one = spread(&[Rect::new(0, 0, 200, 100)], ROOM, 20);
        assert!((one[0].zoom - 1.0).abs() < f64::EPSILON);
        assert_eq!((one[0].x, one[0].y), (605, 255));
    }

    #[test]
    fn what_waits_is_in_a_column_and_what_does_not_fit_is_not_seen() {
        let area = Rect::new(10, 0, 150, 340);
        let groups = vec![vec![Rect::new(0, 0, 1500, 1020)]; 4];
        let places = strip(&groups, area, Side::Left, 10);
        let [first, second, third, last] = &places[..] else {
            panic!("there is a place for each")
        };
        let first = first[0].expect("it fits");
        assert!((first.zoom - 0.1).abs() < 1e-9);
        assert_eq!((first.x, first.y), (10, 7));
        assert_eq!(second[0].map(|s| s.y), Some(119));
        assert!(third[0].is_some());
        assert_eq!(last[0], None);
        // At the other side they are against it, and the one behind looks out.
        let two = vec![vec![Rect::new(0, 0, 300, 300); 2]];
        let places = strip(&two, area, Side::Right, 10);
        let [Some(behind), Some(front)] = places[0][..] else {
            panic!("both are seen")
        };
        assert!(behind.x < front.x);
        assert_eq!(front.x + scaled(300, front.zoom), 160);
    }
}

//! Pictures in memory that a program shares, copied a part at a time.

// The memory is the program's, which may write to it at any moment: it is read
// through a pointer, since a reference would promise that nobody does.
#![allow(unsafe_code)]

use smithay::utils::{Buffer as BufferCoords, Rectangle};
use smithay::wayland::shm::BufferData;

/// A part of a picture: its corner, its width and its height, in pixels.
pub(crate) type Part = (u32, u32, u32, u32);

/// The parts of a picture to write for what changed: each rectangle inside of it,
/// or the one around all when there are so many that going one by one is slower.
pub(crate) fn parts(changed: &[Rectangle<i32, BufferCoords>], (w, h): (u32, u32)) -> Vec<Part> {
    const MANY: usize = 16;

    let side = |v: i32, most: u32| u32::try_from(v.max(0)).unwrap_or(0).min(most);
    let mut parts: Vec<[u32; 4]> = changed
        .iter()
        .map(|r| {
            let [x, y] = [side(r.loc.x, w), side(r.loc.y, h)];
            let right = side(r.loc.x.saturating_add(r.size.w), w);
            let bottom = side(r.loc.y.saturating_add(r.size.h), h);
            [x, y, right, bottom]
        })
        .filter(|[x, y, right, bottom]| right > x && bottom > y)
        .collect();
    if parts.len() > MANY {
        let around = parts.iter().fold([w, h, 0, 0], |a, p| {
            [
                a[0].min(p[0]),
                a[1].min(p[1]),
                a[2].max(p[2]),
                a[3].max(p[3]),
            ]
        });
        parts = vec![around];
    }
    parts
        .into_iter()
        .map(|[x, y, right, bottom]| (x, y, right - x, bottom - y))
        .collect()
}

/// The pixels of a part of a picture in shared memory, one row after another with
/// nothing between them. None when the memory is smaller than the program said.
pub(crate) fn copy_part(
    start: *const u8,
    len: usize,
    data: &BufferData,
    (x, y, w, h): Part,
) -> Option<Vec<u8>> {
    const PIXEL: usize = 4;

    let (x, y, w, h) = (x as usize, y as usize, w as usize, h as usize);
    let offset = usize::try_from(data.offset).ok()?;
    let stride = usize::try_from(data.stride).ok()?;
    let row = w * PIXEL;
    let first = offset + y * stride + x * PIXEL;
    let end = first + h.checked_sub(1)? * stride + row;
    if end > len || (x + w) * PIXEL > stride {
        return None;
    }
    let mut pixels = Vec::<u8>::with_capacity(row * h);
    for line in 0..h {
        // SAFETY: `first + line * stride + row` is at most `end`, which is in the
        // `len` bytes at `start` that the pool lends for this call. They are read
        // as bytes, for which there is no wrong value, and copied as a whole:
        // no reference is made to memory the program could write to meanwhile.
        unsafe {
            std::ptr::copy_nonoverlapping(
                start.add(first + line * stride),
                pixels.as_mut_ptr().add(line * row),
                row,
            );
        }
    }
    // SAFETY: the loop wrote `h` rows of `row` bytes, which is the capacity.
    unsafe { pixels.set_len(row * h) };
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::{copy_part, parts};
    use smithay::reexports::wayland_server::protocol::wl_shm::Format;
    use smithay::utils::Rectangle;
    use smithay::wayland::shm::BufferData;

    fn changed(rects: &[[i32; 4]]) -> Vec<Rectangle<i32, smithay::utils::Buffer>> {
        rects
            .iter()
            .map(|[x, y, w, h]| Rectangle::new((*x, *y).into(), (*w, *h).into()))
            .collect()
    }

    #[test]
    fn only_what_is_in_the_picture_is_written() {
        assert_eq!(
            parts(
                &changed(&[[-5, 2, 10, 4], [90, 90, 50, 50], [200, 0, 5, 5]]),
                (100, 100)
            ),
            [(0, 2, 5, 4), (90, 90, 10, 10)]
        );
        // A program that says all of it changed does so with the largest number.
        assert_eq!(
            parts(&changed(&[[0, 0, i32::MAX, i32::MAX]]), (100, 50)),
            [(0, 0, 100, 50)]
        );
        assert_eq!(parts(&[], (100, 50)), []);
    }

    #[test]
    fn many_small_parts_are_written_as_the_one_around_them() {
        let dots: Vec<[i32; 4]> = (0..30).map(|i| [10 + i * 2, 20, 1, 3]).collect();
        assert_eq!(parts(&changed(&dots), (100, 100)), [(10, 20, 59, 3)]);
    }

    #[test]
    fn a_part_is_copied_from_its_rows_and_nothing_past_the_memory() {
        // Three pixels a row and one of padding, after eight bytes of another.
        let memory: Vec<u8> = (0..8 + 4 * 16).collect();
        let data = BufferData {
            offset: 8,
            width: 3,
            height: 4,
            stride: 16,
            format: Format::Argb8888,
        };
        let copy = |part| copy_part(memory.as_ptr(), memory.len(), &data, part);
        assert_eq!(
            copy((1, 2, 2, 2)),
            Some((44..52).chain(60..68).collect::<Vec<u8>>())
        );
        assert_eq!(copy((0, 2, 3, 3)), None, "there is no fifth row");
        assert_eq!(copy((2, 0, 3, 1)), None, "it would read the next row");
        assert_eq!(copy((0, 0, 3, 0)), None);
    }
}

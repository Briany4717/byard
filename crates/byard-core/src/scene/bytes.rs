//! Numbers, texts and records, one after another.

use bytemuck::Pod;

use super::Refused;
use crate::frame::{Gradient, GradientKind, Rect, Stops};

type Read<T> = Result<T, Refused>;

/// No coordinate, size or blur of a drawing is past this.
const MAX_NUMBER: f32 = 1.0e7;

/// Bytes being written.
#[derive(Debug, Default)]
pub(super) struct Out(pub Vec<u8>);

impl Out {
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }

    pub fn pod<T: Pod>(&mut self, v: &T) {
        self.0.extend_from_slice(bytemuck::bytes_of(v));
    }

    pub fn count(&mut self, v: usize) {
        self.pod(&u32::try_from(v).unwrap_or(u32::MAX));
    }

    pub fn blob(&mut self, v: &[u8]) {
        self.count(v.len());
        self.0.extend_from_slice(v);
    }

    pub fn rect(&mut self, r: Rect) {
        self.pod(&[r.x, r.y, r.width, r.height]);
    }

    pub fn gradient(&mut self, gradient: Option<&Gradient>) {
        let Some(g) = gradient else {
            return self.u8(0);
        };
        self.u8(match g.kind {
            GradientKind::Linear => 1,
            GradientKind::Radial => 2,
            GradientKind::Conic => 3,
        });
        self.pod(&[g.angle, g.center[0], g.center[1], g.radius, g.offset]);
        self.pod(&g.stops);
    }
}

/// Bytes being read.
pub(super) struct In<'a>(pub &'a [u8]);

impl<'a> In<'a> {
    pub fn take(&mut self, n: usize) -> Read<&'a [u8]> {
        let (head, rest) = self
            .0
            .split_at_checked(n)
            .ok_or(Refused("it ends too early"))?;
        self.0 = rest;
        Ok(head)
    }

    pub fn u8(&mut self) -> Read<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn pod<T: Pod>(&mut self) -> Read<T> {
        Ok(bytemuck::pod_read_unaligned(self.take(size_of::<T>())?))
    }

    /// How many things follow, each of at least `size` bytes: never more than
    /// could be in what is left, so a count asks for no memory by itself.
    pub fn count(&mut self, size: usize) -> Read<usize> {
        let n = self.pod::<u32>()? as usize;
        if n > self.0.len() / size.max(1) {
            return Err(Refused("a count larger than what there is"));
        }
        Ok(n)
    }

    pub fn blob(&mut self) -> Read<&'a [u8]> {
        let n = self.count(1)?;
        self.take(n)
    }

    pub fn text(&mut self) -> Read<&'a str> {
        std::str::from_utf8(self.blob()?).map_err(|_| Refused("text that is not UTF-8"))
    }

    pub fn many<T: Pod>(&mut self) -> Read<Vec<T>> {
        let records = self.blob()?.chunks_exact(size_of::<T>());
        if !records.remainder().is_empty() {
            return Err(Refused("half a record"));
        }
        Ok(records.map(bytemuck::pod_read_unaligned).collect())
    }

    /// A `T` of numbers that a drawing can have.
    pub fn numbers<T: Pod>(&mut self) -> Read<T> {
        let v: T = self.pod()?;
        sane(bytemuck::cast_slice(std::slice::from_ref(&v)))?;
        Ok(v)
    }

    pub fn rect(&mut self) -> Read<Rect> {
        let [x, y, width, height] = self.numbers()?;
        Ok(Rect::new(x, y, width, height))
    }

    pub fn gradient(&mut self) -> Read<Option<Gradient>> {
        let kind = match self.u8()? {
            0 => return Ok(None),
            1 => GradientKind::Linear,
            2 => GradientKind::Radial,
            3 => GradientKind::Conic,
            _ => return Err(Refused("an unknown gradient")),
        };
        let [angle, x, y, radius, offset] = self.numbers()?;
        let stops: Stops = self.pod()?;
        Ok(Some(Gradient {
            kind,
            angle,
            center: [x, y],
            radius,
            stops,
            offset,
        }))
    }
}

/// Refuses a number that no drawing has: one that is not finite is in no range
/// either.
pub(super) fn sane(numbers: &[f32]) -> Read<()> {
    let fine = |v: &f32| (-MAX_NUMBER..=MAX_NUMBER).contains(v);
    if numbers.iter().all(fine) {
        Ok(())
    } else {
        Err(Refused("a number that no drawing has"))
    }
}

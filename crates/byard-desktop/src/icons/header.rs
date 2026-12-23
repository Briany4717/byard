//! Check an incoming picture before allocating or indexing its rows.
pub fn row(width: u32, height: u32, stride: usize, step: usize, len: usize) -> Option<usize> {
    if !(1..=1024).contains(&width) || !(1..=1024).contains(&height) || !matches!(step, 3 | 4) {
        return None;
    }
    let row = width as usize * step;
    if stride < row || stride > 4096 {
        return None;
    }
    // Senders may omit the padding at the end of the final line.
    let last = stride * (height as usize - 1);
    (len == last + row || len == last + stride).then_some(row)
}

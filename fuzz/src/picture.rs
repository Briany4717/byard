//! Compare the picture header reader with the length calculated in wide
//! arithmetic. No allocation, even for inputs describing gigabytes of pixels.
pub fn picture(bytes: &[u8]) {
    let Some(bytes) = bytes.first_chunk::<17>() else {
        return;
    };
    let number =
        |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    let (w, h, stride, len, step) = (number(0), number(4), number(8), number(12), bytes[16]);
    let row = u64::from(w) * u64::from(step);
    let padded = u64::from(h) * u64::from(stride);
    let fits = (1..=1024).contains(&w)
        && (1..=1024).contains(&h)
        && matches!(step, 3 | 4)
        && (row..=4096).contains(&u64::from(stride))
        && (padded == u64::from(len) || padded - u64::from(stride) + row == u64::from(len));
    let read = super::header::row(w, h, stride as usize, usize::from(step), len as usize);
    assert_eq!(read.map(|r| r as u64), fits.then_some(row));
}

/// This frame's shape-record pool where shaders cannot read a buffer (WebGL2):
/// 64 records to a row, five texels to a record. Both numbers are
/// `canvas_records.rs`'s.
@group(1) @binding(0) var shape_records: texture_2d<f32>;

fn shape_record(index: u32) -> ShapeRecord {
    let x = i32(index % 64u) * 5;
    let y = i32(index / 64u);
    return ShapeRecord(
        textureLoad(shape_records, vec2<i32>(x, y), 0),
        textureLoad(shape_records, vec2<i32>(x + 1, y), 0),
        textureLoad(shape_records, vec2<i32>(x + 2, y), 0),
        textureLoad(shape_records, vec2<i32>(x + 3, y), 0),
        textureLoad(shape_records, vec2<i32>(x + 4, y), 0),
    );
}

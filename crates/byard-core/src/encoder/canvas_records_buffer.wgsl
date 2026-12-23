/// This frame's shape-record pool, bound whole at offset zero, a group's
/// `first_member` is an index into it.
@group(1) @binding(0) var<storage, read> shape_records: array<ShapeRecord>;

fn shape_record(index: u32) -> ShapeRecord {
    return shape_records[index];
}

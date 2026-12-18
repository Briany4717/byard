/// The input stays fixed while a signal changes which records reach the sort.
pub(super) fn pipeline(payload: usize) -> String {
    format!(
        r#"View Main() {{
    var n = 0
    let rows = (0..2000).map(i => {{ id: i, rank: 2000 - i, payload: "{}" }})
    let ids = rows.filter(r => r.id % 10 == n).map(r => r.rank).sort()
    let ordered = rows.filter(r => r.id % 10 == n).sortBy(r => r.rank)
    Text("{{ids.len}} {{ids[0]}} {{ordered[0].id}}")
}}"#,
        "x".repeat(payload)
    )
}

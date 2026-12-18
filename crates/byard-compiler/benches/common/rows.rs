//! Repeated components with static layout and a reactive label.
pub fn rows(payload: usize, windowed: bool) -> String {
    let list = if windowed {
        r"ScrollView #[height: 800, windowed: true, row_height: 20] {
            Column { for row in rows { Cell(row.label) } }
        }"
    } else {
        "Column { for row in rows key row.id { Cell(row.label) } }"
    };
    format!(
        r#"
View Cell(label: Str) {{
    Row #[height: 20] {{
        Text(label)
        Text("details")
    }}
}}
View Main() {{
    let rows = (0..1000).map(i => {{ id: i, label: "row {{i}}", payload: "{}" }})
    {list}
}}
"#,
        "x".repeat(payload)
    )
}

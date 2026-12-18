use std::fmt::Write as _;

/// A program with `views` views, all drawn by `Main`.
pub(super) fn program(views: usize) -> String {
    let mut s = String::from(
        r#"enum Status { open, done, late }

type Item = { id: Int, name: Str, qty: Int, status: Status }

fn label(s: Status) -> Str => match s {
    .open => "open"
    .done => "done"
    .late => "late"
}

fn weight(item: Item) -> Int => item.status == Status.late ? item.qty * 2 : item.qty
"#,
    );
    for v in 0..views {
        let _ = write!(
            s,
            r#"
View Panel{v}(title: Str, start: Int = {v}) {{
    var count = start
    var open = true
    let items: List<Item> = [
        {{ id: 1, name: "a{v}", qty: 3, status: Status.open }},
        {{ id: 2, name: "b{v}", qty: 5, status: Status.late }},
        {{ id: 3, name: "c{v}", qty: 8, status: Status.done }},
    ]
    let prices: Map<Str, Int> = ["a{v}": 10, "b{v}": 20, "c{v}": 30]
    let total = items.map(i => weight(i)).reduce(0, (a, n) => a + n)
    let late = items.filter(i => i.status == Status.late).len
    Column #[gap: 4, p: 8] {{
        Text("{{title}}: {{count}} of {{total}}, {{late}} late") #[size: 14]
        when open {{
            for item in items {{
                Row #[gap: 2] {{
                    Text("{{item.name}} {{label(item.status)}} {{prices[item.name] ?? 0}}")
                    Text("{{item.qty * count}}")
                }}
            }}
        }} else {{
            Text("closed")
        }}
        Button("more") => {{ count++ }}
    }}
}}
"#
        );
    }
    s.push_str("\nView Main() {\n    Column {\n");
    for v in 0..views {
        let _ = writeln!(s, "        Panel{v}(\"panel {v}\")");
    }
    s.push_str("    }\n}\n");
    s
}

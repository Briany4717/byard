//! Emit platform-independent state and a shared visitor for both targets.
use super::Lower;
use std::fmt::Write as _;

pub(super) const SCHEMA: u32 = 3;

pub(super) fn emit(lower: &Lower<'_>, window: bool) -> String {
    let model = &lower.model;
    let mut out = format!(
        "/// Native interface version.\npub const SCHEMA: u32 = {SCHEMA};\n/// Byld edition.\npub const EDITION: &str = {:?};\n",
        lower.edition()
    );
    out.push_str(
        r"
/// One row of the compiled view.
pub enum Node<'a> {
    /// A noninteractive label.
    Text {
        /// Formatted during the visit.
        label: std::fmt::Arguments<'a>,
        /// Loop site and key for repeated rows.
        row: Option<(usize, &'a str)>,
    },
    /// A tappable row.
    Button {
        /// Formatted during the visit.
        label: std::fmt::Arguments<'a>,
        /// Identifier passed to the tap handler.
        action: usize,
    },
}
/// Result of an action.
pub struct Update {
    /// Whether state changed.
    pub changed: bool,
    /// Source byte range of an overflowing assignment.
    pub overflow: Option<std::ops::Range<u32>>,
}
/// Text that borrows literals and owns computed strings.
#[allow(dead_code)]
pub type Str = std::borrow::Cow<'static, str>;
type Style = (Option<f32>, Option<f32>, Option<f32>, Option<[f32; 4]>);
",
    );
    out.extend(model.statics.iter().map(String::as_str));
    out.push_str(&lower.expressions.functions());
    let _ = writeln!(
        out,
        "/// State for one mounted application.\npub struct View {{ state: [i64; {}],",
        model.integers.len()
    );
    for (name, ty, _) in &model.fields {
        let _ = writeln!(out, "{name}: {ty},");
    }
    out.push_str("}\n#[allow(unused_parens,clippy::derivable_impls)]\nimpl Default for View { fn default() -> Self { Self { state: [");
    out.push_str(&model.integers.join(","));
    out.push_str("],");
    for (name, _, init) in &model.fields {
        let _ = writeln!(out, "{name}: {init},");
    }
    out.push_str(
        r"}
}}
#[allow(unused_parens)]
impl View {
    /// Integer slots in mount order.
    #[must_use]
    pub fn state(&self) -> &[i64] { &self.state }
    /// Visit visible nodes in source order.
    pub fn visit(&self, mut send: impl FnMut(Node<'_>)) {
        self.walk(|node, _, _| send(node));
    }
    // Preserve the exact round-trip representation of computed color channels.
    #[allow(unused_mut,unused_variables,clippy::unreadable_literal)]
    fn walk(&self, mut send: impl FnMut(Node<'_>, Style, (u16,u16,f32))) {
",
    );
    out.push_str(&model.visit);
    out.push_str("}\n");
    out.push_str(&model.methods);
    out.push_str(
        r"
    /// Apply a button action, returning None for an unknown ID.
    #[allow(unused_mut)]
    pub fn tap(&mut self, action: usize) -> Option<Update> {
",
    );
    if model.actions.is_empty() {
        out.push_str("let _ = action; None\n");
    } else {
        out.push_str("let mut update=Update { changed:false, overflow:None }; match action {\n");
        for (id, code) in model.actions.iter().enumerate() {
            let _ = writeln!(out, "{id} => {{ {code} }}");
        }
        out.push_str("_=>return None, } Some(update)\n");
    }
    out.push_str("}\n}\n");
    if window {
        out.push_str("impl byard_platform::aot::View for View {\nfn draw(&self,column:&mut byard_platform::aot::Column<'_>) {\n");
        if let Some((pad, gap)) = model.layout {
            let _ = writeln!(out, "column.layout({pad:?},{gap:?});");
        }
        out.push_str(
            r#"
        self.walk(|node, (width,height,size,color), (index,count,gap)| {
            column.cell(index,count,gap);
            column.style(width,height,size,color);
            match node {
                Node::Text { label, .. } => column.text(label),
                Node::Button { label, action } => column.button(label, action),
            }
        });
    }

    fn activate(&mut self, action: usize) -> Option<std::ops::Range<u32>> {
        self.tap(action).and_then(|update| update.overflow)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    byard_platform::aot::run("Byard", 480, 360, View::default())?;
    Ok(())
}
"#,
        );
    }
    out
}

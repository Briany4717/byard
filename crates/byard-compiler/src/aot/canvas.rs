//! Native body paths. Each visit borrows a fixed array of evaluated segments.
use super::{Bindings, ElementNode, Failure, Kind, Lower, Member, VectorSource, layout};
use crate::interp::intrinsics::path_command_params;
use crate::parser::ast::{AttrKind, BinOp, Expr, StrPart};
use std::fmt::Write as _;

impl<'a> Lower<'a> {
    pub(super) fn canvas(
        &mut self,
        el: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        let size = canvas_size(el);
        self.draw_members(&el.children, env, size)
    }

    pub(super) fn clip_mask(
        &mut self,
        path: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        let mut even_odd = false;
        for arg in &path.content {
            match arg.name.as_ref().map(crate::symbol::Symbol::as_str) {
                Some("winding") => {
                    even_odd = match layout::token(&arg.value) {
                        Some("even_odd") => true,
                        Some("non_zero") => false,
                        _ => return Err((arg.value.span(), "expected a path winding")),
                    }
                }
                _ => return Err((arg.span, "unsupported native clip mask argument")),
            }
        }
        let commands = if path
            .children
            .iter()
            .all(|member| matches!(member, Member::Element(_)))
        {
            format!("[{}]", self.path_segments(path, env)?)
        } else {
            let mut body = String::new();
            self.push_path_members(&path.children, env, &mut body)?;
            format!("{{ let mut _segs = Vec::new(); {body} _segs }}")
        };
        let _ = writeln!(
            self.scopes[self.cur_scope].visit_body,
            "send(Node::ClipMask {{ commands: &{commands}, even_odd: {even_odd} }});"
        );
        Ok(())
    }

    fn draw_members(
        &mut self,
        children: &'a [Member],
        env: &Bindings<'a>,
        size: Option<(f32, f32)>,
    ) -> Result<(), Failure> {
        for child in children {
            match child {
                Member::Element(shape) => self.draw_shape(shape, env, size)?,
                Member::When {
                    binding: None,
                    cond,
                    then,
                    els,
                    ..
                } => {
                    let test = self.expressions.compile_in(cond, &env.values, None)?;
                    if test.kind != Kind::Bool || test.optional {
                        return Err((cond.span(), "expected a canvas condition"));
                    }
                    let _ = writeln!(
                        self.scopes[self.cur_scope].visit_body,
                        "if {} {{",
                        self.expressions.code(test)
                    );
                    self.draw_members(then, env, size)?;
                    if let Some(other) = els {
                        self.scopes[self.cur_scope]
                            .visit_body
                            .push_str("} else {\n");
                        self.draw_members(other, env, size)?;
                    }
                    self.scopes[self.cur_scope].visit_body.push_str("}\n");
                }
                Member::For {
                    var,
                    index: None,
                    key: None,
                    iter:
                        Expr::Binary {
                            op: BinOp::Range,
                            lhs,
                            rhs,
                            span,
                        },
                    body,
                    ..
                } => {
                    let (Expr::IntLit(start, _), Expr::IntLit(end, _)) = (&**lhs, &**rhs) else {
                        return Err((*span, "expected a literal canvas range"));
                    };
                    if end.saturating_sub(*start) > 4096 {
                        return Err((*span, "canvas range too large"));
                    }
                    let local = format!("_shape{}", self.passive_tmp);
                    self.passive_tmp += 1;
                    let _ = writeln!(
                        self.scopes[self.cur_scope].visit_body,
                        "for {local} in {start}i64..{end}i64 {{"
                    );
                    let mut nested = env.child();
                    nested
                        .values
                        .insert(var, self.expressions.value(Kind::Int, local));
                    self.draw_members(body, &nested, size)?;
                    self.scopes[self.cur_scope].visit_body.push_str("}\n");
                }
                Member::For {
                    var,
                    index,
                    key: None,
                    iter,
                    body,
                    ..
                } => {
                    let list = self.expressions.compile_in(iter, &env.values, None)?;
                    let Kind::List(elem) = list.kind else {
                        return Err((iter.span(), "expected a canvas list"));
                    };
                    if list.optional || elem.optional {
                        return Err((iter.span(), "expected a list of present canvas items"));
                    }
                    let tmp = self.passive_tmp;
                    self.passive_tmp += 1;
                    let mut nested = env.child();
                    let elem_k = self.expressions.elem_to_kind(elem);
                    nested.values.insert(
                        var,
                        self.expressions.place(elem_k, format!("(*_draw{tmp})")),
                    );
                    if let Some(index) = index {
                        nested.values.insert(
                            index,
                            self.expressions
                                .value(Kind::Int, format!("(_di{tmp} as i64)")),
                        );
                    }
                    let _ = writeln!(
                        self.scopes[self.cur_scope].visit_body,
                        "for (_di{tmp},_draw{tmp}) in ({}).iter().enumerate() {{",
                        self.expressions.code(list)
                    );
                    self.draw_members(body, &nested, size)?;
                    self.scopes[self.cur_scope].visit_body.push_str("}\n");
                }
                _ => {
                    return Err((
                        super::member_span(child),
                        "unsupported native canvas member",
                    ));
                }
            }
        }
        Ok(())
    }

    fn draw_shape(
        &mut self,
        path: &'a ElementNode,
        env: &Bindings<'a>,
        size: Option<(f32, f32)>,
    ) -> Result<(), Failure> {
        let name = path.name.as_str();
        if name == "text" {
            return self.draw_text(path, env);
        }
        if name == "path" && path.children.is_empty() && plain(path) {
            return self.draw_svg_path(path, env, size);
        }
        if !plain(path) || (name == "path") == path.children.is_empty() {
            return Err((path.span, "expected a native shape or a body path"));
        }
        let (variant, keys): (&str, &[&str]) = match name {
            "path" => ("", &[]),
            "circle" | "arc" => ("Arc", &["cx", "cy", "r", "start", "sweep"]),
            "line" => ("Line", &["x1", "y1", "x2", "y2"]),
            "rect" => ("Rect", &["x", "y", "w", "h", "radius", "smooth"]),
            "ngon" => (
                "Ngon",
                &["cx", "cy", "r", "corner", "inner", "rotate", "n", "notch"],
            ),
            "bezier" => (
                "Bezier",
                &["x1", "y1", "cx1", "cy1", "cx2", "cy2", "x2", "y2"],
            ),
            _ => return Err((path.span, "unsupported native canvas shape")),
        };
        let mut coords: Vec<_> = keys
            .iter()
            .map(|k| {
                String::from(match *k {
                    "inner" => "1.0",
                    "sweep" => "360.0",
                    "n" => "3.0",
                    _ => "0.0",
                })
            })
            .collect();
        let mut dash = String::from("[0.0;2]");
        let mut dash_offset = String::from("0.0");
        let mut halo = String::from("0.0");
        let mut gradient = String::from("None");
        let mut outline = String::from("None");
        let mut fill = String::from("[0.0;4]");
        let mut stroke = String::from("[0.0;4]");
        let mut width = String::from("1.0");
        let mut opacity = String::from("1.0");
        let (mut cap, mut join, mut even_odd) = (0, 0, false);
        for (idx, arg) in path.content.iter().enumerate() {
            let expr = &arg.value;
            let token = layout::token(expr);
            match arg.name.as_ref().map(crate::symbol::Symbol::as_str) {
                Some("fill") => fill = format!("byld_color({})", self.packed(expr, None, env)?),
                Some("stroke") => {
                    stroke = format!("byld_color({})", self.packed(expr, None, env)?);
                }
                Some("gradient") => gradient = self.ramps(expr, None, env)?,
                Some("stroke_gradient") => outline = self.ramps(expr, None, env)?,
                Some("stroke_width") => width = self.number_or(expr, Some("1.0"), env)?,
                Some("opacity") => opacity = self.number_or(expr, Some("1.0"), env)?,
                Some("cap") => {
                    cap = match token {
                        Some("round") => 1,
                        Some("square") => 2,
                        Some("butt") => 0,
                        _ => return Err((expr.span(), "expected a path cap")),
                    }
                }
                Some("join") => {
                    join = match token {
                        Some("round") => 1,
                        Some("bevel") => 2,
                        Some("miter") => 0,
                        _ => return Err((expr.span(), "expected a path join")),
                    }
                }
                Some("winding") => {
                    even_odd = match token {
                        Some("even_odd") => true,
                        Some("non_zero") => false,
                        _ => return Err((expr.span(), "expected a path winding")),
                    }
                }
                Some("dash") if name != "path" => dash = self.pair(expr, "0.0", env)?,
                Some("dash_offset") if name != "path" => {
                    dash_offset = self.number_or(expr, Some("0.0"), env)?;
                }
                Some("halo") if name != "path" => halo = self.number_or(expr, Some("0.0"), env)?,
                None if name == "bezier" && idx < 8 => {
                    coords[idx] = self.number_or(expr, Some("0.0"), env)?;
                }
                Some(k) if keys.contains(&k) => {
                    if let Some(i) = keys.iter().position(|v| *v == k) {
                        let fallback = match k {
                            "inner" => "1.0",
                            "sweep" => "360.0",
                            "n" => "3.0",
                            _ => "0.0",
                        };
                        coords[i] = self.number_or(expr, Some(fallback), env)?;
                    }
                }
                _ => return Err((expr.span(), "unsupported native canvas argument")),
            }
        }
        let primitive = if variant.is_empty() {
            String::from("None")
        } else {
            format!("Some(Primitive::{variant}([{}]))", coords.join(","))
        };
        let mut commands = if path
            .children
            .iter()
            .all(|member| matches!(member, Member::Element(_)))
        {
            format!("[{}]", self.path_segments(path, env)?)
        } else {
            let mut body = String::new();
            self.push_path_members(&path.children, env, &mut body)?;
            format!("{{ let mut _segs = Vec::new(); {body} _segs }}")
        };
        let mut primitive = primitive;
        // What moves in a shape is sent before it.
        let mut before = String::new();
        for (name, value) in [
            ("primitive", &mut primitive),
            ("commands", &mut commands),
            ("dash", &mut dash),
            ("dash_offset", &mut dash_offset),
            ("halo", &mut halo),
            ("gradient", &mut gradient),
            ("outline", &mut outline),
            ("fill", &mut fill),
            ("stroke", &mut stroke),
            ("width", &mut width),
            ("opacity", &mut opacity),
        ] {
            if value.contains("send(") {
                let _ = write!(before, "let {name} = {value}; ");
                name.clone_into(value);
            }
        }
        let _ = writeln!(
            self.scopes[self.cur_scope].visit_body,
            "{{ {before}send(Node::Drawing {{primitive:{primitive},dash:{dash},dash_offset:{dash_offset},halo:{halo},commands:&{commands},gradient:({gradient}).as_ref(),outline:({outline}).as_ref(),fill:{fill},stroke:{stroke},width:{width},opacity:{opacity},cap:{cap},join:{join},even_odd:{even_odd}}}); }}"
        );
        Ok(())
    }

    fn draw_svg_path(
        &mut self,
        path: &'a ElementNode,
        env: &Bindings<'a>,
        size: Option<(f32, f32)>,
    ) -> Result<(), Failure> {
        use crate::vector::generate::GRID_SIZE;
        use byard_core::encoder::vector_msdf::{ATLAS_LAYERS, ATLAS_SIZE};
        let mut d: Option<&'a str> = None;
        let mut fill: Option<String> = None;
        let mut opacity = String::from("1.0");
        for arg in &path.content {
            match arg.name.as_ref().map(crate::symbol::Symbol::as_str) {
                Some("d") if !arg.bind => {
                    let Expr::StrLit(parts, _) = &arg.value else {
                        return Err((arg.value.span(), "expected a literal SVG path string"));
                    };
                    let text = match parts.as_slice() {
                        [] => "",
                        [StrPart::Text(text)] => text.as_str(),
                        _ => return Err((arg.value.span(), "expected a literal SVG path string")),
                    };
                    d = Some(text);
                }
                Some("fill") if !arg.bind => {
                    fill = Some(format!(
                        "byld_color({})",
                        self.packed(&arg.value, None, env)?
                    ));
                }
                Some("opacity") if !arg.bind => {
                    opacity = self.number_or(&arg.value, Some("1.0"), env)?;
                }
                _ => return Err((arg.span, "unsupported native canvas SVG path argument")),
            }
        }
        let Some(d) = d else {
            return Err((path.span, "expected a literal SVG path d argument"));
        };
        let Some(mut fill) = fill else {
            return Ok(());
        };
        let Some(size) = size else {
            return Err((
                path.span,
                "static SVG path requires literal Canvas width and height",
            ));
        };
        let key = (d, size.0.to_bits(), size.1.to_bits());
        let slot = *self.path_slots.entry(key).or_insert_with(|| {
            self.vectors.push(VectorSource::Path {
                d,
                size,
                span: path.span,
            });
            self.vectors.len() - 1
        });
        if slot >= ((ATLAS_SIZE / GRID_SIZE).pow(2) * ATLAS_LAYERS) as usize {
            return Err((
                path.span,
                "too many distinct vector fields for the native atlas",
            ));
        }
        let mut before = String::new();
        for (name, value) in [("fill", &mut fill), ("opacity", &mut opacity)] {
            if value.contains("send(") {
                let _ = write!(before, "let {name} = {value}; ");
                name.clone_into(value);
            }
        }
        let _ = writeln!(
            self.scopes[self.cur_scope].visit_body,
            "{{ {before}send(Node::CanvasVector {{ slot: {slot}, field: VECTOR_{slot}, fill: {fill}, opacity: {opacity} }}); }}"
        );
        Ok(())
    }

    fn draw_text(&mut self, el: &'a ElementNode, env: &Bindings<'a>) -> Result<(), Failure> {
        if !plain(el) || !el.children.is_empty() {
            return Err((el.span, "invalid canvas text"));
        }
        let Some(content) = el.content.iter().find(|a| a.name.is_none()) else {
            return Err((el.span, "canvas text requires a label"));
        };
        let text = if let Expr::StrLit(items, span) = &content.value
            && self.expressions.source_text_literal(*span).is_some()
        {
            let value = self.expressions.text(items, *span, &env.values)?;
            format!("format_args!(\"{{}}\", {})", self.expressions.code(value))
        } else {
            let mut args = String::new();
            let mut count = 0usize;
            if let Expr::StrLit(items, _) = &content.value {
                for item in items {
                    if count > 0 {
                        args.push_str(", ");
                    }
                    match item {
                        crate::parser::ast::StrPart::Text(text) => {
                            let _ = write!(args, "{text:?}");
                        }
                        crate::parser::ast::StrPart::Interp(inner, spec) => {
                            self.expressions.compile_interp(
                                inner,
                                *spec,
                                &env.values,
                                &mut args,
                            )?;
                        }
                    }
                    count += 1;
                }
            } else {
                let value = self
                    .expressions
                    .compile_in(&content.value, &env.values, None)?;
                if value.kind != Kind::Str {
                    return Err((content.value.span(), "expected a string canvas label"));
                }
                if value.optional {
                    self.expressions.mark_traits();
                    let _ = write!(args, "ByldShown(&({}))", self.expressions.code(value));
                } else {
                    args.push_str(self.expressions.code(value));
                }
                count = 1;
            }
            format!("format_args!({:?}, {args})", "{}".repeat(count))
        };
        let mut x = String::from("0.0");
        let mut y = String::from("0.0");
        let mut align = 0u8;
        let mut size: Option<String> = None;
        let mut typo_info: Option<layout::Type> = None;
        let default_color = self.expressions.theme.on_surface();
        let mut color = format!("byld_color({default_color}i64)");
        let mut opacity = String::from("1.0");
        for arg in &el.content {
            let Some(name) = arg.name.as_ref().map(crate::symbol::Symbol::as_str) else {
                continue;
            };
            let expr = &arg.value;
            match name {
                "x" => x = self.number_or(expr, Some("0.0"), env)?,
                "y" => y = self.number_or(expr, Some("0.0"), env)?,
                "size" => size = Some(self.number_or(expr, Some("14.0"), env)?),
                "typo" => typo_info = Some(self.typo(expr, env)?),
                "color" => color = format!("byld_color({})", self.packed(expr, None, env)?),
                "opacity" => opacity = self.number_or(expr, Some("1.0"), env)?,
                "align" => {
                    align = match layout::token(expr) {
                        Some("start" | "left") => 0,
                        Some("center") => 1,
                        Some("end" | "right") => 2,
                        _ => return Err((expr.span(), "expected a canvas text alignment")),
                    };
                }
                _ => return Err((expr.span(), "unsupported native canvas text argument")),
            }
        }
        let default_size = format!("({:?}_f32)", self.expressions.theme.font_size);
        let (size, weight, family, tracking) = if let Some(t) = typo_info {
            (size.unwrap_or(t.size), t.weight, t.family, t.tracking)
        } else {
            (
                size.unwrap_or(default_size),
                String::from("400u16"),
                String::from("None"),
                String::from("0.0"),
            )
        };
        let _ = writeln!(
            self.scopes[self.cur_scope].visit_body,
            "send(Node::CanvasText {{ text: {text}, x: {x}, y: {y}, align: {align}, size: {size}, weight: {weight}, family: {family}, tracking: {tracking}, color: {color}, opacity: {opacity} }});"
        );
        Ok(())
    }

    fn path_segments(
        &mut self,
        path: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let mut commands = String::new();
        for member in &path.children {
            let Member::Element(cmd) = member else {
                return Err((path.span, "expected fixed path commands"));
            };
            commands.push_str(&self.path_command(cmd, env)?);
            commands.push(',');
        }
        Ok(commands)
    }

    fn push_path_members(
        &mut self,
        members: &'a [Member],
        env: &Bindings<'a>,
        out: &mut String,
    ) -> Result<(), Failure> {
        for member in members {
            match member {
                Member::Element(cmd) => {
                    let seg = self.path_command(cmd, env)?;
                    let _ = write!(out, "_segs.push({seg}); ");
                }
                Member::When {
                    binding: None,
                    cond,
                    then,
                    els,
                    ..
                } => {
                    let test = self.expressions.compile_in(cond, &env.values, None)?;
                    if test.kind != Kind::Bool || test.optional {
                        return Err((cond.span(), "expected a path condition"));
                    }
                    let _ = write!(out, "if {} {{ ", self.expressions.code(test));
                    self.push_path_members(then, env, out)?;
                    out.push_str("} ");
                    if let Some(other) = els {
                        out.push_str("else { ");
                        self.push_path_members(other, env, out)?;
                        out.push_str("} ");
                    }
                }
                Member::For {
                    var,
                    index,
                    key: None,
                    iter,
                    body,
                    ..
                } => {
                    let list = self.expressions.compile_in(iter, &env.values, None)?;
                    let Kind::List(elem) = list.kind else {
                        return Err((iter.span(), "expected a path list"));
                    };
                    if list.optional || elem.optional {
                        return Err((iter.span(), "expected a list of present path items"));
                    }
                    let tmp = self.passive_tmp;
                    self.passive_tmp += 1;
                    let mut nested = env.child();
                    let elem_k = self.expressions.elem_to_kind(elem);
                    nested.values.insert(
                        var,
                        self.expressions.place(elem_k, format!("(*_pitem{tmp})")),
                    );
                    if let Some(index) = index {
                        nested.values.insert(
                            index,
                            self.expressions
                                .value(Kind::Int, format!("(_pi{tmp} as i64)")),
                        );
                    }
                    let _ = write!(
                        out,
                        "for (_pi{tmp}, _pitem{tmp}) in ({}).iter().enumerate() {{ ",
                        self.expressions.code(list)
                    );
                    self.push_path_members(body, &nested, out)?;
                    out.push_str("} ");
                }
                _ => {
                    return Err((super::member_span(member), "expected fixed path commands"));
                }
            }
        }
        Ok(())
    }

    fn path_command(
        &mut self,
        cmd: &'a ElementNode,
        env: &Bindings<'a>,
    ) -> Result<String, Failure> {
        let name = cmd.name.as_str();
        let variant = match name {
            "move" => "Move",
            "line" => "Line",
            "quad" => "Quad",
            "cubic" => "Cubic",
            "close" => "Close",
            _ => return Err((cmd.span, "unsupported native path command")),
        };
        let params = path_command_params(name);
        if !plain(cmd) || !cmd.children.is_empty() || cmd.content.len() != params.len() {
            return Err((cmd.span, "invalid path command"));
        }
        let mut command = format!("Segment::{variant}");
        if !params.is_empty() {
            command.push('(');
            for (i, (key, _)) in params.iter().enumerate() {
                let arg = cmd
                    .content
                    .iter()
                    .find(|a| a.name.as_ref().is_some_and(|n| n.as_str() == *key))
                    .or_else(|| cmd.content.iter().filter(|a| a.name.is_none()).nth(i))
                    .ok_or((cmd.span, "missing path coordinate"))?;
                if i % 2 == 0 {
                    command.push('[');
                }
                command.push_str(&self.number_or(&arg.value, Some("0.0"), env)?);
                if i % 2 == 1 {
                    command.push(']');
                }
                command.push(',');
            }
            command.push(')');
        }
        Ok(command)
    }
}
fn plain(el: &ElementNode) -> bool {
    el.attrs.is_empty() && el.anchor_name.is_none() && el.action.is_none()
}

fn canvas_size(el: &ElementNode) -> Option<(f32, f32)> {
    let mut width = None;
    let mut height = None;
    for attr in &el.attrs {
        let AttrKind::Prop { value } = &attr.kind else {
            continue;
        };
        if attr.axis.is_some() {
            continue;
        }
        match attr.name.as_str() {
            "width" => width = literal_size(value),
            "height" => height = literal_size(value),
            _ => {}
        }
    }
    Some((width?, height?))
}

fn literal_size(expr: &Expr) -> Option<f32> {
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let value = match expr {
        Expr::IntLit(v, _) => *v as f32,
        Expr::FloatLit(v, _) => *v as f32,
        _ => return None,
    };
    value.is_finite().then(|| value.max(1.0))
}

#[cfg(test)]
mod tests {
    use crate::aot::{compile, compile_with_vectors};
    use crate::interp::theme::Theme;
    use crate::resolve::{PackageProvider, SourceFile, resolve_program};
    use crate::vector::{GRID_SIZE, PX_RANGE, generate_path};

    const HEART: &str =
        "M50 86 C18 65 9 41 22 30 C33 21 46 28 50 39 C54 28 67 21 78 30 C91 41 82 65 50 86 Z";
    const SQUARE_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
        <path d="M4 4 L20 4 L20 20 L4 20 Z" fill="#000000"/></svg>"##;

    fn resolved(src: &str) -> crate::resolve::ResolvedProgram {
        struct NoPackages;
        impl PackageProvider for NoPackages {
            fn package_files(
                &mut self,
                _dependent: &str,
                _package: &str,
            ) -> Result<Vec<SourceFile>, String> {
                Ok(Vec::new())
            }
        }
        resolve_program(
            vec![SourceFile {
                name: "main.byd".to_owned(),
                source: src.to_owned(),
            }],
            &mut NoPackages,
        )
    }

    #[test]
    fn static_svg_path_bakes_exact_msdf_field_and_emits_canvas_vector() {
        let src = format!(
            r#"View Main() {{
                Canvas #[width: 100, height: 92] {{
                    path(d: "{HEART}", fill: 0x112233)
                }}
            }}"#
        );
        let program = resolved(&src);
        let theme = Theme::dark();
        let compiled = compile(&program, &theme).expect("should compile");
        let code = compiled.module();
        let expected = generate_path(
            HEART,
            (100.0, 92.0),
            GRID_SIZE,
            PX_RANGE,
            crate::diagnostics::Span::new(0, 0),
        )
        .expect("generate_path")
        .bitmap;
        let mut literal = String::new();
        crate::aot::rust::byte_literal(&mut literal, &expected);
        assert!(code.contains(&format!("static VECTOR_0: &[u8] = {literal};")));
        assert!(code.contains("Node::CanvasVector { slot: 0, field: VECTOR_0,"));
        assert_eq!(compiled.vector_paths().count(), 0);
        assert_eq!(compiled.into_vector_fields()[0].1.bitmap, expected);
    }

    #[test]
    fn svg_path_and_vector_icon_use_distinct_slots() {
        let src = format!(
            r#"View Main() {{
                Column {{
                    Canvas #[width: 100, height: 92] {{
                        path(d: "{HEART}", fill: 0xFFFFFF)
                    }}
                    VectorIcon("icon.svg") #[size: 24, color: 0xFFFFFF]
                    Canvas #[width: 100, height: 92] {{
                        path(d: "{HEART}", fill: 0x00FF00)
                    }}
                }}
            }}"#
        );
        let program = resolved(&src);
        let theme = Theme::dark();
        let compiled = compile_with_vectors(&program, &theme, |name| {
            assert_eq!(name, "icon.svg");
            Ok(SQUARE_SVG.as_bytes().to_vec())
        })
        .expect("should compile");
        let code = compiled.module();
        assert!(code.contains("static VECTOR_0: &[u8] ="));
        assert!(code.contains("static VECTOR_1: &[u8] ="));
        assert!(!code.contains("static VECTOR_2: &[u8] ="));
        assert!(code.contains("Node::CanvasVector { slot: 0, field: VECTOR_0,"));
        assert!(code.contains("Node::Vector { slot: 1, path: \"icon.svg\", field: VECTOR_1,"));
        assert_eq!(
            compiled.vector_paths().collect::<Vec<_>>(),
            vec!["icon.svg"]
        );
    }

    #[test]
    fn non_literal_svg_path_or_canvas_size_is_refused() {
        let dynamic_d = r#"View Main() {
            var d = "M0 0 L10 10"
            Canvas #[width: 40, height: 40] {
                path(d: d, fill: 0xFFFFFF)
            }
        }"#;
        assert!(compile(&resolved(dynamic_d), &Theme::dark()).is_err());

        let dynamic_size = format!(
            r#"View Main() {{
                var w = 40.0
                Canvas #[width: w, height: 40] {{
                    path(d: "{HEART}", fill: 0xFFFFFF)
                }}
            }}"#
        );
        assert!(compile(&resolved(&dynamic_size), &Theme::dark()).is_err());
    }
}

//! Scalar expressions and pure helpers for native lowering.

use std::collections::{HashMap, HashSet};

use super::Failure;
use crate::parser::ast::{BinOp, Expr, NumFormat, StrPart, Type, UnOp, ViewDecl};
use crate::symbol::Symbol;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Int,
    Bool,
    Str,
}

impl Kind {
    pub(super) fn rust(self) -> &'static str {
        match self {
            Self::Int => "i64",
            Self::Bool => "bool",
            Self::Str => "Str",
        }
    }

    pub(super) fn check(self, ty: Option<&Type>) -> Result<(), Failure> {
        if let Some(ty) = ty
            && Self::from_type(ty) != Some(self)
        {
            return Err((ty.span(), "unsupported scalar conversion"));
        }
        Ok(())
    }

    pub(super) fn from_type(ty: &Type) -> Option<Self> {
        match ty {
            Type::Named { name, args, .. } if args.is_empty() => match name.as_str() {
                "Int" => Some(Self::Int),
                "Bool" => Some(Self::Bool),
                "Str" => Some(Self::Str),
                _ => None,
            },
            _ => None,
        }
    }
}

/// A typed Rust expression. Every text value has the generated `Str` type, a
/// copy-on-write string that borrows literals and owns computed text.
#[derive(Clone, Debug)]
pub(super) struct Value {
    pub kind: Kind,
    pub code: String,
    /// The code names a field or local that must not be moved out.
    pub place: bool,
}

impl Value {
    pub(super) fn new(kind: Kind, code: impl Into<String>) -> Self {
        Self {
            kind,
            code: code.into(),
            place: false,
        }
    }

    pub(super) fn place(kind: Kind, code: impl Into<String>) -> Self {
        Self {
            kind,
            code: code.into(),
            place: true,
        }
    }

    /// Code that yields an owned value. Reading text from a place clones it,
    /// which only allocates when the place holds computed text.
    pub(super) fn owned(&self) -> String {
        if self.place && self.kind == Kind::Str {
            format!("({}).clone()", self.code)
        } else {
            self.code.clone()
        }
    }
}

pub(super) type Scope = HashMap<Symbol, Value>;

pub(super) struct Expressions<'a> {
    root: &'a ViewDecl,
    // A helper is specialized once for each set of scalar argument types.
    emitted: Vec<(Kind, String)>,
    cache: HashMap<(bool, usize, Vec<Kind>), usize>,
    active: HashSet<(bool, usize)>,
    depth: usize,
    nodes: usize,
    generated_bytes: usize,
    uses_format: bool,
}

impl<'a> Expressions<'a> {
    pub fn new(root: &'a ViewDecl) -> Self {
        Self {
            root,
            emitted: Vec::new(),
            cache: HashMap::new(),
            active: HashSet::new(),
            depth: 0,
            nodes: 0,
            generated_bytes: 0,
            uses_format: false,
        }
    }

    pub fn uses_format(&self) -> bool {
        self.uses_format
    }

    pub fn functions(&self) -> String {
        self.emitted.iter().map(|(_, code)| code.as_str()).collect()
    }

    pub fn compile(&mut self, expr: &Expr, scope: &Scope) -> Result<Value, Failure> {
        if self.depth >= 128 || self.nodes >= 100_000 {
            return Err((
                expr.span(),
                "scalar expression exceeds the compilation limit",
            ));
        }
        self.depth += 1;
        self.nodes += 1;
        let result = self.compile_inner(expr, scope).and_then(|value| {
            self.generated_bytes = self.generated_bytes.saturating_add(value.code.len());
            if self.generated_bytes > 16 * 1024 * 1024 {
                Err((
                    expr.span(),
                    "scalar expressions exceed the compilation limit",
                ))
            } else {
                Ok(value)
            }
        });
        self.depth -= 1;
        result
    }

    fn compile_inner(&mut self, expr: &Expr, scope: &Scope) -> Result<Value, Failure> {
        let error = (expr.span(), "unsupported scalar expression");
        match expr {
            Expr::IntLit(n, _) => Ok(Value::new(Kind::Int, format!("({n}_i64)"))),
            Expr::StrLit(parts, _) => self.text(parts, scope),
            Expr::Ident(name, _) => {
                if let Some(value) = scope.get(name) {
                    return Ok(value.clone());
                }
                match name.as_str() {
                    "true" | "false" => {
                        return Ok(Value::new(Kind::Bool, name.as_str()));
                    }
                    _ => {}
                }
                self.constant(name.as_str(), expr)
            }
            Expr::Member { .. } => {
                let name = qualified(expr).ok_or(error)?;
                if let Some(value) = scope.get(&Symbol::intern(&name)) {
                    return Ok(value.clone());
                }
                self.constant(&name, expr)
            }
            Expr::Unary { op, rhs, .. } => {
                let value = self.compile(rhs, scope)?;
                let code = value.code;
                match (op, value.kind) {
                    (UnOp::Not, Kind::Bool) => Ok(Value::new(Kind::Bool, format!("(!({code}))"))),
                    (UnOp::Neg, Kind::Int) => {
                        let method = if self.root.editions.at(expr.span()).saturates() {
                            "saturating_neg"
                        } else {
                            "wrapping_neg"
                        };
                        Ok(Value::new(Kind::Int, format!("({code}).{method}()")))
                    }
                    _ => Err(error),
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                let left = self.compile(lhs, scope)?;
                let right = self.compile(rhs, scope)?;
                // `Str + x` and `x + Str` format the scalar side, as the
                // interpreter's concatenation does. Both operands are borrowed.
                if *op == BinOp::Add && (left.kind == Kind::Str || right.kind == Kind::Str) {
                    return Ok(Value::new(
                        Kind::Str,
                        format!(
                            "Str::Owned(format!(\"{{}}{{}}\", {}, {}))",
                            left.code, right.code
                        ),
                    ));
                }
                if left.kind != right.kind {
                    return Err(error);
                }
                let kind = left.kind;
                let a = left.code;
                let b = right.code;
                let saturates = self.root.editions.at(expr.span()).saturates();
                let arithmetic = match op {
                    BinOp::Add => Some(if saturates {
                        "saturating_add"
                    } else {
                        "wrapping_add"
                    }),
                    BinOp::Sub => Some(if saturates {
                        "saturating_sub"
                    } else {
                        "wrapping_sub"
                    }),
                    BinOp::Mul => Some(if saturates {
                        "saturating_mul"
                    } else {
                        "wrapping_mul"
                    }),
                    _ => None,
                };
                if let Some(method) = arithmetic {
                    if kind != Kind::Int {
                        return Err(error);
                    }
                    return Ok(Value::new(kind, format!("({a}).{method}({b})")));
                }
                if matches!(op, BinOp::Div | BinOp::Rem) && kind == Kind::Int {
                    let method = match op {
                        BinOp::Div if saturates => "saturating_div",
                        BinOp::Div => "wrapping_div",
                        _ => "wrapping_rem",
                    };
                    return Ok(Value::new(
                        kind,
                        format!(
                            "{{ let lhs: i64 = {a}; let rhs: i64 = {b}; if rhs == 0 {{ 0 }} else {{ lhs.{method}(rhs) }} }}"
                        ),
                    ));
                }
                let operator = match op {
                    BinOp::Eq => "==",
                    BinOp::Ne => "!=",
                    BinOp::Lt if kind != Kind::Bool => "<",
                    BinOp::Le if kind != Kind::Bool => "<=",
                    BinOp::Gt if kind != Kind::Bool => ">",
                    BinOp::Ge if kind != Kind::Bool => ">=",
                    BinOp::And if kind == Kind::Bool => "&&",
                    BinOp::Or if kind == Kind::Bool => "||",
                    _ => return Err(error),
                };
                Ok(Value::new(Kind::Bool, format!("(({a}) {operator} ({b}))")))
            }
            Expr::Ternary {
                cond, then, els, ..
            } => {
                let cond = self.compile(cond, scope)?;
                let yes = self.compile(then, scope)?;
                let no = self.compile(els, scope)?;
                if cond.kind != Kind::Bool || yes.kind != no.kind {
                    return Err(error);
                }
                Ok(Value::new(
                    yes.kind,
                    format!(
                        "(if {} {{ {} }} else {{ {} }})",
                        cond.code,
                        yes.owned(),
                        no.owned()
                    ),
                ))
            }
            Expr::Call { callee, args, .. } => {
                let name = qualified(callee).ok_or(error)?;
                if args.iter().any(|arg| arg.name.is_some() || arg.bind) {
                    return Err(error);
                }
                let index = self
                    .root
                    .helpers
                    .iter()
                    .position(|f| f.name.as_str() == name)
                    .ok_or(error)?;
                let values = args
                    .iter()
                    .map(|arg| self.compile(&arg.value, scope))
                    .collect::<Result<Vec<_>, _>>()?;
                let kinds = values.iter().map(|v| v.kind).collect::<Vec<_>>();
                let id = self.specialize(false, index, kinds, expr)?;
                let args = values
                    .iter()
                    .map(Value::owned)
                    .collect::<Vec<_>>()
                    .join(", ");
                Ok(Value::new(
                    self.emitted[id].0,
                    format!("byld_scalar_{id}({args})"),
                ))
            }
            _ => Err(error),
        }
    }

    fn constant(&mut self, name: &str, expr: &Expr) -> Result<Value, Failure> {
        let index = self
            .root
            .consts
            .iter()
            .position(|c| c.name.as_str() == name)
            .ok_or((expr.span(), "unknown scalar binding"))?;
        let id = self.specialize(true, index, Vec::new(), expr)?;
        Ok(Value::new(
            self.emitted[id].0,
            format!("byld_scalar_{id}()"),
        ))
    }

    /// A string literal borrows its text; one with interpolations formats a
    /// new string, borrowing each unformatted part and formatting specified
    /// parts with the generated std-only helper.
    pub(super) fn text(&mut self, parts: &[StrPart], scope: &Scope) -> Result<Value, Failure> {
        let (mut raw, mut pattern, mut args) = (String::new(), String::new(), Vec::new());
        for part in parts {
            match part {
                StrPart::Text(text) => {
                    raw.push_str(text);
                    pattern.push_str(&text.replace('{', "{{").replace('}', "}}"));
                }
                StrPart::Interp(expr, None) => {
                    pattern.push_str("{}");
                    args.push(self.compile(expr, scope)?.code);
                }
                StrPart::Interp(expr, Some(spec)) => {
                    pattern.push_str("{}");
                    let value = self.compile(expr, scope)?;
                    args.push(self.format_arg(&value, *spec));
                }
            }
        }
        if args.is_empty() {
            return Ok(Value::new(Kind::Str, format!("Str::Borrowed({raw:?})")));
        }
        Ok(Value::new(
            Kind::Str,
            format!("Str::Owned(format!({pattern:?}, {}))", args.join(", ")),
        ))
    }

    /// Format a typed scalar value with an interpolation spec via the shared
    /// private helper, emitting that helper only when used.
    pub(super) fn format_arg(&mut self, value: &Value, spec: NumFormat) -> String {
        self.uses_format = true;
        let arg = match value.kind {
            Kind::Int => format!("ByldArg::Int({})", value.code),
            Kind::Bool => format!("ByldArg::Bool({})", value.code),
            Kind::Str => format!("ByldArg::Str(&{})", value.code),
        };
        format!(
            "byld_format({arg}, ByldSpec {{ group: {}, decimals: {:?}, width: {:?}, zero: {}, align: {:?}, fill: {:?}, percent: {} }})",
            spec.group, spec.decimals, spec.width, spec.zero, spec.align, spec.fill, spec.percent
        )
    }

    fn specialize(
        &mut self,
        constant: bool,
        index: usize,
        kinds: Vec<Kind>,
        expr: &Expr,
    ) -> Result<usize, Failure> {
        let key = (constant, index, kinds);
        if let Some(id) = self.cache.get(&key) {
            return Ok(*id);
        }
        let error = (expr.span(), "unsupported or recursive scalar helper");
        if !self.active.insert((constant, index)) {
            return Err(error);
        }
        let result = self.emit_helper(constant, index, &key.2, expr);
        self.active.remove(&(constant, index));
        let (kind, body, params) = result?;
        let id = self.emitted.len();
        let code = format!(
            "#[allow(dead_code, unused_parens)]\nfn byld_scalar_{id}({params}) -> {} {{ {body} }}\n",
            kind.rust()
        );
        self.emitted.push((kind, code));
        self.cache.insert(key, id);
        Ok(id)
    }

    fn emit_helper(
        &mut self,
        constant: bool,
        index: usize,
        kinds: &[Kind],
        expr: &Expr,
    ) -> Result<(Kind, String, String), Failure> {
        let error = (expr.span(), "unsupported scalar helper signature");
        let mut scope = Scope::new();
        let mut params = Vec::new();
        let (body, ret) = if constant {
            let decl = &self.root.consts[index];
            (&decl.init, decl.ty.as_ref())
        } else {
            let decl = &self.root.helpers[index];
            if decl.params.len() != kinds.len() {
                return Err(error);
            }
            for (i, (param, kind)) in decl.params.iter().zip(kinds).enumerate() {
                if param.bind
                    || param.optional
                    || param
                        .ty
                        .as_ref()
                        .is_some_and(|ty| Kind::from_type(ty) != Some(*kind))
                {
                    return Err(error);
                }
                let code = format!("_arg_{i}");
                params.push(format!("{code}: {}", kind.rust()));
                scope.insert(param.name.clone(), Value::place(*kind, code));
            }
            (&decl.body, decl.ret.as_ref())
        };
        let value = self.compile(body, &scope)?;
        if ret.is_some_and(|ty| Kind::from_type(ty) != Some(value.kind)) {
            return Err(error);
        }
        Ok((value.kind, value.owned(), params.join(", ")))
    }
}

fn qualified(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident(name, _) => Some(name.as_str().to_owned()),
        Expr::Member { base, field, .. } => {
            Some(format!("{}.{}", qualified(base)?, field.as_str()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::ast::Member;

    fn view(source: &str) -> ViewDecl {
        let parsed = crate::parser::parse(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        parsed.views.into_iter().next().expect("view")
    }

    fn initializer(view: &ViewDecl) -> &Expr {
        match &view.body[0] {
            Member::Let { init, .. } => init,
            other => panic!("expected let, got {other:?}"),
        }
    }

    #[test]
    fn boolean_and_ternary_are_typed() {
        let view = view("View Main() { let result = (true && !false) ? 1 : 2 }");
        let mut expressions = Expressions::new(&view);
        let value = expressions
            .compile(initializer(&view), &Scope::new())
            .expect("scalar");
        assert_eq!(value.kind, Kind::Int);
        assert!(value.code.contains("&&"));
        assert!(value.code.contains("if "));
    }

    #[test]
    fn integer_division_handles_zero() {
        let view = view("View Main() { let result = 7 / 0 }");
        let mut expressions = Expressions::new(&view);
        let value = expressions
            .compile(initializer(&view), &Scope::new())
            .expect("scalar");
        assert!(value.code.contains("if rhs == 0"));
    }

    #[test]
    fn scoped_names_do_not_become_rust_identifiers() {
        let view = view("View Main() { let result = count + 1 }");
        let mut scope = Scope::new();
        scope.insert(Symbol::intern("count"), Value::place(Kind::Int, "state[0]"));
        let mut expressions = Expressions::new(&view);
        let value = expressions
            .compile(initializer(&view), &scope)
            .expect("scalar");
        assert!(value.code.contains("state[0]"));
        assert!(!value.code.contains("count"));
    }

    #[test]
    fn helpers_are_shared() {
        let view = view(
            "fn twice(n: Int) -> Int => n * 2\nView Main() { let result = twice(1) + twice(2) }",
        );
        let mut expressions = Expressions::new(&view);
        let value = expressions
            .compile(initializer(&view), &Scope::new())
            .expect("scalar");
        assert_eq!(value.code.matches("byld_scalar_0(").count(), 2);
        assert_eq!(
            expressions.functions().matches("fn byld_scalar_0(").count(),
            1
        );
    }

    #[test]
    fn format_helper_is_requested_only_for_formatted_interpolations() {
        let plain = view(r#"View Main() { let result = "x={1}" }"#);
        let mut expressions = Expressions::new(&plain);
        expressions
            .compile(initializer(&plain), &Scope::new())
            .expect("plain");
        assert!(!expressions.uses_format());

        let formatted = view(r#"View Main() { let result = "x={1:.2}" }"#);
        let mut expressions = Expressions::new(&formatted);
        let value = expressions
            .compile(initializer(&formatted), &Scope::new())
            .expect("formatted");
        assert!(expressions.uses_format());
        assert!(value.code.contains("byld_format("));
    }
}

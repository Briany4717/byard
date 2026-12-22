//! Static collection of controller method call sites across a resolved program.
//!
//! Walks every view in a [`ResolvedProgram`] with lexical scoping for
//! `inject` handles and local bindings so callers (such as host descriptor
//! generation) can see every controller method the program may invoke without
//! double-counting `Expr::ControllerCall` or mistaking shadowed locals for
//! controller handles.

use std::collections::HashSet;

use crate::diagnostics::Span;
use crate::parser::ast::{
    Attr, AttrKind, ElementNode, Expr, Member, Pattern, ResultArm, StrPart, Type, ViewDecl,
};
use crate::resolve::ResolvedProgram;

/// One static call site invoking a method on an injected controller handle.
#[derive(Debug, PartialEq, Eq)]
pub struct ControllerCallSite {
    /// Package name owning the call site (`""` for [`ROOT_PACKAGE`](crate::resolve::ROOT_PACKAGE)).
    pub package: String,
    /// Injected controller type name (for example `"Stock"` or `"Http"`).
    pub controller: String,
    /// Invoked method name on the controller handle (for example `"take"`).
    pub method: String,
    /// Span of the call expression (`handle.method(args)`), starting at the receiver handle.
    pub span: Span,
}

/// Collects every controller method call site reachable in `program.views`.
///
/// Tracks lexical scopes per view, block, and expression so that:
/// - `inject Controller as handle` binds `handle` to `Controller` for sibling
///   and nested members in the same block;
/// - `Theme` and declared `context`/`store` records are excluded (while still
///   shadowing any outer handle of the same name);
/// - local `var`, `let`, `fn`, parameters, loop bindings, match bindings,
///   event payloads, and result arm bindings shadow outer handles;
/// - both armed/layered [`Expr::ControllerCall`] and bare fire-and-forget
///   [`Expr::Call`] forms are recorded exactly once;
/// - nested calls inside arguments, arms, handlers, helpers, and control flow
///   are included.
#[must_use]
pub fn controller_calls(program: &ResolvedProgram) -> Vec<ControllerCallSite> {
    let mut out = Vec::new();
    for view in &program.views {
        let context_names: HashSet<&str> = view
            .records
            .iter()
            .filter(|r| r.context)
            .map(|r| r.name.as_str())
            .collect();
        let mut collector = Collector {
            program: Some(program),
            migration: None,
            text_errors: Vec::new(),
            context_names,
            scope: Vec::new(),
            out: &mut out,
        };
        collector.visit_view(view);
    }
    out
}

/// Find interpolations of the error binding while its declaration is
/// still in scope. A lambda or an inner arm can shadow that name.
pub(crate) fn error_messages(views: &[ViewDecl], controllers: &super::Controllers) -> Vec<u32> {
    let mut edits = Vec::new();
    for view in views {
        Collector {
            program: None,
            migration: Some((controllers, &mut edits)),
            text_errors: Vec::new(),
            context_names: view
                .records
                .iter()
                .filter(|r| r.context)
                .map(|r| r.name.as_str())
                .collect(),
            scope: Vec::new(),
            out: &mut Vec::new(),
        }
        .visit_view(view);
    }
    edits.sort_unstable();
    edits.dedup();
    edits
}

struct Collector<'a, 'o> {
    program: Option<&'a ResolvedProgram>,
    migration: Option<(&'a super::Controllers, &'o mut Vec<u32>)>,
    text_errors: Vec<usize>,
    context_names: HashSet<&'a str>,
    /// Stack of `(identifier, Some(controller_name) | None_if_shadowed)`.
    scope: Vec<(&'a str, Option<&'a str>)>,
    out: &'o mut Vec<ControllerCallSite>,
}

impl<'a> Collector<'a, '_> {
    fn is_non_controller(&self, name: &str) -> bool {
        name == "Theme" || self.context_names.contains(name)
    }

    fn lookup(&self, name: &str) -> Option<&'a str> {
        for &(bound, controller) in self.scope.iter().rev() {
            if bound == name {
                return controller;
            }
        }
        None
    }

    fn record(&mut self, controller: &str, method: &str, span: Span) {
        let Some(program) = self.program else {
            return;
        };
        let package = match program.source_map.locate(span) {
            Some((entry, _)) => entry.package.as_str().into(),
            None => String::new(),
        };
        self.out.push(ControllerCallSite {
            package,
            controller: controller.into(),
            method: method.into(),
            span,
        });
    }

    fn visit_view(&mut self, view: &'a ViewDecl) {
        let mark = self.scope.len();
        for param in &view.params {
            self.scope.push((param.name.as_str(), None));
        }
        for param in &view.params {
            if let Some(default) = &param.default {
                self.visit_expr(default);
            }
        }
        self.visit_members(&view.body);
        self.scope.truncate(mark);
    }

    fn visit_members(&mut self, members: &'a [Member]) {
        let mark = self.scope.len();
        // Block-level declarations are visible to sibling members regardless
        // of declaration order (matching type inference and evaluation).
        for member in members {
            match member {
                Member::Inject {
                    ty: Type::Named { name, .. },
                    name: handle,
                    ..
                } => {
                    let ctrl = if self.is_non_controller(name.as_str()) {
                        None
                    } else {
                        Some(name.as_str())
                    };
                    self.scope.push((handle.as_str(), ctrl));
                }
                Member::Inject { name: handle, .. }
                | Member::Var { name: handle, .. }
                | Member::Let { name: handle, .. }
                | Member::Fn { name: handle, .. } => {
                    self.scope.push((handle.as_str(), None));
                }
                _ => {}
            }
        }
        for member in members {
            self.visit_member(member);
        }
        self.scope.truncate(mark);
    }

    fn visit_member(&mut self, member: &'a Member) {
        match member {
            Member::Var { init, .. } | Member::Let { init, .. } => self.visit_expr(init),
            Member::Fn { params, body, .. } => {
                let mark = self.scope.len();
                for param in params {
                    self.scope.push((param.name.as_str(), None));
                }
                for param in params {
                    if let Some(default) = &param.default {
                        self.visit_expr(default);
                    }
                }
                self.visit_expr(body);
                self.scope.truncate(mark);
            }
            Member::Inject { .. } => {}
            Member::Provide { fields, .. } => {
                for arg in fields {
                    self.visit_expr(&arg.value);
                }
            }
            Member::Element(el) => self.visit_element(el),
            Member::Match {
                scrutinee, arms, ..
            } => {
                self.visit_expr(scrutinee);
                for arm in arms {
                    if let Pattern::Literal(e) = &arm.pattern {
                        self.visit_expr(e);
                    }
                    let mark = self.scope.len();
                    if let Pattern::Case { binds, .. } = &arm.pattern {
                        for bind in binds {
                            self.scope.push((bind.as_str(), None));
                        }
                    }
                    self.visit_members(&arm.body);
                    self.scope.truncate(mark);
                }
            }
            Member::For {
                var,
                index,
                iter,
                key,
                body,
                ..
            } => {
                self.visit_expr(iter);
                let mark = self.scope.len();
                self.scope.push((var.as_str(), None));
                if let Some(idx) = index {
                    self.scope.push((idx.as_str(), None));
                }
                if let Some(k) = key {
                    self.visit_expr(k);
                }
                self.visit_members(body);
                self.scope.truncate(mark);
            }
            Member::When {
                binding,
                cond,
                then,
                els,
                ..
            } => {
                self.visit_expr(cond);
                let mark = self.scope.len();
                if let Some((name, _)) = binding {
                    self.scope.push((name.as_str(), None));
                }
                self.visit_members(then);
                self.scope.truncate(mark);
                if let Some(els_members) = els {
                    self.visit_members(els_members);
                }
            }
            Member::Route { params, body, .. } => {
                let mark = self.scope.len();
                if let Some(param) = params {
                    self.scope.push((param.as_str(), None));
                }
                self.visit_members(body);
                self.scope.truncate(mark);
            }
            Member::Style { rules, .. } => {
                for rule in rules {
                    for attr in &rule.attrs {
                        self.visit_attr(attr);
                    }
                }
            }
            Member::Timer { dur, action, .. } => {
                self.visit_expr(dur);
                self.visit_expr(action);
            }
            Member::Lifecycle {
                binding, action, ..
            } => {
                let mark = self.scope.len();
                if let Some(name) = binding {
                    self.scope.push((name.as_str(), None));
                }
                self.visit_expr(action);
                self.scope.truncate(mark);
            }
            Member::Measure { action, .. } => {
                let mark = self.scope.len();
                self.scope.push(("it", None));
                self.visit_expr(action);
                self.scope.truncate(mark);
            }
            Member::MemoryPressure { param, action, .. } => {
                let mark = self.scope.len();
                self.scope.push((param.as_str(), None));
                self.visit_expr(action);
                self.scope.truncate(mark);
            }
            Member::Shortcut { attrs, action, .. } => {
                for attr in attrs {
                    self.visit_attr(attr);
                }
                self.visit_expr(action);
            }
            Member::Change {
                watched, action, ..
            } => {
                for expr in watched {
                    self.visit_expr(expr);
                }
                self.visit_expr(action);
            }
            Member::Expr(expr) => self.visit_expr(expr),
        }
    }

    fn visit_element(&mut self, el: &'a ElementNode) {
        for arg in &el.content {
            self.visit_expr(&arg.value);
        }
        for attr in &el.attrs {
            self.visit_attr(attr);
        }
        if let Some(action) = &el.action {
            self.visit_expr(action);
        }
        self.visit_members(&el.children);
    }

    fn visit_attr(&mut self, attr: &'a Attr) {
        match &attr.kind {
            AttrKind::Prop { value } | AttrKind::Spread { value } => self.visit_expr(value),
            AttrKind::Event { payload, action } => {
                let mark = self.scope.len();
                if let Some(name) = payload {
                    self.scope.push((name.as_str(), None));
                }
                self.visit_expr(action);
                self.scope.truncate(mark);
            }
        }
    }

    fn visit_call(&mut self, expr: &'a Expr) {
        let Expr::Call { callee, args, span } = expr else {
            self.visit_expr(expr);
            return;
        };
        if let Expr::Member { base, field, .. } = callee.as_ref()
            && let Expr::Ident(handle, _) = base.as_ref()
            && let Some(controller) = self.lookup(handle.as_str())
        {
            self.record(controller, field.as_str(), *span);
        } else {
            self.visit_expr(callee);
        }
        for arg in args {
            self.visit_expr(&arg.value);
        }
    }

    fn visit_arm(&mut self, arm: &'a ResultArm) {
        let mark = self.scope.len();
        if !arm.binding.as_str().is_empty() {
            self.scope.push((arm.binding.as_str(), None));
        }
        self.visit_expr(&arm.action);
        self.scope.truncate(mark);
    }

    fn visit_expr_scoped(&mut self, expr: &'a Expr) {
        let mark = self.scope.len();
        self.visit_expr(expr);
        self.scope.truncate(mark);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::IntLit(..)
            | Expr::FloatLit(..)
            | Expr::AngleLit(..)
            | Expr::DurationLit(..)
            | Expr::Ident(..)
            | Expr::ClassRef(..)
            | Expr::Return(_)
            | Expr::Error(_) => {}
            Expr::StrLit(parts, _) => {
                for part in parts {
                    if let StrPart::Interp(inner, _) = part {
                        if let Expr::Ident(name, span) = inner.as_ref()
                            && !self.text_errors.is_empty()
                            && let Some(index) =
                                self.scope.iter().rposition(|(n, _)| *n == name.as_str())
                            && self.text_errors.contains(&index)
                            && let Some((_, edits)) = &mut self.migration
                        {
                            edits.push(span.end);
                        }
                        self.visit_expr(inner);
                    }
                }
            }
            Expr::Array(items, _) => {
                for item in items {
                    self.visit_expr(item);
                }
            }
            Expr::Block(items, _) => {
                let mark = self.scope.len();
                for item in items {
                    self.visit_expr(item);
                }
                self.scope.truncate(mark);
            }
            Expr::Tuple(args, _) => {
                for arg in args {
                    self.visit_expr(&arg.value);
                }
            }
            Expr::SlotBlock { members, .. } => self.visit_members(members),
            Expr::Member { base, .. } | Expr::OptionalMember { base, .. } => {
                self.visit_expr(base);
            }
            Expr::Call { .. } => self.visit_call(expr),
            Expr::ControllerCall {
                call,
                each,
                done,
                ok,
                err,
                ..
            } => {
                self.visit_call(call);
                for arm in [each, done, ok].into_iter().flatten() {
                    self.visit_arm(arm);
                }
                if let Some(arm) = err {
                    let mark = self.text_errors.len();
                    if let Some((controllers, _)) = &self.migration
                        && let Expr::Call { callee, .. } = call.as_ref()
                        && let Expr::Member { base, field, .. } = callee.as_ref()
                        && let Expr::Ident(handle, _) = base.as_ref()
                        && let Some(name) = self.lookup(handle.as_str())
                        && let Some(m) = controllers
                            .get(name)
                            .and_then(|api| api.method(field.as_str()))
                        && m.err == Some(byard_core::bridge::contract::Type::Str)
                        && !arm.binding.as_str().is_empty()
                    {
                        self.text_errors.push(self.scope.len());
                    }
                    self.visit_arm(arm);
                    self.text_errors.truncate(mark);
                }
            }
            Expr::Lambda {
                params, body, slot, ..
            } => {
                let mark = self.scope.len();
                for param in params {
                    self.scope.push((param.as_str(), None));
                }
                if let Some(members) = slot {
                    self.visit_members(members);
                }
                self.visit_expr(body);
                self.scope.truncate(mark);
            }
            Expr::Assign { target, value, .. } => {
                self.visit_expr(target);
                self.visit_expr(value);
            }
            Expr::Postfix { target, .. } => self.visit_expr(target),
            Expr::Binary { lhs, rhs, .. } => {
                self.visit_expr(lhs);
                self.visit_expr(rhs);
            }
            Expr::Unary { rhs, .. } => self.visit_expr(rhs),
            Expr::Index { base, index, .. } => {
                self.visit_expr(base);
                self.visit_expr(index);
            }
            Expr::Record { fields, spread, .. } => {
                for (_, value) in fields {
                    self.visit_expr(value);
                }
                if let Some(base) = spread {
                    self.visit_expr(base);
                }
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.visit_expr(scrutinee);
                for arm in arms {
                    if let Pattern::Literal(e) = &arm.pattern {
                        self.visit_expr(e);
                    }
                    let mark = self.scope.len();
                    if let Pattern::Case { binds, .. } = &arm.pattern {
                        for bind in binds {
                            self.scope.push((bind.as_str(), None));
                        }
                    }
                    self.visit_expr(&arm.body);
                    self.scope.truncate(mark);
                }
            }
            Expr::MapLit(pairs, _) => {
                for (k, v) in pairs {
                    self.visit_expr(k);
                    self.visit_expr(v);
                }
            }
            Expr::ForEach {
                var,
                index,
                iter,
                body,
                ..
            } => {
                self.visit_expr(iter);
                let mark = self.scope.len();
                self.scope.push((var.as_str(), None));
                if let Some(idx) = index {
                    self.scope.push((idx.as_str(), None));
                }
                self.visit_expr(body);
                self.scope.truncate(mark);
            }
            Expr::If {
                cond, then, els, ..
            } => {
                self.visit_expr(cond);
                self.visit_expr_scoped(then);
                if let Some(els_expr) = els {
                    self.visit_expr_scoped(els_expr);
                }
            }
            Expr::Ternary {
                cond, then, els, ..
            } => {
                self.visit_expr(cond);
                self.visit_expr(then);
                self.visit_expr(els);
            }
            Expr::Animated { value, anim, .. } => {
                self.visit_expr(value);
                self.visit_expr(anim);
            }
            Expr::StyleValue { attrs, states, .. } => {
                for attr in attrs {
                    self.visit_attr(attr);
                }
                for state in states {
                    for attr in &state.attrs {
                        self.visit_attr(attr);
                    }
                }
            }
            Expr::Merge { left, right, .. } => {
                self.visit_expr(left);
                self.visit_expr(right);
            }
            Expr::Let { name, value, .. } => {
                self.visit_expr(value);
                self.scope.push((name.as_str(), None));
            }
            Expr::KeyframeStep { value, .. } | Expr::Cast { value, .. } => {
                self.visit_expr(value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::resolve::{PackageProvider, SourceFile, resolve_program};

    struct MemProvider {
        packages: HashMap<String, Vec<SourceFile>>,
    }

    impl MemProvider {
        fn empty() -> Self {
            Self {
                packages: HashMap::new(),
            }
        }

        fn with_pkg(name: &str, file: &str, source: &str) -> Self {
            let mut packages = HashMap::new();
            packages.insert(
                name.into(),
                vec![SourceFile {
                    name: file.into(),
                    source: source.into(),
                }],
            );
            Self { packages }
        }
    }

    impl PackageProvider for MemProvider {
        fn package_files(
            &mut self,
            _dependent: &str,
            package: &str,
        ) -> Result<Vec<SourceFile>, String> {
            self.packages
                .remove(package)
                .ok_or_else(|| format!("missing package {package}"))
        }
    }

    fn resolve_single(src: &str) -> ResolvedProgram {
        let mut provider = MemProvider::empty();
        resolve_program(
            vec![SourceFile {
                name: "src/main.byd".into(),
                source: src.into(),
            }],
            &mut provider,
        )
    }

    fn triples(sites: &[ControllerCallSite]) -> Vec<(&str, &str, &str)> {
        sites
            .iter()
            .map(|s| (s.package.as_str(), s.controller.as_str(), s.method.as_str()))
            .collect()
    }

    #[test]
    fn arms_latest_and_bare_calls_recorded_once() {
        let src = r#"
View Main() {
    inject Stock as stock
    var out = ""
    on mount => {
        stock.ping()
        latest stock.search("a") ok r => { out = r } err e => { out = e }
        stock.stream() each item => { out = item } done => { out = "done" }
    }
    Text(out)
}
"#;
        let program = resolve_single(src);
        let sites = controller_calls(&program);
        assert_eq!(
            triples(&sites),
            vec![
                ("", "Stock", "ping"),
                ("", "Stock", "search"),
                ("", "Stock", "stream"),
            ]
        );
        for site in &sites {
            let (entry, local) = program.source_map.locate(site.span).unwrap();
            assert_eq!(entry.file, "src/main.byd");
            let snippet = &entry.source[local.start as usize..local.end as usize];
            assert!(
                snippet.starts_with("stock."),
                "expected call span starting at receiver, got {snippet:?}"
            );
        }
    }

    #[test]
    fn nested_calls_in_arms_handlers_control_flow_and_args() {
        let src = r#"
View Main() {
    inject Stock as stock
    var show = true
    var items = ["a", "b"]
    on mount => {
        stock.first(stock.arg_source()) ok r => {
            stock.after_ok(r)
        } err e => {
            stock.after_err(e)
        }
        stock.feed() each x => {
            stock.on_item(x)
        } done => {
            stock.on_done()
        }
    }
    fn helper() => stock.from_helper()
    when show {
        Button("go") => stock.in_when()
    }
    for item in items {
        Button(item) => stock.in_for(item)
    }
    match show {
        true => {
            Button("yes") => stock.in_match()
        }
        else => {
            Text("no")
        }
    }
    Text("ok")
}
"#;
        let program = resolve_single(src);
        let sites = controller_calls(&program);
        assert_eq!(
            triples(&sites),
            vec![
                ("", "Stock", "first"),
                ("", "Stock", "arg_source"),
                ("", "Stock", "after_ok"),
                ("", "Stock", "after_err"),
                ("", "Stock", "feed"),
                ("", "Stock", "on_item"),
                ("", "Stock", "on_done"),
                ("", "Stock", "from_helper"),
                ("", "Stock", "in_when"),
                ("", "Stock", "in_for"),
                ("", "Stock", "in_match"),
            ]
        );
    }

    #[test]
    fn shadowing_and_non_controller_injects_excluded() {
        let src = r#"
context Settings {
    dark: Bool = false
}

View Main() {
    inject Stock as stock
    inject Settings as settings
    inject Theme as theme
    on mount => {
        stock.real()
        settings.toggle()
        theme.accent()
    }
    when true {
        var stock = "local"
        on mount => {
            stock.fake()
        }
    }
    on mount => {
        let stock = "shadowed"
        stock.also_fake()
    }
    on mount => {
        stock.ok_with_arm() ok stock => {
            stock.arm_shadowed()
        }
    }
    Text("ok")
}
"#;
        let program = resolve_single(src);
        let sites = controller_calls(&program);
        assert_eq!(
            triples(&sites),
            vec![("", "Stock", "real"), ("", "Stock", "ok_with_arm")]
        );
    }

    #[test]
    fn package_attribution_uses_source_map() {
        let pkg_src = r#"
View Card() {
    inject Api as api
    on mount => api.load()
    Text("card")
}
"#;
        let root_src = r"
use ui

View Main() {
    inject Api as api
    on mount => api.start()
    ui.Card()
}
";
        let mut provider = MemProvider::with_pkg("ui", "ui/src/card.byd", pkg_src);
        let program = resolve_program(
            vec![SourceFile {
                name: "src/main.byd".into(),
                source: root_src.into(),
            }],
            &mut provider,
        );
        let sites = controller_calls(&program);
        assert_eq!(
            triples(&sites),
            vec![("", "Api", "start"), ("ui", "Api", "load")]
        );
    }
}

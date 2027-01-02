//! Strict lowering from checked Byld to a standalone native view.
//! All names in generated Rust come from numeric slots, never user identifiers.

mod action;
mod app;
mod area;
mod callback;
mod canvas;
mod change;
mod collections;
mod color;
mod controller;
mod controller_values;
mod controls;
mod editor;
mod effects;
mod expr;
mod flow;
mod kept;
mod layout;
mod leaving;
mod light;
mod menus;
mod nav;
mod overlay;
mod platform;
mod preview;
mod rust;
mod scroll;
mod shortcut;
mod theme;
mod types;
mod vector_icon;
mod window;

pub use app::App;

// Bound the work rustc performs on a single generated dispatch body.
const HANDLERS_PER_FUNCTION: usize = 32;
// Move large `when` visit bodies behind a non-inlined closure call so debug
// builds do not stack their frames inside one giant function.
const OUTLINE_BRANCH_BYTES: usize = 1024;

use crate::Span;
use crate::diagnostics::CompileError;
use crate::edition::Edition;
use crate::infer::member_span;
use crate::interp::intrinsics::lookup_shared;
use crate::interp::theme::Theme;
use crate::parser::ast::{
    Arg, ElementNode, Expr, LifecycleKind, Member, StrPart, Type, ViewDecl, root_view,
};
use crate::resolve::{ResolvedProgram, line_col};
use crate::symbol::Symbol;
use expr::{ElemKind, Expressions, Kind, ScalarKind, Scope, Value};
use kept::Readers;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

type Failure = (Span, &'static str);

/// The items a list was written with, and whether it still has them: a `let`
/// does, and a `var` only starts from them.
#[derive(Clone, Copy)]
struct ListLiteral<'a> {
    items: &'a [Expr],
    fixed: bool,
}

#[derive(Default)]
struct Bindings<'a> {
    values: Scope<'a>,
    init_values: Scope<'a>,
    writable: HashSet<&'a Symbol>,
    list_literals: HashMap<usize, ListLiteral<'a>>,
    styles: HashMap<&'a Symbol, &'a Expr>,
    shadows: HashMap<&'a Symbol, &'a Expr>,
    slots: HashMap<&'a Symbol, Option<(&'a [Member], usize)>>,
    lets: Vec<usize>,
}

fn copy_ids(ids: &[usize]) -> Vec<usize> {
    let mut out = Vec::with_capacity(ids.len());
    out.extend_from_slice(ids);
    out
}

impl<'a> Bindings<'a> {
    fn child(&self) -> Self {
        self.child_from(&self.init_values)
    }

    /// Child environment for a dynamic scope that mounts later against its
    /// parent's live references rather than its parent's mount-time locals.
    fn child_live(&self) -> Self {
        self.child_from(&self.values)
    }

    fn child_from(&self, init_values: &Scope<'a>) -> Self {
        Self {
            values: self.values.child(),
            init_values: init_values.child(),
            writable: self.writable.iter().copied().collect(),
            list_literals: self
                .list_literals
                .iter()
                .map(|(&slot, &literal)| (slot, literal))
                .collect(),
            styles: self.styles.iter().map(|(&k, &v)| (k, v)).collect(),
            shadows: self.shadows.iter().map(|(&k, &v)| (k, v)).collect(),
            slots: self.slots.iter().map(|(&k, &v)| (k, v)).collect(),
            lets: copy_ids(&self.lets),
        }
    }

    fn snapshot(&self) -> Self {
        self.child_from(&self.init_values)
    }
}

struct LetCode {
    scope: usize,
    local: String,
    rhs_code: usize,
    rhs_copy: bool,
    narrowed: bool,
    /// What it is worked out from, when that is only the states of the view.
    reads: Option<kept::Reads>,
    /// The start of what takes it from where it is kept, and whether it is a list.
    kept: Option<(String, bool)>,
}

impl LetCode {
    fn write_stmt(&self, out: &mut String, x: &Expressions<'_>, on_none: &str) {
        let rhs = x.code_by_id(self.rhs_code);
        if self.narrowed {
            out.push_str("let Some(");
            out.push_str(&self.local);
            out.push_str(") = ");
            // In parentheses: a block cannot stand right before `else`.
            if self.rhs_copy {
                let _ = write!(out, "ByldCopy::byld_copy(&({rhs}))");
            } else {
                let _ = write!(out, "({rhs})");
            }
            let _ = writeln!(out, " else {{ {on_none} }};");
        } else {
            out.push_str("let ");
            out.push_str(&self.local);
            out.push_str(" = ");
            if let Some((take, _)) = &self.kept {
                out.push_str(take);
            }
            // A list may be one the state has, which what is kept outlives.
            let list = matches!(self.kept, Some((_, true))) && !self.rhs_copy;
            if self.rhs_copy {
                let _ = write!(out, "ByldCopy::byld_copy(&({rhs}))");
            } else if list {
                let _ = write!(out, "std::borrow::Cow::Owned(({rhs}).into_owned())");
            } else {
                out.push_str(rhs);
            }
            out.push_str(if self.kept.is_some() { ");\n" } else { ";\n" });
        }
    }
}

struct VarSlot {
    field: String,
    rust_ty: String,
    local: String,
}

enum ScopeKind {
    Root,
    Branch,
    NavCase {
        nav_id: usize,
        case_idx: usize,
    },
    Row {
        freeze: bool,
        iter_code: usize,
        elem: Kind,
        elem_ty: String,
        sync_key: String,
    },
}

enum EffectKind {
    Mount,
    Unmount,
    Timer { every: bool },
    Change,
    MemoryPressure,
    NotificationClick,
    Open,
    Shortcut,
}

struct EffectMeta {
    kind: EffectKind,
    action_code: String,
    dur_setup: String,
    set_timer_code: String,
}

struct ScopeNode {
    parent: Option<usize>,
    kind: ScopeKind,
    vars: Vec<VarSlot>,
    children: Vec<usize>,
    navs: Vec<usize>,
    own_lets: Vec<usize>,
    header_fractions: Vec<usize>,
    controlled_sliders: Vec<usize>,
    effects: Vec<usize>,
    has_effect_subtree: bool,
    has_unmount_subtree: bool,
    /// Whether it is still drawn for a while once it has gone.
    leaves: bool,
    init_stmts: String,
    sync_body: String,
    visit_body: String,
}

impl ScopeNode {
    fn new(parent: Option<usize>, kind: ScopeKind) -> Self {
        Self {
            parent,
            kind,
            vars: Vec::new(),
            children: Vec::new(),
            navs: Vec::new(),
            own_lets: Vec::new(),
            header_fractions: Vec::new(),
            controlled_sliders: Vec::new(),
            effects: Vec::new(),
            has_effect_subtree: false,
            has_unmount_subtree: false,
            leaves: false,
            init_stmts: String::new(),
            sync_body: String::new(),
            visit_body: String::new(),
        }
    }
}

struct RowMeta {
    label_site: usize,
    key: String,
}

/// A context as a view gives it to all it draws: a record nobody can name,
/// kept among the `let`s of that view.
struct Provided<'a> {
    context: &'a Symbol,
    /// The scope the view is mounted in.
    scope: usize,
    live: Value,
    /// The record while that scope mounts.
    init: Value,
    /// The `let`s in sight of the view, which the record reads.
    lets: Vec<usize>,
    /// The `Fn` fields of the context in the provider's live scope.
    live_callbacks: Vec<(&'a Symbol, callback::Runs)>,
    /// The `Fn` fields of the context while the provider mounts.
    init_callbacks: Vec<(&'a Symbol, callback::Runs)>,
}

/// What a caller wrote for a slot reads the names of the caller.
struct SlotEnv<'a> {
    names: Bindings<'a>,
    /// The scope the call is in.
    scope: usize,
    /// The views the call is in, the caller last.
    stack: Vec<&'a Symbol>,
}

#[derive(Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each independent feature controls emission of a different part of the generated module"
)]
struct Model {
    fonts: Vec<String>,
    integers: Vec<String>,
    fields: Vec<(String, String, String)>,
    actions: Vec<(bool, String)>,
    controls: Vec<controls::ControlCode>,
    // Scroll views bound to one variable in a scope share its write-back.
    scroll_controls: HashMap<(usize, String), usize>,
    has_controlled_sliders: bool,
    has_drag_out: bool,
    code_editor: bool,
    platform_events: bool,
    platform_commands: bool,
    has_platform_targets: bool,
    menus: bool,
    windows: bool,
    panels: bool,
    effects: Vec<EffectMeta>,
    collect_effects_fns: String,
    collect_effects_root: String,
    clear_retired_fns: String,
    clear_retired_root: String,
    structs: String,
    sync_fns: String,
    root_children: Vec<(String, String)>,
    root_child_inits: Vec<(String, String)>,
    root_effects_init: String,
    root_init: String,
    sync_root: String,
    visit: String,
    /// Whether a loop has to look for items with the key of an earlier one.
    repeats: bool,
    uses_clock: bool,
    /// The field of the root that keeps the scheme, where the view reads it.
    theme: Option<usize>,
    /// Number of named anchor elements (`as <name>`) registered in this view.
    anchor_count: usize,
    sites: Vec<(&'static str, Span)>,
}

impl Model {
    fn has_dynamic(&self) -> bool {
        !self.root_children.is_empty()
    }
}

/// References to states of elements later in this particular view call.
/// Their touch data can be sampled before drawing, once the target IDs are known.
struct AnchorReads {
    scope: usize,
    start: usize,
    pending: Vec<(Symbol, Span, usize)>,
    layout: Vec<(Symbol, Span, usize, usize)>,
}

struct AnchorEntry<'a> {
    depth: usize,
    name: &'a Symbol,
    id_expr: String,
    on_var: Option<String>,
}

enum VectorSource<'a> {
    Asset(&'a str, Span),
    Path {
        d: &'a str,
        size: (f32, f32),
        span: Span,
    },
}

#[allow(clippy::struct_excessive_bools)]
struct Lower<'a> {
    includes: &'a [String],
    dynamic_vectors: bool,
    vectors: Vec<VectorSource<'a>>,
    vector_slots: HashMap<&'a str, usize>,
    path_slots: HashMap<(&'a str, u32, u32), usize>,
    fields: Vec<Vec<u8>>,
    program: &'a ResolvedProgram,
    expressions: Expressions<'a>,
    model: Model,
    calls: controller::Calls<'a>,
    /// The records made for those of a controller the program declares none for.
    made_records: HashMap<(*const byard_core::bridge::contract::Interface, usize), usize>,
    stack: Vec<&'a Symbol>,
    /// Module-wide cap in addition to the depth limit for branching recursion.
    recursive_calls: usize,
    scopes: Vec<ScopeNode>,
    cur_scope: usize,
    lets: Vec<LetCode>,
    rows_stack: Vec<RowMeta>,
    site: usize,
    /// How many motions there are.
    motions: usize,
    /// Whether what is said now of an element changes where things are.
    laid: bool,
    /// What is known of the rows of the list that comes next.
    rows: Vec<scroll::Rows<'a>>,
    /// The lights in it whose colours are the theme's.
    shines: Vec<byard_core::light::Shine>,
    /// The styles that say what only one element is.
    own_styles: HashSet<&'a Symbol>,
    /// The styles that say how one goes, or none in a program where nothing does.
    leaving_styles: Option<HashSet<&'a Symbol>>,
    passive_tmp: usize,
    passive_depth: usize,
    has_effects: bool,
    has_nav: bool,
    /// Whether an element is drawn by what the pointer or the keyboard is on.
    touched: bool,
    focus_within: bool,
    navs: Vec<nav::NavContainer>,
    var_owners: HashMap<usize, (usize, usize)>,
    /// Each `let` worked out in the one that reads it, and in how many places it is
    /// written there.
    once: Vec<(usize, usize)>,
    /// Whether a state counts its changes.
    holds: bool,
    /// The slot of every state, and whether there is a list in it.
    states: HashMap<String, bool>,
    stores: HashMap<&'a str, (Value, Value)>,
    /// The theme as it is read, and as it is while the view mounts.
    theme: Option<(Value, Value)>,
    slot_envs: Vec<SlotEnv<'a>>,
    layouts: Vec<layout::Call<'a>>,
    /// The contexts provided where the walk is, the nearest last.
    contexts: Vec<Provided<'a>>,
    /// Anchors declared with `as <name>` in the active views and branches.
    anchors: Vec<AnchorEntry<'a>>,
    anchor_reads: Vec<AnchorReads>,
    nav_shared_map: HashMap<usize, (usize, usize)>,
    nav_shared_owners: Vec<(usize, usize, usize)>,
    nav_reflect_ids: HashSet<usize>,
    next_nav_shared: usize,
    flow: flow::Flow,
    /// Whether the statement being compiled is one of a callback, which may
    /// end in a value nobody takes.
    in_callback: bool,
    /// Slot representations discovered while compiling writes.
    hints: SlotHints,
    display_needed: Option<Span>,
    /// What each `var` begins with, by the code that reads it.
    slots: HashMap<usize, Span>,
    /// What a branch of the action being written begins with.
    begins: Option<(Span, String)>,
    /// A slot newly found to hold nothing, e.g. after an out-of-bounds read.
    emptied: Option<Span>,
    /// Scopes that need a generated `byld_find_{id}` helper.
    scope_finders: std::collections::BTreeSet<usize>,
}

/// Emit a standalone model and visitor with no platform dependency.
pub fn emit_rust(program: &ResolvedProgram, theme: &Theme) -> Result<String, String> {
    Ok(compile(program, theme)?.module())
}

/// A checked native view shared by the emitter and the debug map writer.
pub struct CompiledView<'a>(Lower<'a>);

/// Resolve the native slots and actions once for all requested outputs. `theme`
/// is the project's, whose tokens the view has as numbers.
pub fn compile<'a>(
    program: &'a ResolvedProgram,
    theme: &'a Theme,
) -> Result<CompiledView<'a>, String> {
    use crate::vector::{GRID_SIZE, PX_RANGE, generate_path};
    let mut lower = lower_with_scopes(
        program,
        theme,
        &[],
        None,
        false,
        false,
        SlotHints::default(),
    )?;
    for source in &lower.vectors {
        match source {
            VectorSource::Asset(_, span) => {
                return Err(refusal(
                    program,
                    *span,
                    "VectorIcon needs project assets supplied by compile_project",
                ));
            }
            VectorSource::Path { d, size, span } => {
                let field =
                    generate_path(d, *size, GRID_SIZE, PX_RANGE, *span).map_err(|error| {
                        crate::diagnostics::render_short(&[error], &program.source_map)
                    })?;
                lower.fields.push(field.bitmap);
            }
        }
    }
    Ok(CompiledView(lower))
}

/// Lower a project and embed every referenced static vector in its native output.
#[cfg(not(target_family = "wasm"))]
pub fn compile_project<'a>(
    program: &'a ResolvedProgram,
    theme: &'a Theme,
    root: &std::path::Path,
) -> Result<CompiledView<'a>, String> {
    compile_project_with_includes(program, theme, root, &[])
}

/// Compile a project whose dynamic vector handles are closed by
/// the manifest's `[assets.vectors] include` list.
#[cfg(not(target_family = "wasm"))]
pub fn compile_project_with_includes<'a>(
    program: &'a ResolvedProgram,
    theme: &'a Theme,
    root: &std::path::Path,
    includes: &'a [String],
) -> Result<CompiledView<'a>, String> {
    compile_assets(program, theme, includes, None, |name| {
        std::fs::read(root.join(name)).map_err(|e| format!("cannot read vector asset {name}: {e}"))
    })
}

/// Compile against a virtual project, loading each distinct SVG once.
#[cfg(not(target_family = "wasm"))]
pub fn compile_with_vectors<'a>(
    program: &'a ResolvedProgram,
    theme: &'a Theme,
    read: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<CompiledView<'a>, String> {
    compile_assets(program, theme, &[], None, read)
}

/// Compile the selected preview's call instead of the application entry point.
/// Advance the returned view on the preview clock. Its scripted controller
/// replies are isolated from live services and unmatched calls stay pending.
#[cfg(not(target_family = "wasm"))]
pub fn compile_preview_with_vectors<'a>(
    program: &'a ResolvedProgram,
    theme: &'a Theme,
    preview: &'a crate::preview::Preview,
    read: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<CompiledView<'a>, String> {
    compile_assets(program, theme, &[], Some(preview), read)
}

#[cfg(not(target_family = "wasm"))]
fn compile_assets<'a>(
    program: &'a ResolvedProgram,
    theme: &'a Theme,
    includes: &'a [String],
    entry: Option<&'a crate::preview::Preview>,
    mut read: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<CompiledView<'a>, String> {
    use crate::vector::{GRID_SIZE, PX_RANGE, generate, generate_path};
    let mut lower = lower_with_scopes(
        program,
        theme,
        includes,
        entry,
        false,
        true,
        SlotHints::default(),
    )?;
    for source in &lower.vectors {
        let field = match source {
            VectorSource::Asset(name, span) => {
                let bytes = read(name).map_err(|message| refusal(program, *span, &message))?;
                generate(&bytes, GRID_SIZE, PX_RANGE, *span)
            }
            VectorSource::Path { d, size, span } => {
                generate_path(d, *size, GRID_SIZE, PX_RANGE, *span)
            }
        }
        .map_err(|error| crate::diagnostics::render_short(&[error], &program.source_map))?;
        lower.fields.push(field.bitmap);
    }
    Ok(CompiledView(lower))
}

impl CompiledView<'_> {
    /// Project-relative SVG inputs to watch when regenerating the view.
    pub fn vector_paths(&self) -> impl Iterator<Item = &str> {
        self.0.vectors.iter().filter_map(|source| match source {
            VectorSource::Asset(name, _) => Some(*name),
            VectorSource::Path { .. } => None,
        })
    }

    /// Hand the baked fields to a preview without starting a second rasterization.
    #[must_use]
    pub fn into_vector_fields(self) -> Vec<(String, crate::vector::MsdfGlyph)> {
        use crate::vector::{GRID_SIZE, MsdfGlyph, PX_RANGE, canvas_path_key};
        self.0
            .vectors
            .into_iter()
            .zip(self.0.fields)
            .map(|(source, bitmap)| {
                let key = match source {
                    VectorSource::Asset(name, _) => name.to_owned(),
                    VectorSource::Path { d, size, .. } => canvas_path_key(d, size),
                };
                (
                    key,
                    MsdfGlyph {
                        bitmap,
                        width: GRID_SIZE,
                        height: GRID_SIZE,
                        px_range: PX_RANGE,
                    },
                )
            })
            .collect()
    }

    /// Generate the platform-independent Rust model.
    #[must_use]
    pub fn module(&self) -> String {
        rust::emit(&self.0, None)
    }
    /// Whether the generated window host needs the optional code editor.
    #[must_use]
    pub fn uses_code_editor(&self) -> bool {
        self.0.model.code_editor
    }

    /// Whether the standalone host must drain commands on embedded views.
    #[must_use]
    pub fn has_view_commands(&self) -> bool {
        self.0.model.platform_commands
    }

    /// Whether the program declares explicit windows.
    #[must_use]
    pub fn has_windows(&self) -> bool {
        self.0.model.windows
    }

    /// Generate the view for the platform's window, with `APP` and `services()`. A
    /// program with controllers of its own supplies its own main.
    #[must_use]
    pub fn window(&self, app: &App<'_>) -> String {
        rust::emit(&self.0, Some(app))
    }

    /// Generate a whole program, which no controller of the app's own can be in.
    pub fn executable(&self, app: &App<'_>) -> Result<String, String> {
        if let Some(span) = self.0.calls.own {
            return Err(refusal(
                self.0.program,
                span,
                "a controller of the app's own is written in Rust: compile the view in its build script, with `byard_project::native::build_script` (see examples/aot_counter)",
            ));
        }
        Ok(self.window(app))
    }
    /// Build a tab-delimited index of program byte ranges and source locations.
    #[must_use]
    pub fn source_map(&self) -> String {
        let lower = &self.0;
        let program = lower.program;
        let mut result = format!("byard-aot\t{}\t{}\n", rust::SCHEMA, lower.edition());
        for package in &program.packages {
            let _ = writeln!(result, "package\t{package:?}");
        }
        for &(kind, span) in &lower.model.sites {
            if let Some((file, local)) = program.source_map.locate(span) {
                let (line, col) = line_col(&file.source, local.start as usize);
                let _ = writeln!(
                    result,
                    "{kind}\t{}\t{}\t{:?}\t{line}\t{col}",
                    span.start, span.end, file.file
                );
            }
        }
        result
    }
}

#[derive(Default)]
struct SlotHints {
    empty: HashSet<Span>,
    display: HashSet<Span>,
}

fn lower_with_scopes<'a>(
    program: &'a ResolvedProgram,
    theme: &'a Theme,
    includes: &'a [String],
    entry: Option<&'a crate::preview::Preview>,
    controller_scopes: bool,
    translatable: bool,
    hints: SlotHints,
) -> Result<Lower<'a>, String> {
    if let Some(error) = program.errors.iter().find(|e| !e.is_warning()) {
        return Err(program.source_map.render_line(error));
    }
    // The built-in wins everywhere else, so the view is not what is shown.
    if let Some(view) = program
        .views
        .iter()
        .find(|view| lookup_shared(view.name.as_str()).is_some())
    {
        let error = CompileError::IntrinsicShadowed {
            span: view.span,
            name: view.name.as_str().into(),
        };
        return Err(program.source_map.render_line(&error));
    }
    let root = entry
        .map(|preview| &preview.root)
        .or_else(|| root_view(&program.views))
        .ok_or("project: error[aot]: missing entry view")?;
    let calls = controller::Calls::new(program, entry.is_some());
    let anywhere = |counts: &dyn Fn(&Member) -> bool| {
        let mut seen = HashSet::new();
        any_member(
            &root.body,
            &program.views,
            &mut seen,
            &|_| false,
            counts,
            true,
        )
    };
    let has_effects = controller_scopes || anywhere(&is_effect);
    let has_nav = anywhere(&is_nav);
    let leaving_styles = area::named_styles(&program.views, leaving::style_leaves);
    let leaving_styles =
        anywhere(&|member| leaving::leaves(member, &leaving_styles)).then_some(leaving_styles);
    let mut lower = Lower {
        includes,
        dynamic_vectors: false,
        vectors: Vec::new(),
        vector_slots: HashMap::new(),
        path_slots: HashMap::new(),
        fields: Vec::new(),
        program,
        expressions: {
            let exprs = Expressions::new(root, &program.desugared, theme).with_source_size(
                program
                    .source_map
                    .files()
                    .map(|file| file.source.len())
                    .sum(),
            );
            if translatable {
                exprs.with_source_map(&program.source_map)
            } else {
                exprs
            }
        },
        model: Model {
            has_platform_targets: anywhere(
                &|member| matches!(member,Member::Element(el) if el.anchor_name.is_some() && platform::has_commands(el)),
            ),
            ..Model::default()
        },
        calls,
        made_records: HashMap::new(),
        scope_finders: std::collections::BTreeSet::new(),
        stack: Vec::new(),
        recursive_calls: 0,
        scopes: vec![ScopeNode::new(None, ScopeKind::Root)],
        cur_scope: 0,
        lets: Vec::new(),
        rows_stack: Vec::new(),
        site: 0,
        motions: 0,
        laid: false,
        rows: Vec::new(),
        shines: Vec::new(),
        own_styles: area::own_styles(&program.views),
        leaving_styles,
        passive_tmp: 0,
        passive_depth: 0,
        has_effects,
        has_nav,
        touched: false,
        focus_within: false,
        navs: Vec::new(),
        var_owners: HashMap::new(),
        once: Vec::new(),
        holds: false,
        states: HashMap::new(),
        stores: HashMap::new(),
        theme: None,
        slot_envs: Vec::new(),
        layouts: Vec::new(),
        contexts: Vec::new(),
        anchors: Vec::new(),
        anchor_reads: Vec::new(),
        nav_shared_map: HashMap::new(),
        nav_shared_owners: Vec::new(),
        nav_reflect_ids: HashSet::new(),
        next_nav_shared: 0,
        flow: flow::Flow::default(),
        in_callback: false,
        hints,
        display_needed: None,
        slots: HashMap::new(),
        begins: None,
        emptied: None,
    };
    if anywhere(
        &|m| matches!(m, Member::Element(e) if matches!(e.name.as_str(), "MenuBar" | "ContextMenu")),
    ) {
        if anywhere(&|m| matches!(m,Member::Element(e) if e.name.as_str()=="ContextMenu")) {
            lower
                .model
                .fields
                .push(("menu_position".into(), "(f32,f32)".into(), "(0.,0.)".into()));
        }
        lower
            .model
            .fields
            .push(("menu_open".into(), "Option<usize>".into(), "None".into()));
    }
    if lower.leaving_styles.is_some() {
        let (name, ty, init) = leaving::GONE;
        lower
            .model
            .fields
            .push((name.into(), ty.into(), init.into()));
    }
    // Reserve the root field before generating any nested synchronization functions.
    if anywhere(&|m| {
        matches!(m, Member::Element(e) if e.name.as_str()=="Panel")
            || matches!(m,Member::For{iter:Expr::Ident(n,_),..} if n.as_str()=="screens")
    }) {
        let id = lower.expressions.register_screen();
        let ty = format!("std::borrow::Cow<'static,[ByldRec{id}]>");
        lower.scopes[0]
            .init_stmts
            .insert_str(0, "let _if_screens=std::borrow::Cow::Owned(Vec::new());\n");
        lower
            .model
            .fields
            .push(("screens".into(), ty, "_if_screens".into()));
    }
    let lowered = lower
        .component(root, None, &Bindings::default())
        .and_then(|()| lower.expressions.finish_checks());
    if let Err((span, reason)) = lowered {
        // Earlier readers must use the same representation as a later write.
        if lower
            .emptied
            .take()
            .is_some_and(|var| lower.hints.empty.insert(var))
            || lower
                .display_needed
                .take()
                .is_some_and(|var| lower.hints.display.insert(var))
        {
            return lower_with_scopes(
                program,
                theme,
                includes,
                entry,
                controller_scopes,
                translatable,
                lower.hints,
            );
        }
        let known = lower.calls.reason.as_deref();
        let known = known.or(lower.expressions.reason.as_deref());
        return Err(refusal(program, span, known.unwrap_or(reason)));
    }
    // A call inside a row or branch can introduce the first unmount
    // effect after its parent's sync arguments have already been emitted.
    // Regenerate those calls with the effect counter from the start.
    if !has_effects && !lower.model.effects.is_empty() {
        return lower_with_scopes(
            program,
            theme,
            includes,
            entry,
            true,
            translatable,
            lower.hints,
        );
    }
    if let Some(preview) = entry {
        lower
            .calls
            .prepare_preview(preview)
            .map_err(|(span, reason)| refusal(program, span, reason))?;
    }
    if theme.follows_system {
        // Its window takes the system's scheme, whatever the program reads.
        lower.theme_state();
    }
    if lower.keeps_window() {
        let local = "_if_window".to_owned();
        let init = format!("let {local} = Window::default();\n");
        lower.scopes[0].init_stmts.insert_str(0, &init);
        let ty = lower.expressions.rust_type(Kind::Window);
        lower.model.fields.push(("window".to_owned(), ty, local));
    }
    if lower.touched {
        let local = "_if_touch".to_owned();
        let init = format!("let {local} = Touch::default();\n");
        lower.scopes[0].init_stmts.insert_str(0, &init);
        let field = ("touch".to_owned(), "Touch".into(), local);
        lower.model.fields.push(field);
        lower.model.fields.push((
            "focus_path".to_owned(),
            "Vec<Target>".into(),
            "Vec::new()".to_owned(),
        ));
    }
    lower.finalize();
    Ok(lower)
}

fn refusal(program: &ResolvedProgram, span: Span, reason: &str) -> String {
    let location = program.source_map.locate(span).map_or_else(
        || "project".to_owned(),
        |(file, local)| {
            let (line, column) = line_col(&file.source, local.start as usize);
            format!("{}:{line}:{column}", file.file)
        },
    );
    format!("{location}: error[aot]: {reason}")
}

impl<'a> Lower<'a> {
    fn edition(&self) -> &'static str {
        root_view(&self.program.views)
            .map_or(Edition::BASELINE, |root| root.editions.at(root.span))
            .as_str()
    }

    fn ancestors(&self, scope: usize) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut cur = Some(scope);
        while let Some(id) = cur {
            chain.push(id);
            cur = self.scopes[id].parent;
        }
        chain.reverse();
        chain
    }

    fn needs_snapshot(&self, id: usize) -> bool {
        matches!(self.scopes[id].kind, ScopeKind::Row { freeze: true, .. })
            || (self.has_effects && self.scopes[id].has_unmount_subtree)
    }

    fn finalize(&mut self) {
        self.model.uses_clock = self.expressions.uses_clock();
        if !self.model.fields.is_empty() {
            let _ = writeln!(
                self.model.structs,
                "#[allow(dead_code)]\nstruct ByldVars0 {{"
            );
            for (name, ty, _) in &self.model.fields {
                let _ = writeln!(self.model.structs, "    {name}: {ty},");
            }
            self.model.structs.push_str("}\n");
        }
        // Compute bottom-up effect/unmount subtree flags for root and verify non-root scopes.
        let root_has_fx = !self.scopes[0].effects.is_empty()
            || self.scopes[0]
                .children
                .iter()
                .any(|&c| self.scopes[c].has_effect_subtree);
        let root_has_unmount = self.scopes[0]
            .effects
            .iter()
            .any(|&e| matches!(self.model.effects[e].kind, EffectKind::Unmount))
            || self.scopes[0]
                .children
                .iter()
                .any(|&c| self.scopes[c].has_unmount_subtree);
        self.scopes[0].has_effect_subtree = root_has_fx;
        self.scopes[0].has_unmount_subtree = root_has_unmount;
        if !self.scopes[0].effects.is_empty() {
            let mut init = String::from("[");
            for (i, &eid) in self.scopes[0].effects.iter().enumerate() {
                if i > 0 {
                    init.push_str(", ");
                }
                let _ = write!(
                    init,
                    "EffectSlot {{ order: {i}u64, mounted: false, timer: 0, effect: {eid} }}"
                );
            }
            init.push(']');
            self.model.root_effects_init = init;
        }
        let root_children = copy_ids(&self.scopes[0].children);
        for child in root_children {
            if matches!(self.scopes[child].kind, ScopeKind::NavCase { .. }) {
                continue;
            }
            let (field, ty, init) = self.scope_field_desc(child);
            self.model.root_children.push((field, ty));
            self.model.root_child_inits.push((
                match &self.scopes[child].kind {
                    ScopeKind::Branch => format!("b_{child}"),
                    ScopeKind::Row { .. } => format!("r_{child}"),
                    ScopeKind::Root | ScopeKind::NavCase { .. } => unreachable!(),
                },
                init,
            ));
        }
        let root_navs = copy_ids(&self.scopes[0].navs);
        for nid in root_navs {
            self.model
                .root_children
                .push((format!("n_{nid}"), format!("ByldNav{nid}")));
            self.model
                .root_child_inits
                .push((format!("n_{nid}"), format!("ByldNav{nid}::new()")));
        }
        self.model.root_init = std::mem::take(&mut self.scopes[0].init_stmts);
        self.model.visit = std::mem::take(&mut self.scopes[0].visit_body);
        if self.model.has_dynamic() {
            let mut sync_root = String::new();
            let reflect = self.reflect_stmts(0);
            if !reflect.is_empty() {
                sync_root.push_str("{\n");
            }
            if !self.model.integers.is_empty() {
                sync_root.push_str("let _rstate = &self.state;\n");
            }
            if !self.model.fields.is_empty() {
                sync_root.push_str("let _rvars = &self.vars;\n");
            }
            sync_root.push_str("let _next_token = &mut self.next_token;\n");
            if self.has_effects {
                sync_root.push_str("let _next_effect = &mut self.next_effect;\n");
            }
            if self.has_nav {
                sync_root.push_str("let _rns = &mut self.navs;\n");
            }
            sync_root.push_str(&self.scopes[0].sync_body);
            if !reflect.is_empty() {
                sync_root.push_str("}\n");
                sync_root.push_str(&reflect);
            }
            if !self.nav_reflect_ids.is_empty() {
                if self.has_deep_links() {
                    sync_root.push_str("self.navs.deep_link = None;\n");
                }
                sync_root
                    .push_str("if std::mem::take(&mut self.navs.again) { self.sync_rows(); }\n");
            }
            self.model.sync_root = sync_root;
        }
        // Emit structs for all non-root scopes.
        for id in 1..self.scopes.len() {
            if !self.scopes[id].vars.is_empty() {
                let _ = writeln!(
                    self.model.structs,
                    "#[allow(dead_code)]\nstruct ByldVars{id} {{"
                );
                for var in &self.scopes[id].vars {
                    let _ = writeln!(self.model.structs, "    {}: {},", var.field, var.rust_ty);
                }
                self.model.structs.push_str("}\n");
            }
            match &self.scopes[id].kind {
                ScopeKind::Branch | ScopeKind::NavCase { .. } => {
                    let _ = writeln!(
                        self.model.structs,
                        "#[allow(dead_code)]\nstruct ByldBranch{id} {{\n    token: usize,"
                    );
                    if self.scopes[id].leaves {
                        let texts = "    texts: std::cell::RefCell<ByldTexts>,\n";
                        self.model.structs.push_str(texts);
                    }
                }
                ScopeKind::Row { elem_ty, .. } => {
                    let _ = writeln!(
                        self.model.structs,
                        "#[allow(dead_code)]\nstruct ByldRow{id} {{"
                    );
                    if (self.has_effects && self.scopes[id].has_effect_subtree) || self.has_nav {
                        let _ = writeln!(self.model.structs, "    token: usize,");
                    }
                    if self.scopes[id].leaves {
                        self.model
                            .structs
                            .push_str("    texts: std::cell::RefCell<ByldTexts>,\n");
                    }
                    if self.needs_snapshot(id) {
                        let _ = writeln!(
                            self.model.structs,
                            "    snap_item: {elem_ty},\n    snap_idx: i64,"
                        );
                    }
                }
                ScopeKind::Root => unreachable!(),
            }
            if !self.scopes[id].vars.is_empty() {
                let _ = writeln!(self.model.structs, "    vars: ByldVars{id},");
            }
            for slot in &self.scopes[id].header_fractions {
                let _ = writeln!(
                    self.model.structs,
                    "    fraction_{slot}: std::cell::Cell<f64>,"
                );
            }
            for slider in &self.scopes[id].controlled_sliders {
                let _ = writeln!(
                    self.model.structs,
                    "    slider_{slider}: std::cell::Cell<Option<(f64, f64)>>,"
                );
            }
            if !self.scopes[id].effects.is_empty() {
                let _ = writeln!(
                    self.model.structs,
                    "    effects: [EffectSlot; {}],",
                    self.scopes[id].effects.len()
                );
            }
            for &child in &self.scopes[id].children {
                if matches!(self.scopes[child].kind, ScopeKind::NavCase { .. }) {
                    continue;
                }
                let (field, ty, _) = self.scope_field_desc(child);
                let _ = writeln!(self.model.structs, "    {field}: {ty},");
            }
            for &nid in &self.scopes[id].navs {
                let _ = writeln!(self.model.structs, "    n_{nid}: ByldNav{nid},");
            }
            self.model.structs.push_str("}\n");
        }
        if self.has_nav {
            self.emit_nav_structs();
        }
        if self.has_effects {
            self.emit_effect_walkers();
        }
    }

    fn reflect_stmts(&self, scope_id: usize) -> String {
        let mut out = String::new();
        for &(owner, ns_id, slot_idx) in &self.nav_shared_owners {
            if owner != scope_id || !self.nav_reflect_ids.contains(&ns_id) {
                continue;
            }
            if owner == 0 {
                let _ = writeln!(
                    out,
                    "if let Some(_p) = self.navs.shared.get_mut(&({ns_id}usize, 0usize)).and_then(|s| s.reflected.take()) {{ *self.vars.f{slot_idx} = Str::Owned(_p); self.navs.again = true; }}"
                );
            } else {
                let _ = writeln!(
                    out,
                    "if let Some(_p) = _rns.shared.get_mut(&({ns_id}usize, _tok_{owner})).and_then(|s| s.reflected.take()) {{ *_s{owner}.vars.v{slot_idx} = Str::Owned(_p); _rns.again = true; }}"
                );
            }
        }
        out
    }

    fn emit_effect_walkers(&mut self) {
        for id in 1..self.scopes.len() {
            if !self.scopes[id].has_effect_subtree {
                continue;
            }
            let self_tok = match self.scopes[id].kind {
                ScopeKind::Branch | ScopeKind::NavCase { .. } | ScopeKind::Row { .. } => {
                    format!("_s{id}.token")
                }
                ScopeKind::Root => unreachable!(),
            };
            let _ = writeln!(
                self.model.collect_effects_fns,
                "#[allow(dead_code, unused_variables)]\nfn byld_collect_{id}(_s{id}: &mut Byld{}{id}, _live: bool, _unmounted: &mut Vec<(u64, usize, usize, u64)>, _mounted: &mut Vec<(u64, usize, usize)>) {{",
                match self.scopes[id].kind {
                    ScopeKind::Branch | ScopeKind::NavCase { .. } => "Branch",
                    ScopeKind::Row { .. } => "Row",
                    ScopeKind::Root => unreachable!(),
                }
            );
            if !self.scopes[id].effects.is_empty() {
                let _ = writeln!(
                    self.model.collect_effects_fns,
                    "for _slot in &mut _s{id}.effects {{ byld_collect_slot(_slot, {self_tok}, _live, _unmounted, _mounted); }}"
                );
            }
            for &child in &self.scopes[id].children {
                if !self.scopes[child].has_effect_subtree {
                    continue;
                }
                match self.scopes[child].kind {
                    ScopeKind::Branch => {
                        let _ = writeln!(
                            self.model.collect_effects_fns,
                            "if let Some(_cs) = _s{id}.b_{child}.state.as_mut() {{ byld_collect_{child}(_cs, _live && _s{id}.b_{child}.mounted, _unmounted, _mounted); }}"
                        );
                    }
                    ScopeKind::Row { .. } => {
                        let _ = writeln!(
                            self.model.collect_effects_fns,
                            "for _cs in &mut _s{id}.r_{child}.state {{ byld_collect_{child}(_cs, _live, _unmounted, _mounted); }}\nfor (_, _cs, ..) in &mut _s{id}.r_{child}.retired {{ byld_collect_{child}(_cs, false, _unmounted, _mounted); }}"
                        );
                    }
                    ScopeKind::NavCase { .. } => {}
                    ScopeKind::Root => unreachable!(),
                }
            }
            for &nid in &self.scopes[id].navs {
                if !self.navs[nid]
                    .cases
                    .iter()
                    .any(|c| self.scopes[c.scope_id].has_effect_subtree)
                {
                    continue;
                }
                let _ = writeln!(
                    self.model.collect_effects_fns,
                    "let mut _on = _s{id}.n_{nid}.on_screen();\nfor (_ei, _ne) in _s{id}.n_{nid}.entries.iter_mut().enumerate() {{\nlet _elive = _live && _on.clone().any(|_at| _at == _ei);\nmatch &mut _ne.body {{"
                );
                for (ci, c) in self.navs[nid].cases.iter().enumerate() {
                    let sid = c.scope_id;
                    if self.scopes[sid].has_effect_subtree {
                        let _ = writeln!(
                            self.model.collect_effects_fns,
                            "ByldNavBody{nid}::C{ci}(_cs, _) => byld_collect_{sid}(_cs, _elive, _unmounted, _mounted),"
                        );
                    } else {
                        let _ = writeln!(
                            self.model.collect_effects_fns,
                            "ByldNavBody{nid}::C{ci}(_, _) => {{}},"
                        );
                    }
                }
                self.model.collect_effects_fns.push_str("}\n}\n");
                let _ = writeln!(
                    self.model.collect_effects_fns,
                    "for _ne in &mut _s{id}.n_{nid}.retired {{\nmatch &mut _ne.body {{"
                );
                for (ci, c) in self.navs[nid].cases.iter().enumerate() {
                    let sid = c.scope_id;
                    if self.scopes[sid].has_effect_subtree {
                        let _ = writeln!(
                            self.model.collect_effects_fns,
                            "ByldNavBody{nid}::C{ci}(_cs, _) => byld_collect_{sid}(_cs, false, _unmounted, _mounted),"
                        );
                    } else {
                        let _ = writeln!(
                            self.model.collect_effects_fns,
                            "ByldNavBody{nid}::C{ci}(_, _) => {{}},"
                        );
                    }
                }
                self.model.collect_effects_fns.push_str("}\n}\n");
            }
            self.model.collect_effects_fns.push_str("}\n");
            let has_row_in_subtree = self.scope_has_row_with_effects(id);
            if has_row_in_subtree {
                let _ = writeln!(
                    self.model.clear_retired_fns,
                    "#[allow(dead_code, unused_variables)]\nfn byld_clear_retired_{id}(_s{id}: &mut Byld{}{id}) {{",
                    match self.scopes[id].kind {
                        ScopeKind::Branch | ScopeKind::NavCase { .. } => "Branch",
                        ScopeKind::Row { .. } => "Row",
                        ScopeKind::Root => unreachable!(),
                    }
                );
                for &child in &self.scopes[id].children {
                    if !self.scope_has_row_with_effects(child) {
                        continue;
                    }
                    match self.scopes[child].kind {
                        ScopeKind::Branch => {
                            let _ = writeln!(
                                self.model.clear_retired_fns,
                                "if let Some(_cs) = _s{id}.b_{child}.state.as_mut() {{ byld_clear_retired_{child}(_cs); }}"
                            );
                        }
                        ScopeKind::Row { .. } => {
                            // An exiting row loses its effects immediately, but keeps its
                            // snapshot until the host acknowledges the animation.
                            let cleanup = if self.scopes[child].leaves {
                                format!(
                                    "for (_, _cs, _) in &mut _s{id}.r_{child}.retired {{ byld_clear_retired_{child}(_cs); }}"
                                )
                            } else {
                                format!("_s{id}.r_{child}.retired.clear();")
                            };
                            let _ = writeln!(
                                self.model.clear_retired_fns,
                                "for _cs in &mut _s{id}.r_{child}.state {{ byld_clear_retired_{child}(_cs); }}\n{cleanup}"
                            );
                        }
                        ScopeKind::NavCase { .. } => {}
                        ScopeKind::Root => unreachable!(),
                    }
                }
                for &nid in &self.scopes[id].navs {
                    if !self.navs[nid]
                        .cases
                        .iter()
                        .any(|c| self.scopes[c.scope_id].has_effect_subtree)
                    {
                        continue;
                    }
                    let any_nested = self.navs[nid]
                        .cases
                        .iter()
                        .any(|c| self.scope_has_row_with_effects(c.scope_id));
                    if any_nested {
                        let _ = writeln!(
                            self.model.clear_retired_fns,
                            "for _ne in &mut _s{id}.n_{nid}.entries {{\nmatch &mut _ne.body {{"
                        );
                        for (ci, c) in self.navs[nid].cases.iter().enumerate() {
                            let sid = c.scope_id;
                            if self.scope_has_row_with_effects(sid) {
                                let _ = writeln!(
                                    self.model.clear_retired_fns,
                                    "ByldNavBody{nid}::C{ci}(_cs, _) => byld_clear_retired_{sid}(_cs),"
                                );
                            } else {
                                let _ = writeln!(
                                    self.model.clear_retired_fns,
                                    "ByldNavBody{nid}::C{ci}(_, _) => {{}},"
                                );
                            }
                        }
                        self.model.clear_retired_fns.push_str("}\n}\n");
                    }
                    let _ = writeln!(
                        self.model.clear_retired_fns,
                        "_s{id}.n_{nid}.retired.clear();"
                    );
                }
                self.model.clear_retired_fns.push_str("}\n");
            }
        }
        if !self.scopes[0].effects.is_empty() {
            self.model.collect_effects_root.push_str(
                "for _slot in &mut self.effects { byld_collect_slot(_slot, 0, true, _unmounted, _mounted); }\n",
            );
        }
        for &child in &self.scopes[0].children {
            if !self.scopes[child].has_effect_subtree {
                continue;
            }
            match self.scopes[child].kind {
                ScopeKind::Branch => {
                    let _ = writeln!(
                        self.model.collect_effects_root,
                        "if let Some(_cs) = self.b_{child}.state.as_mut() {{ byld_collect_{child}(_cs, self.b_{child}.mounted, _unmounted, _mounted); }}"
                    );
                }
                ScopeKind::Row { .. } => {
                    let _ = writeln!(
                        self.model.collect_effects_root,
                        "for _cs in &mut self.r_{child}.state {{ byld_collect_{child}(_cs, true, _unmounted, _mounted); }}\nfor (_, _cs, ..) in &mut self.r_{child}.retired {{ byld_collect_{child}(_cs, false, _unmounted, _mounted); }}"
                    );
                }
                ScopeKind::NavCase { .. } => {}
                ScopeKind::Root => unreachable!(),
            }
        }
        for &nid in &self.scopes[0].navs {
            if !self.navs[nid]
                .cases
                .iter()
                .any(|c| self.scopes[c.scope_id].has_effect_subtree)
            {
                continue;
            }
            let _ = writeln!(
                self.model.collect_effects_root,
                "let mut _on = self.n_{nid}.on_screen();\nfor (_ei, _ne) in self.n_{nid}.entries.iter_mut().enumerate() {{\nlet _elive = _on.clone().any(|_at| _at == _ei);\nmatch &mut _ne.body {{"
            );
            for (ci, c) in self.navs[nid].cases.iter().enumerate() {
                let sid = c.scope_id;
                if self.scopes[sid].has_effect_subtree {
                    let _ = writeln!(
                        self.model.collect_effects_root,
                        "ByldNavBody{nid}::C{ci}(_cs, _) => byld_collect_{sid}(_cs, _elive, _unmounted, _mounted),"
                    );
                } else {
                    let _ = writeln!(
                        self.model.collect_effects_root,
                        "ByldNavBody{nid}::C{ci}(_, _) => {{}},"
                    );
                }
            }
            self.model.collect_effects_root.push_str("}\n}\n");
            let _ = writeln!(
                self.model.collect_effects_root,
                "for _ne in &mut self.n_{nid}.retired {{\nmatch &mut _ne.body {{"
            );
            for (ci, c) in self.navs[nid].cases.iter().enumerate() {
                let sid = c.scope_id;
                if self.scopes[sid].has_effect_subtree {
                    let _ = writeln!(
                        self.model.collect_effects_root,
                        "ByldNavBody{nid}::C{ci}(_cs, _) => byld_collect_{sid}(_cs, false, _unmounted, _mounted),"
                    );
                } else {
                    let _ = writeln!(
                        self.model.collect_effects_root,
                        "ByldNavBody{nid}::C{ci}(_, _) => {{}},"
                    );
                }
            }
            self.model.collect_effects_root.push_str("}\n}\n");
        }
        for &child in &self.scopes[0].children {
            if !self.scope_has_row_with_effects(child) {
                continue;
            }
            match self.scopes[child].kind {
                ScopeKind::Branch => {
                    let _ = writeln!(
                        self.model.clear_retired_root,
                        "if let Some(_cs) = self.b_{child}.state.as_mut() {{ byld_clear_retired_{child}(_cs); }}"
                    );
                }
                ScopeKind::Row { .. } => {
                    // An exiting row loses its effects immediately, but keeps its
                    // snapshot until the host acknowledges the animation.
                    let cleanup = if self.scopes[child].leaves {
                        format!(
                            "for (_, _cs, _) in &mut self.r_{child}.retired {{ byld_clear_retired_{child}(_cs); }}"
                        )
                    } else {
                        format!("self.r_{child}.retired.clear();")
                    };
                    let _ = writeln!(
                        self.model.clear_retired_root,
                        "for _cs in &mut self.r_{child}.state {{ byld_clear_retired_{child}(_cs); }}\n{cleanup}"
                    );
                }
                ScopeKind::NavCase { .. } => {}
                ScopeKind::Root => unreachable!(),
            }
        }
        for &nid in &self.scopes[0].navs {
            if !self.navs[nid]
                .cases
                .iter()
                .any(|c| self.scopes[c.scope_id].has_effect_subtree)
            {
                continue;
            }
            let any_nested = self.navs[nid]
                .cases
                .iter()
                .any(|c| self.scope_has_row_with_effects(c.scope_id));
            if any_nested {
                let _ = writeln!(
                    self.model.clear_retired_root,
                    "for _ne in &mut self.n_{nid}.entries {{\nmatch &mut _ne.body {{"
                );
                for (ci, c) in self.navs[nid].cases.iter().enumerate() {
                    let sid = c.scope_id;
                    if self.scope_has_row_with_effects(sid) {
                        let _ = writeln!(
                            self.model.clear_retired_root,
                            "ByldNavBody{nid}::C{ci}(_cs, _) => byld_clear_retired_{sid}(_cs),"
                        );
                    } else {
                        let _ = writeln!(
                            self.model.clear_retired_root,
                            "ByldNavBody{nid}::C{ci}(_, _) => {{}},"
                        );
                    }
                }
                self.model.clear_retired_root.push_str("}\n}\n");
            }
            let _ = writeln!(
                self.model.clear_retired_root,
                "self.n_{nid}.retired.clear();"
            );
        }
    }

    fn scope_has_row_with_effects(&self, id: usize) -> bool {
        if matches!(self.scopes[id].kind, ScopeKind::Row { .. })
            && self.scopes[id].has_effect_subtree
        {
            return true;
        }
        if self.scopes[id].navs.iter().any(|&nid| {
            self.navs[nid]
                .cases
                .iter()
                .any(|c| self.scopes[c.scope_id].has_effect_subtree)
        }) {
            return true;
        }
        self.scopes[id]
            .children
            .iter()
            .any(|&c| self.scope_has_row_with_effects(c))
    }

    fn scope_field_desc(&self, id: usize) -> (String, String, String) {
        match &self.scopes[id].kind {
            ScopeKind::Branch => (
                format!("b_{id}"),
                format!("WhenState<ByldBranch{id}>"),
                "WhenState::new()".to_owned(),
            ),
            ScopeKind::Row { .. } if self.scopes[id].leaves => (
                format!("r_{id}"),
                format!("LeavingRows<ByldRow{id}>"),
                "LeavingRows::new()".to_owned(),
            ),
            ScopeKind::Row { .. } => (
                format!("r_{id}"),
                format!("Rows<ByldRow{id}>"),
                "Rows::new()".to_owned(),
            ),
            ScopeKind::Root | ScopeKind::NavCase { .. } => unreachable!(),
        }
    }

    fn scope_struct_init(&self, id: usize, with_token: bool) -> String {
        let mut out = match &self.scopes[id].kind {
            ScopeKind::Branch | ScopeKind::NavCase { .. } => format!("ByldBranch{id} {{"),
            ScopeKind::Row { .. } => format!("ByldRow{id} {{"),
            ScopeKind::Root => unreachable!(),
        };
        if with_token
            || (self.has_effects && self.scopes[id].has_effect_subtree)
            || (self.has_nav && matches!(self.scopes[id].kind, ScopeKind::Row { .. }))
        {
            out.push_str(" token: _tok,");
        }
        if self.scopes[id].leaves {
            out.push_str(" texts: std::cell::RefCell::default(),");
        }
        if matches!(self.scopes[id].kind, ScopeKind::Row { .. }) && self.needs_snapshot(id) {
            let _ = write!(out, " snap_item: _snap_init_{id}, snap_idx: _idx_{id},");
        }
        if !self.scopes[id].vars.is_empty() {
            let _ = write!(out, " vars: ByldVars{id} {{");
            for var in &self.scopes[id].vars {
                let _ = write!(out, " {}: {},", var.field, var.local);
            }
            out.push_str(" },");
        }
        for slot in &self.scopes[id].header_fractions {
            let _ = write!(out, " fraction_{slot}: std::cell::Cell::new(0.0),");
        }
        for slider in &self.scopes[id].controlled_sliders {
            let _ = write!(out, " slider_{slider}: std::cell::Cell::new(None),");
        }
        if !self.scopes[id].effects.is_empty() {
            out.push_str(" effects: [");
            for (i, &eid) in self.scopes[id].effects.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(
                    out,
                    "EffectSlot {{ order: {{ let _o = *_next_effect; *_next_effect += 1; _o }}, mounted: false, timer: 0, effect: {eid} }}"
                );
            }
            out.push_str("],");
        }
        for &child in &self.scopes[id].children {
            if matches!(self.scopes[child].kind, ScopeKind::NavCase { .. }) {
                continue;
            }
            let (field, _, init) = self.scope_field_desc(child);
            let _ = write!(out, " {field}: {init},");
        }
        for &nid in &self.scopes[id].navs {
            let _ = write!(out, " n_{nid}: ByldNav{nid}::new(),");
        }
        out.push_str(" }");
        out
    }

    fn sync_call_args(&self, parent_scope: usize) -> String {
        let mut args = String::from("_next_token");
        if self.has_effects {
            args.push_str(", _next_effect");
        }
        if self.has_nav {
            args.push_str(", _rns");
        }
        if !self.model.integers.is_empty() {
            args.push_str(", _rstate");
        }
        if !self.model.fields.is_empty() {
            args.push_str(", _rvars");
        }
        for anc in self.ancestors(parent_scope) {
            if anc == 0 {
                continue;
            }
            if self.has_nav {
                let _ = write!(args, ", _tok_{anc}");
            }
            if matches!(self.scopes[anc].kind, ScopeKind::Row { .. }) {
                let _ = write!(args, ", _item_{anc}, _idx_{anc}");
            }
            if matches!(self.scopes[anc].kind, ScopeKind::NavCase { .. }) {
                let _ = write!(args, ", _route_{anc}");
            }
            if !self.scopes[anc].vars.is_empty() {
                let _ = write!(args, ", _v{anc}");
            }
        }
        args
    }

    fn sync_fn_params(&self, parent_scope: usize) -> String {
        let mut params = String::from("_next_token: &mut usize");
        if self.has_effects {
            params.push_str(", _next_effect: &mut u64");
        }
        if self.has_nav {
            params.push_str(", _rns: &mut ByldNavs");
        }
        if !self.model.integers.is_empty() {
            params.push_str(", _rstate: &ByldState");
        }
        if !self.model.fields.is_empty() {
            params.push_str(", _rvars: &ByldVars0");
        }
        for anc in self.ancestors(parent_scope) {
            if anc == 0 {
                continue;
            }
            if self.has_nav {
                let _ = write!(params, ", _tok_{anc}: usize");
            }
            if let ScopeKind::Row { elem_ty, .. } = &self.scopes[anc].kind {
                let _ = write!(params, ", _item_{anc}: &{elem_ty}, _idx_{anc}: i64");
            }
            if let ScopeKind::NavCase { nav_id, case_idx } = self.scopes[anc].kind {
                let route_rec = self.navs[nav_id].cases[case_idx].route_rec_id;
                let _ = write!(params, ", _route_{anc}: &ByldRec{route_rec}");
            }
            if !self.scopes[anc].vars.is_empty() {
                let _ = write!(params, ", _v{anc}: &ByldVars{anc}");
            }
        }
        params
    }

    // A sync walk needs the locals feeding reconciliation and initial state,
    // including their dependencies. Locals used only to draw stay in visit.
    fn sync_lets<'s, const N: usize>(
        &'s self,
        id: usize,
        parent: &[usize],
        extra: [&'s str; N],
    ) -> BTreeSet<usize> {
        let scope = &self.scopes[id];
        let mut visible = parent.to_vec();
        visible.extend_from_slice(&scope.own_lets);
        visible.sort_unstable();
        let code = [scope.init_stmts.as_str(), scope.sync_body.as_str()];
        flow::reads(
            code.into_iter().chain(extra),
            &visible,
            &self.lets,
            &self.expressions,
        )
    }

    fn emit_sync_branch(&mut self, id: usize, parent_scope: usize, parent_lets: &[usize]) {
        let params = self.sync_fn_params(parent_scope);
        let has_vars = !self.scopes[id].vars.is_empty();
        let has_children = !self.scopes[id].children.is_empty() || !self.scopes[id].navs.is_empty();
        let reflect = self.reflect_stmts(id);
        let _ = writeln!(
            self.model.sync_fns,
            "#[allow(dead_code, unused_variables, unused_mut, unused_parens, clippy::too_many_arguments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]\nfn byld_sync_{id}(_branch: &mut WhenState<ByldBranch{id}>, {params}) {{"
        );
        let init_struct = self.scope_struct_init(id, true);
        let read = self.sync_lets(id, parent_lets, [&init_struct, &reflect]);
        for &lid in parent_lets.iter().filter(|lid| read.contains(*lid)) {
            self.lets[lid].write_stmt(
                &mut self.model.sync_fns,
                &self.expressions,
                "unreachable!()",
            );
        }
        // One that comes back starts again from its first values, as a view
        // whose `when` was false does, unless it had not gone yet.
        let kept = if self.scopes[id].leaves {
            "!std::mem::take(&mut _branch.leaving) && !_branch.mounted"
        } else {
            "!_branch.mounted"
        };
        let _ = writeln!(
            self.model.sync_fns,
            "if {kept} || _branch.state.is_none() {{\nlet _tok = *_next_token;\n*_next_token += 1;"
        );
        self.model.sync_fns.push_str(&self.scopes[id].init_stmts);
        let _ = writeln!(
            self.model.sync_fns,
            "_branch.state = Some(Box::new({init_struct}));\n}}"
        );
        self.model.sync_fns.push_str("_branch.mounted = true;\n");
        if has_children || !reflect.is_empty() {
            let _ = writeln!(
                self.model.sync_fns,
                "if let Some(_s{id}) = _branch.state.as_mut() {{"
            );
            if self.has_nav {
                let _ = writeln!(self.model.sync_fns, "let _tok_{id} = _s{id}.token;");
            }
            if has_children {
                self.model.sync_fns.push_str("{\n");
                if has_vars {
                    let _ = writeln!(self.model.sync_fns, "let _v{id} = &_s{id}.vars;");
                }
                for &lid in self.scopes[id]
                    .own_lets
                    .iter()
                    .filter(|lid| read.contains(*lid))
                {
                    self.lets[lid].write_stmt(
                        &mut self.model.sync_fns,
                        &self.expressions,
                        "unreachable!()",
                    );
                }
                self.model.sync_fns.push_str(&self.scopes[id].sync_body);
                self.model.sync_fns.push_str("}\n");
            }
            self.model.sync_fns.push_str(&reflect);
            self.model.sync_fns.push_str("}\n");
        }
        self.model.sync_fns.push_str("}\n");
    }

    fn emit_sync_row(
        &mut self,
        id: usize,
        parent_scope: usize,
        parent_lets: &[usize],
        computed_key: Option<&str>,
    ) {
        let sync_key_tmp = match &mut self.scopes[id].kind {
            ScopeKind::Row { sync_key, .. } => std::mem::take(sync_key),
            _ => unreachable!(),
        };
        let ScopeKind::Row {
            iter_code, elem, ..
        } = self.scopes[id].kind
        else {
            unreachable!()
        };
        let params = self.sync_fn_params(parent_scope);
        let has_vars = !self.scopes[id].vars.is_empty();
        let snapshot = self.needs_snapshot(id);
        let need_copy = if snapshot {
            let c = self.expressions.needs_copy(elem);
            if c {
                self.expressions.mark_traits();
            }
            c
        } else {
            false
        };
        let (_, rows_ty, _) = self.scope_field_desc(id);
        let _ = writeln!(
            self.model.sync_fns,
            "#[allow(dead_code, unused_variables, unused_mut, unused_parens, clippy::too_many_arguments, clippy::double_parens, clippy::unreadable_literal, clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::needless_borrow, clippy::redundant_closure_call, clippy::used_underscore_binding, clippy::no_effect_underscore_binding)]\nfn byld_sync_{id}(_rows: &mut {rows_ty}, {params}) {{"
        );
        let init_struct = self.scope_struct_init(id, false);
        let reflect = self.reflect_stmts(id);
        let read = self.sync_lets(
            id,
            parent_lets,
            [
                self.expressions.code_by_id(iter_code),
                &sync_key_tmp,
                computed_key.unwrap_or_default(),
                &init_struct,
                &reflect,
            ],
        );
        for &lid in parent_lets.iter().filter(|lid| read.contains(*lid)) {
            self.lets[lid].write_stmt(
                &mut self.model.sync_fns,
                &self.expressions,
                "unreachable!()",
            );
        }
        let _ = writeln!(
            self.model.sync_fns,
            "let _items_{id} = &({});",
            self.expressions.code_by_id(iter_code)
        );
        if let Some(code) = computed_key {
            // The key callback borrows strings until reconciliation finishes.
            // Keep computed keys alive without changing direct field lookups.
            let _ = writeln!(
                self.model.sync_fns,
                "let _keys_{id}: Vec<_> = _items_{id}.iter().map(|_item_{id}| {code}).collect();"
            );
        }
        if self.has_effects || self.has_nav || self.scopes[id].leaves {
            let gone = if self.scopes[id].leaves {
                "&_rvars.gone, "
            } else {
                ""
            };
            let _ = writeln!(
                self.model.sync_fns,
                "_rows.sync({gone}_next_token, _items_{id}, |_at, item| {sync_key_tmp}, |_ri_{id}, _item_{id}, _tok| {{\nlet _idx_{id} = _ri_{id} as i64;"
            );
        } else {
            let _ = writeln!(
                self.model.sync_fns,
                "_rows.sync(_next_token, _items_{id}, |_at, item| {sync_key_tmp}, |_ri_{id}, _item_{id}| {{\nlet _idx_{id} = _ri_{id} as i64;"
            );
        }
        if let ScopeKind::Row { sync_key, .. } = &mut self.scopes[id].kind {
            *sync_key = sync_key_tmp;
        }
        if snapshot {
            if need_copy {
                let _ = writeln!(
                    self.model.sync_fns,
                    "let _snap_init_{id} = ByldCopy::byld_copy(_item_{id});"
                );
            } else {
                let _ = writeln!(self.model.sync_fns, "let _snap_init_{id} = *_item_{id};");
            }
        }
        self.model.sync_fns.push_str(&self.scopes[id].init_stmts);
        let _ = writeln!(self.model.sync_fns, "{init_struct}\n}});");
        if snapshot {
            let _ = writeln!(
                self.model.sync_fns,
                "for (ri_{id}, &(ii_{id}, _)) in _rows.visible.iter().enumerate() {{"
            );
            if need_copy {
                let _ = writeln!(
                    self.model.sync_fns,
                    "_rows.state[ri_{id}].snap_item = ByldCopy::byld_copy(&_items_{id}[ii_{id}]);"
                );
            } else {
                let _ = writeln!(
                    self.model.sync_fns,
                    "_rows.state[ri_{id}].snap_item = _items_{id}[ii_{id}];"
                );
            }
            let _ = writeln!(
                self.model.sync_fns,
                "_rows.state[ri_{id}].snap_idx = ri_{id} as i64;\n}}"
            );
        }
        let has_children = !self.scopes[id].children.is_empty() || !self.scopes[id].navs.is_empty();
        if has_children || !reflect.is_empty() {
            let _ = writeln!(
                self.model.sync_fns,
                "for (ri_{id}, &(ii_{id}, _tok_{id})) in _rows.visible.iter().enumerate() {{\nlet _s{id} = &mut _rows.state[ri_{id}];"
            );
            if has_children {
                self.model.sync_fns.push_str("{\n");
                if has_vars {
                    let _ = writeln!(self.model.sync_fns, "let _v{id} = &_s{id}.vars;");
                }
                let _ = writeln!(
                    self.model.sync_fns,
                    "let _item_{id} = &_items_{id}[ii_{id}];\nlet _idx_{id} = ri_{id} as i64;"
                );
                for &lid in self.scopes[id]
                    .own_lets
                    .iter()
                    .filter(|lid| read.contains(*lid))
                {
                    self.lets[lid].write_stmt(
                        &mut self.model.sync_fns,
                        &self.expressions,
                        "unreachable!()",
                    );
                }
                self.model.sync_fns.push_str(&self.scopes[id].sync_body);
                self.model.sync_fns.push_str("}\n");
            }
            self.model.sync_fns.push_str(&reflect);
            self.model.sync_fns.push_str("}\n");
        }
        self.model.sync_fns.push_str("}\n");
    }

    /// Only expand a direct recursive edge with a single known, strictly
    /// decreasing nonnegative integer. A callback, slot or live binding cannot
    /// serve as the termination proof.
    fn countdown(
        &self,
        view: &ViewDecl,
        call: Option<&ElementNode>,
        parent: &Bindings<'_>,
    ) -> bool {
        let ([param], Some(call)) = (view.params.as_slice(), call) else {
            return false;
        };
        let [arg] = call.content.as_slice() else {
            return false;
        };
        if param.bind || param.optional || arg.bind || !call.children.is_empty() {
            return false;
        }
        let Expr::Binary {
            op: crate::parser::ast::BinOp::Sub,
            lhs,
            rhs,
            ..
        } = &arg.value
        else {
            return false;
        };
        let (Expr::Ident(name, _), Expr::IntLit(step, _)) = (lhs.as_ref(), rhs.as_ref()) else {
            return false;
        };
        name == &param.name
            && *step > 0
            && parent
                .values
                .get(name)
                .and_then(|v| self.expressions.fixed_int(*v))
                .is_some_and(|n| n >= *step)
    }

    fn component(
        &mut self,
        view: &'a ViewDecl,
        call: Option<&'a ElementNode>,
        parent: &Bindings<'a>,
    ) -> Result<(), Failure> {
        let depth_error = (view.span, "recursive or excessively nested view");
        if self.stack.len() >= 64 {
            return Err(depth_error);
        }
        if self.stack.contains(&&view.name) {
            if self.stack.last() != Some(&&view.name)
                || self
                    .stack
                    .iter()
                    .rev()
                    .take_while(|name| ***name == view.name)
                    .count()
                    >= 8
                || self.recursive_calls >= 128
                || !self.countdown(view, call, parent)
            {
                return Err(depth_error);
            }
            self.recursive_calls += 1;
        }
        let outer_anchors = self.anchors.len();
        self.anchor_reads.push(AnchorReads {
            scope: self.cur_scope,
            start: self.scopes[self.cur_scope].visit_body.len(),
            pending: Vec::new(),
            layout: Vec::new(),
        });
        self.stack.push(&view.name);
        self.model.sites.push(("view", view.span));
        let mut env = Bindings {
            lets: copy_ids(&parent.lets),
            ..Bindings::default()
        };
        self.bind_window(&mut env);
        let args = call.map_or(&[][..], |el| el.content.as_slice());
        if args.len() > view.params.len() {
            return Err((view.span, "too many component arguments"));
        }
        let sole_bind = view.params.iter().filter(|param| param.bind).count() == 1;
        let mut positional = args.iter().filter(|arg| arg.name.is_none());
        let mut frame = None;
        for param in &view.params {
            let is_content = param.name.as_str() == crate::interp::eval::RESERVED_CONTENT;
            let is_slot_type =
                matches!(&param.ty, Some(Type::Named { name, .. }) if name.as_str() == "Slot");
            if is_content || is_slot_type {
                let slot_val = if is_content
                    && let Some(el) = call
                    && !el.children.is_empty()
                {
                    Some((el.children.as_slice(), self.keep_slot_env(parent)))
                } else if let Some(arg) = args.iter().find(|a| a.name.as_ref() == Some(&param.name))
                {
                    match &arg.value {
                        Expr::SlotBlock { members, .. } => {
                            Some((members.as_slice(), self.keep_slot_env(parent)))
                        }
                        Expr::Ident(n, _) if n.as_str() == "none" => None,
                        Expr::Ident(id, _) if parent.slots.contains_key(id) => {
                            parent.slots.get(id).copied().flatten()
                        }
                        _ => return Err((arg.span, "expected a slot block or none")),
                    }
                } else if is_content
                    || param.optional
                    || matches!(&param.default, Some(Expr::Ident(n, _)) if n.as_str() == "none")
                {
                    None
                } else {
                    return Err((param.span, "missing slot argument"));
                };
                env.values.insert_slot(&param.name, slot_val.is_some());
                env.init_values.insert_slot(&param.name, slot_val.is_some());
                env.slots.insert(&param.name, slot_val);
                continue;
            }
            if matches!(param.ty, Some(Type::Function { .. })) {
                // A callback is always given by name.
                let arg = args.iter().find(|a| a.name.as_ref() == Some(&param.name));
                self.callback_param(param, arg, parent, &mut env, &mut frame)?;
                continue;
            }
            let position = if param.bind { None } else { positional.next() };
            let arg = args
                .iter()
                .find(|a| {
                    a.name.as_ref() == Some(&param.name)
                        || (sole_bind
                            && param.bind
                            && a.name.as_ref().is_some_and(|name| name.as_str() == "bind"))
                })
                .or(position);
            let mut expected = param
                .ty
                .as_ref()
                .map(|ty| self.expressions.val_type_from_type(ty))
                .transpose()?;
            if param.optional
                && let Some(ty) = &mut expected
            {
                ty.optional = true;
            }
            let (value, init_value) = if let Some(arg) = arg {
                if param.bind {
                    let Expr::Ident(name, _) = &arg.value else {
                        return Err((param.span, "expected a state binding"));
                    };
                    let binding = arg.bind
                        || (sole_bind && arg.name.as_ref().is_some_and(|n| n.as_str() == "bind"));
                    if !binding || !parent.writable.contains(name) {
                        return Err((param.span, "expected a writable binding"));
                    }
                    env.writable.insert(&param.name);
                }
                let val = self
                    .expressions
                    .compile_in(&arg.value, &parent.values, expected)?;
                let val = self.expressions.coerce(val, expected);
                if param.bind && !val.place {
                    return Err((param.span, "writable binding must preserve the state type"));
                }
                if param.bind
                    && let Some(&literal) = parent.list_literals.get(&val.code)
                {
                    env.list_literals.insert(val.code, literal);
                }
                let init_val =
                    self.expressions
                        .compile_in(&arg.value, &parent.init_values, expected)?;
                let init_val = self.expressions.coerce(init_val, expected);
                if !param.bind {
                    self.expressions
                        .keep_bounds(&arg.value, &parent.values, &[val, init_val]);
                }
                (val, init_val)
            } else if let Some(default) = &param.default {
                if param.bind {
                    self.state(&param.name, default, param.ty.as_ref(), &mut env, true)?;
                    continue;
                }
                let val = self
                    .expressions
                    .compile_in(default, &env.values, expected)?;
                let val = self.expressions.coerce(val, expected);
                let init_val = self
                    .expressions
                    .compile_in(default, &env.init_values, expected)?;
                let init_val = self.expressions.coerce(init_val, expected);
                self.expressions
                    .keep_bounds(default, &env.values, &[val, init_val]);
                (val, init_val)
            } else if param.optional
                && let Some(ty) = expected
            {
                let v = self.expressions.none(ty.kind);
                (v, v)
            } else {
                return Err((param.span, "missing component argument"));
            };
            // What may be missing and was let through is an item of a list, which
            // is nothing past its end.
            self.expressions.check_val_type(
                value,
                param.ty.as_ref(),
                param.optional || value.optional,
            )?;
            env.values.insert(&param.name, value);
            env.init_values.insert(&param.name, init_value);
        }
        for member in &view.body {
            match member {
                // Eagerly binding either end would read an uninitialized slot.
                // The checker still rejects any cycle with an outside reader.
                Member::Let { span, .. } if self.program.desugared.unused_cycles.contains(span) => {
                }
                Member::Inject {
                    ty: Type::Named { name, .. },
                    name: alias,
                    span,
                } => {
                    let declared = root_view(&self.program.views).and_then(|root| {
                        root.records
                            .iter()
                            .position(|r| r.context && r.name == *name)
                            .map(|at| (at, root.records[at].store))
                    });
                    match declared {
                        Some((at, true)) => self.bind_store(at, alias, *span, &mut env)?,
                        Some((at, false)) => {
                            self.inject_context(at, name, alias, *span, &mut env)?;
                        }
                        None if name.as_str() == "Theme" => self.bind_theme(alias, &mut env),
                        None => self.check_controller(name, *span)?,
                    }
                }
                Member::Var { name, init, ty, .. } => {
                    self.state(name, init, ty.as_ref(), &mut env, true)?;
                }
                Member::Let {
                    name,
                    init,
                    ty: None,
                    ..
                } if matches!(init, Expr::StyleValue { .. } | Expr::Merge { .. })
                    || matches!(init, Expr::Ident(id, _) if env.styles.contains_key(id)) =>
                {
                    layout::check_style_expr(init, &env, &mut HashSet::new())?;
                    env.shadows.remove(name);
                    env.styles.insert(name, init);
                }
                Member::Let {
                    name,
                    init,
                    ty: None,
                    ..
                } if effects::is_shadow_expr(init, &env.shadows) => {
                    let bound = match init {
                        Expr::Ident(id, _) => env.shadows.get(id).copied().unwrap_or(init),
                        _ => init,
                    };
                    env.styles.remove(name);
                    env.shadows.insert(name, bound);
                }
                Member::Let {
                    name,
                    init:
                        Expr::Lambda {
                            params,
                            types,
                            body,
                            slot: None,
                            ..
                        },
                    ..
                } => {
                    let action = self.expressions.named_action(params, types, body)?;
                    env.writable.remove(name);
                    env.styles.remove(name);
                    env.shadows.remove(name);
                    env.values.insert_callback(name, action);
                    env.init_values.insert_callback(name, action);
                }
                Member::Fn {
                    name,
                    type_params,
                    params,
                    ret,
                    body,
                    ..
                } => {
                    let action = self.expressions.view_fn(
                        params,
                        ret.as_ref(),
                        body,
                        !type_params.is_empty(),
                    )?;
                    env.writable.remove(name);
                    env.styles.remove(name);
                    env.shadows.remove(name);
                    env.values.insert_callback(name, action);
                    env.init_values.insert_callback(name, action);
                }
                Member::Let { name, init, ty, .. } => {
                    env.styles.remove(name);
                    env.shadows.remove(name);
                    // A wholly untracked let samples its initializer once per
                    // mount, before lifecycle actions can change its inputs.
                    if let Expr::Call { callee, args, .. } = init
                        && matches!(callee.as_ref(), Expr::Ident(id, _) if id.as_str() == "untrack")
                        && let [arg] = args.as_slice()
                    {
                        self.state(name, &arg.value, ty.as_ref(), &mut env, false)?;
                        continue;
                    }
                    let readers = self.readers(view, name.as_str());
                    self.bind_let(
                        name,
                        init,
                        ty.as_ref(),
                        &mut env,
                        readers,
                        self.passive_depth == 0,
                    )?;
                }
                _ => {}
            }
        }
        // What is provided is worked out among all the view declares, and what
        // is drawn comes after both, wherever each is written.
        let outer = self.contexts.len();
        for member in &view.body {
            if let Member::Provide {
                ty: Type::Named { name, .. },
                fields,
                span,
            } = member
            {
                self.provide_context(name, fields, *span, &mut env)?;
            }
        }
        let before = self.layouts.len();
        if let Some(element) = call {
            self.call_layout(element, view, parent)?;
        }
        for member in &view.body {
            if !matches!(
                member,
                Member::Inject {
                    ty: Type::Named { .. },
                    ..
                } | Member::Var { .. }
                    | Member::Let { .. }
                    | Member::Fn { .. }
                    | Member::Style { .. }
                    | Member::Provide {
                        ty: Type::Named { .. },
                        ..
                    }
            ) {
                self.member(member, &env)?;
            }
        }
        if let Some(reads) = self.anchor_reads.pop() {
            if let Some((_, span, _)) = reads.pending.first() {
                return Err((*span, "state target must be mounted in the same view scope"));
            }
            if let Some((_, span, _, _)) = reads.layout.first() {
                return Err((*span, "unknown anchor name in anchor_to"));
            }
        }
        self.layouts.truncate(before);
        self.contexts.truncate(outer);
        let depth = self.stack.len();
        // A slot can introduce an anchor in the caller while its callee is open.
        let mut index = 0;
        self.anchors.retain(|entry| {
            let keep = index < outer_anchors || entry.depth < depth;
            index += 1;
            keep
        });
        self.stack.pop();
        Ok(())
    }

    fn keep_slot_env(&mut self, caller: &Bindings<'a>) -> usize {
        // The view called is on the walk already, and is no part of its caller.
        let callers = self.stack.len().saturating_sub(1);
        self.slot_envs.push(SlotEnv {
            names: caller.snapshot(),
            scope: self.cur_scope,
            stack: self.stack[..callers].to_vec(),
        });
        self.slot_envs.len() - 1
    }

    /// Draws what the caller wrote for a slot, where the view called puts it.
    fn slot(&mut self, members: &'a [Member], slot: usize) -> Result<(), Failure> {
        let mut names = self.slot_names(slot);
        let callers = std::mem::take(&mut self.slot_envs[slot].stack);
        // What is in the slot belongs to the caller: a view may be in one of its
        // own slots, and is in itself only when its body has it.
        let suspended = self.anchor_reads.split_off(callers.len());
        let callee = std::mem::replace(&mut self.stack, callers);
        let result = self.branch_members(members, &mut names, None, self.passive_depth == 0);
        self.slot_envs[slot].stack = std::mem::replace(&mut self.stack, callee);
        self.anchor_reads.extend(suspended);
        result
    }

    /// The names of the caller where a slot of its is drawn. What it mounts
    /// there may read the contexts of the views in between, so what those read
    /// is in sight as well.
    fn slot_names(&self, slot: usize) -> Bindings<'a> {
        let SlotEnv { names, scope, .. } = &self.slot_envs[slot];
        let mut names = if *scope == self.cur_scope {
            names.snapshot()
        } else {
            // The caller mounted before this scope does.
            names.child_live()
        };
        for context in &self.contexts {
            names.lets.extend_from_slice(&context.lets);
        }
        // One reads only those before it.
        names.lets.sort_unstable();
        names.lets.dedup();
        names
    }

    /// `provide Name(field: value, …)`, in the view whose names are `env`.
    fn provide_context(
        &mut self,
        name: &'a Symbol,
        written: &'a [Arg],
        span: Span,
        env: &mut Bindings<'a>,
    ) -> Result<(), Failure> {
        let at = root_view(&self.program.views)
            .and_then(|root| {
                root.records
                    .iter()
                    .position(|r| r.context && !r.store && r.name == *name)
            })
            .ok_or((span, "unknown context"))?;
        let (live, init) = self.context_record(at, written, span, env)?;
        let (live_callbacks, init_callbacks) = self.context_callbacks(at, written, span, env)?;
        self.contexts.push(Provided {
            context: name,
            scope: self.cur_scope,
            live,
            init,
            lets: copy_ids(&env.lets),
            live_callbacks,
            init_callbacks,
        });
        Ok(())
    }

    /// `inject Name as alias`: the record of the nearest view that provides it,
    /// or one of its defaults.
    fn inject_context(
        &mut self,
        decl_index: usize,
        name: &Symbol,
        alias: &'a Symbol,
        span: Span,
        env: &mut Bindings<'a>,
    ) -> Result<(), Failure> {
        let given = self.contexts.iter().rev().find(|c| c.context == name);
        let (live, init, live_callbacks, init_callbacks) = match given {
            Some(c) if c.scope == self.cur_scope => (
                c.live,
                c.init,
                c.live_callbacks.clone(),
                c.init_callbacks.clone(),
            ),
            Some(c) => (
                c.live,
                c.live,
                c.live_callbacks.clone(),
                c.live_callbacks.clone(),
            ),
            None => {
                let (live, init) = self.context_record(decl_index, &[], span, env)?;
                let (live_callbacks, init_callbacks) =
                    self.context_callbacks(decl_index, &[], span, env)?;
                (live, init, live_callbacks, init_callbacks)
            }
        };
        env.writable.remove(alias);
        env.values.insert(alias, live);
        env.init_values.insert(alias, init);
        env.values.insert_context_callbacks(alias, live_callbacks);
        env.init_values
            .insert_context_callbacks(alias, init_callbacks);
        Ok(())
    }

    /// Keeps a record of a context among the `let`s of `env`: what is `written`
    /// for its fields, and the defaults of the others. Gives where it is read
    /// from, and where while the scope mounts.
    fn context_record(
        &mut self,
        decl_index: usize,
        written: &[Arg],
        span: Span,
        env: &mut Bindings<'a>,
    ) -> Result<(Value, Value), Failure> {
        let (rec, literal) =
            self.expressions
                .context_literal(decl_index, written, &env.values, span)?;
        let value = self.expressions.value(Kind::Record(rec), literal);
        let (let_id, live) = self.hold_let(value, Readers::Any);
        let mut init = live;
        if self.passive_depth == 0 {
            let (rec, literal) =
                self.expressions
                    .context_literal(decl_index, written, &env.init_values, span)?;
            let value = self.expressions.value(Kind::Record(rec), literal);
            init = self.hold_init(let_id, value, Readers::Any, env);
        }
        Ok((live, init))
    }

    fn bind_store(
        &mut self,
        decl_index: usize,
        alias: &'a Symbol,
        span: Span,
        env: &mut Bindings<'a>,
    ) -> Result<(), Failure> {
        let Some(root) = root_view(&self.program.views) else {
            return Err((span, "missing entry view"));
        };
        let store_name = root.records[decl_index].name.as_str();
        let (live, init) = if let Some(&pair) = self.stores.get(store_name) {
            pair
        } else {
            let (rec_id, init_literal) =
                self.expressions.register_store_record(decl_index, span)?;
            let id = self.model.fields.len();
            let field_name = format!("f{id}");
            let local = format!("_if_{id}");
            let _ = writeln!(self.scopes[0].init_stmts, "let {local} = {init_literal};");
            let rust_ty = self.expressions.rust_type(Kind::Record(rec_id));
            let record = self.expressions.value(Kind::Record(rec_id), "");
            let slot = format!("_rvars.f{id}");
            let (place, rust_ty, local) = self.keep_state(&slot, record, (rust_ty, local));
            self.model.fields.push((field_name, rust_ty, local));
            let live = self.expressions.place(Kind::Record(rec_id), place);
            let init = self
                .expressions
                .place(Kind::Record(rec_id), format!("_if_{id}"));
            self.stores.insert(store_name, (live, init));
            (live, init)
        };
        env.writable.insert(alias);
        self.see(alias, (live, init), env);
        Ok(())
    }

    /// Has `name` be a state of the program, which is `live` once the program
    /// is there and `init` while it starts. What mounts later finds it there.
    fn see(&self, name: &'a Symbol, (live, init): (Value, Value), env: &mut Bindings<'a>) {
        let starts = self.cur_scope == 0;
        env.values.insert(name, live);
        env.init_values
            .insert(name, if starts { init } else { live });
    }

    fn bind_let(
        &mut self,
        name: &'a Symbol,
        init: &'a Expr,
        ty: Option<&Type>,
        env: &mut Bindings<'a>,
        readers: Readers,
        in_dynamic_scope: bool,
    ) -> Result<(), Failure> {
        let expected = ty
            .filter(|t| expr::bare_list_optional(t).is_none())
            .map(|t| self.expressions.val_type_from_type(t))
            .transpose()?;
        let value = self
            .expressions
            .binding_value(init, &env.values, ty, expected)?;
        if value.kind == Kind::None {
            return Err((init.span(), "none binding requires an optional type"));
        }
        let (let_id, live_val) = self.hold_let(value, readers);
        self.expressions.remember_tag(init, live_val);
        let readers = match readers {
            Readers::Once(_) if live_val.place => Readers::Any,
            readers => readers,
        };
        if expected.is_none_or(|ty| ty.kind == Kind::Int) {
            self.expressions.keep_bounds(init, &env.values, &[live_val]);
        }
        env.writable.remove(name);
        env.values
            .insert(name, live_val.with_decimal(value.decimal));
        if in_dynamic_scope {
            let init_val = self
                .expressions
                .binding_value(init, &env.init_values, ty, expected)?;
            let init_place = self.hold_init(let_id, init_val, readers, env);
            self.expressions.remember_tag(init, init_place);
            if expected.is_none_or(|ty| ty.kind == Kind::Int) {
                self.expressions
                    .keep_bounds(init, &env.init_values, &[init_place]);
            }
            env.init_values.insert(name, init_place);
        } else {
            // Passive branches have no mount phase. A component in a slot
            // reads the same narrowed value in both environments.
            env.init_values
                .insert(name, live_val.with_decimal(value.decimal));
        }
        if let Expr::Array(items, _) = init {
            let fixed = true;
            env.list_literals
                .insert(live_val.code, ListLiteral { items, fixed });
        }
        Ok(())
    }

    /// Gives `value` a local of its own in the current scope, one that ends the
    /// walk when a branch is only there while it holds something, and that is only
    /// written in the `let` that reads it when it is a list for that one alone.
    fn hold_let(&mut self, value: Value, readers: Readers) -> (usize, Value) {
        let value = self.take_in(value);
        let narrowed = readers == Readers::Narrowed;
        let let_id = self.lets.len();
        let local = format!("_l{let_id}");
        let rhs_copy = value.place && self.expressions.needs_copy(value.kind);
        if rhs_copy {
            self.expressions.mark_traits();
        }
        let reads = self.reads_of(self.expressions.code(value));
        let list = matches!(value.kind, Kind::List(_)) && !value.optional;
        if let Readers::Once(places) = readers
            && list
            && !value.place
            && reads.as_ref().is_some_and(|reads| reads.list)
        {
            self.once.push((let_id, places));
            let live = self.expressions.value(value.kind, &*local);
            self.lets.push(LetCode {
                scope: self.cur_scope,
                local,
                rhs_code: value.code,
                rhs_copy: false,
                narrowed: false,
                reads,
                kept: None,
            });
            return (let_id, live);
        }
        let kept = if narrowed {
            None
        } else {
            self.keep_let(value, reads.as_ref())
        };
        let place = if kept.is_some() {
            format!("(*{local})")
        } else {
            String::from(&*local)
        };
        let entry = LetCode {
            scope: self.cur_scope,
            local,
            rhs_code: value.code,
            rhs_copy,
            narrowed,
            reads,
            kept: kept.map(|take| (take, list)),
        };
        entry.write_stmt(
            &mut self.scopes[self.cur_scope].visit_body,
            &self.expressions,
            "unreachable!()",
        );
        let live_val = if value.optional && !narrowed {
            self.expressions.place_opt(value.kind, place)
        } else {
            self.expressions.place(value.kind, place)
        };
        self.lets.push(entry);
        (let_id, live_val)
    }

    /// The local of `let_id` while its scope mounts, which is `value`, and puts
    /// it in sight of what mounts under `env`.
    fn hold_init(
        &mut self,
        let_id: usize,
        value: Value,
        readers: Readers,
        env: &mut Bindings<'a>,
    ) -> Value {
        let narrowed = readers == Readers::Narrowed;
        let local = format!("_il{let_id}");
        let value = self.take_in_init(value);
        let owned = self.expressions.owned(value);
        let init = &mut self.scopes[self.cur_scope].init_stmts;
        if narrowed {
            let _ = writeln!(
                init,
                "let Some({local}) = ({owned}) else {{ unreachable!() }};"
            );
        } else {
            let _ = writeln!(init, "let {local} = {owned};");
        }
        if let Readers::Once(_) = readers {
            return self.expressions.value(value.kind, local);
        }
        env.lets.push(let_id);
        self.scopes[self.cur_scope].own_lets.push(let_id);
        if value.optional && !narrowed {
            self.expressions.place_opt(value.kind, local)
        } else {
            self.expressions.place(value.kind, local)
        }
    }

    fn state(
        &mut self,
        name: &'a Symbol,
        init: &'a Expr,
        ty: Option<&Type>,
        env: &mut Bindings<'a>,
        writable: bool,
    ) -> Result<(), Failure> {
        if writable {
            self.model.sites.push(("state", init.span()));
        }
        let expected = ty
            .filter(|t| expr::bare_list_optional(t).is_none())
            .map(|t| self.expressions.val_type_from_type(t))
            .transpose()?;
        let value = self
            .expressions
            .binding_value(init, &env.init_values, ty, expected)?;
        if value.kind == Kind::None && ty.is_none() {
            // No value type to store yet. Keep the known absence in both
            // environments. A write still requires a declared optional type.
            env.writable.remove(name);
            env.values.insert(name, value);
            env.init_values.insert(name, value);
            return Ok(());
        }
        let value = if self.hints.empty.contains(&init.span()) {
            let maybe = expr::ValType {
                kind: value.kind,
                optional: true,
            };
            self.expressions.coerce(value, Some(maybe))
        } else {
            value
        };
        let cur = self.cur_scope;
        let rust_ty = self.expressions.rust_value_type(value.kind, value.optional);
        let owned = self.expressions.owned(value);
        let (live_place, init_local, owner_slot) = if cur == 0 {
            // Only mutable integer slots belong to the public state snapshot.
            if writable && value.kind == Kind::Int && !value.optional {
                let slot = self.model.integers.len();
                let local = format!("_iv_{slot}");
                let _ = writeln!(self.scopes[0].init_stmts, "let {local} = {owned};");
                self.model.integers.push(local);
                let place = format!("_rstate[{slot}]");
                self.states.insert(String::from(&*place), false);
                (place, format!("_iv_{slot}"), None)
            } else {
                let id = self.model.fields.len();
                let field_name = format!("f{id}");
                let local = format!("_if_{id}");
                let _ = writeln!(self.scopes[0].init_stmts, "let {local} = {owned};");
                let slot = format!("_rvars.f{id}");
                let (place, rust_ty, local) = self.keep_state(&slot, value, (rust_ty, local));
                self.model.fields.push((field_name, rust_ty, local));
                (
                    place,
                    format!("_if_{id}"),
                    (value.kind == Kind::Str && !value.optional).then_some(id),
                )
            }
        } else {
            let slot = self.scopes[cur].vars.len();
            let field = format!("v{slot}");
            let local = format!("_iv_{cur}_{slot}");
            let _ = writeln!(self.scopes[cur].init_stmts, "let {local} = {owned};");
            let at = format!("_v{cur}.v{slot}");
            let (place, rust_ty, local) = self.keep_state(&at, value, (rust_ty, local));
            self.scopes[cur].vars.push(VarSlot {
                field,
                rust_ty,
                local,
            });
            (
                place,
                format!("_iv_{cur}_{slot}"),
                (value.kind == Kind::Str && !value.optional).then_some(slot),
            )
        };
        let slot_val = if value.optional {
            self.expressions.place_opt(value.kind, live_place)
        } else {
            self.expressions.place(value.kind, live_place)
        };
        if let Some(slot_idx) = owner_slot {
            self.var_owners.insert(slot_val.code, (cur, slot_idx));
        }
        self.slots.insert(slot_val.code, init.span());
        if self.hints.display.contains(&init.span()) {
            // Keep the integer snapshot, with a display override only while a
            // legacy untyped reply holds something other than an integer.
            let id = self.model.fields.len();
            self.model
                .fields
                .push((format!("f{id}"), "Option<String>".into(), "None".into()));
            self.expressions.display_fields.insert(slot_val.code, id);
        }
        let init_val = if value.optional {
            self.expressions.place_opt(value.kind, init_local)
        } else {
            self.expressions.place(value.kind, init_local)
        };
        if matches!(value.kind, Kind::List(_))
            && !value.optional
            && let Expr::Array(items, _) = init
        {
            let fixed = false;
            env.list_literals
                .insert(slot_val.code, ListLiteral { items, fixed });
        }
        if writable {
            env.writable.insert(name);
        } else {
            env.writable.remove(name);
        }
        env.values.insert(name, slot_val);
        env.init_values.insert(name, init_val);
        Ok(())
    }

    fn member(&mut self, member: &'a Member, env: &Bindings<'a>) -> Result<(), Failure> {
        if self.model.sites.len() > 65536
            || self.scopes[self.cur_scope].visit_body.len() > 8 * 1024 * 1024
        {
            return Err((member_span(member), "compiled view exceeds expansion limit"));
        }
        self.model.sites.push(("node", member_span(member)));
        match member {
            Member::Element(el)
                if matches!(
                    el.name.as_str(),
                    "Row" | "Column" | "Box" | "ZStack" | "Clip" | "Grid" | "Canvas" | "ScrollView"
                ) =>
            {
                self.container(el, env)?;
            }
            Member::Element(el) if matches!(el.name.as_str(), "Window" | "Panel") => {
                self.native_window(el, env)?;
            }
            Member::Element(el) if el.name.as_str() == "CodeEditor" => self.code_editor(el, env)?,
            Member::Element(el) if el.declaration.is_some() || platform::linked(el).is_some() => {
                self.platform_view(el, env)?;
            }
            Member::Element(el) if el.name.as_str() == "MenuBar" => self.menu_bar(el, env)?,
            Member::Element(el) if el.name.as_str() == "Overlay" => self.overlay(el, env)?,
            Member::Element(el) if el.name.as_str() == "Image" => self.image(el, env)?,
            Member::Element(el) if el.name.as_str() == "VectorIcon" => {
                self.vector_icon(el, env)?;
            }
            Member::Element(el) if el.name.as_str() == "Spacer" => {
                if !el.content.is_empty()
                    || el.action.is_some()
                    || el.anchor_name.is_some()
                    || !el.children.is_empty()
                {
                    return Err((el.span, "expected a bare Spacer"));
                }
                let props = self.props(el, layout::Role::Spacer, env)?;
                let node = props.sent(|props| format!("send(Node::Spacer {{ props: {props} }});"));
                self.scopes[self.cur_scope].visit_body.push_str(&node);
            }
            Member::Element(el) if el.name.as_str() == "Text" => {
                self.label(el, env)?;
            }
            Member::Element(el) if el.name.as_str() == "Button" => {
                if !el.content.is_empty() || el.children.is_empty() {
                    self.label(el, env)?;
                } else {
                    self.container(el, env)?;
                }
            }
            Member::Element(el) if matches!(el.name.as_str(), "NavStack" | "NavHost") => {
                self.lower_nav(el, env)?;
            }
            Member::Element(el)
                if matches!(
                    el.name.as_str(),
                    "TextField" | "Toggle" | "Checkbox" | "RadioButton" | "Slider"
                ) =>
            {
                self.control(el, env)?;
            }
            Member::Element(el)
                if el.attrs.is_empty()
                    && el.content.is_empty()
                    && el.children.is_empty()
                    && el.anchor_name.is_none()
                    && el.action.is_none()
                    && env.slots.contains_key(&el.name) =>
            {
                if let Some(Some((members, caller_idx))) = env.slots.get(&el.name).copied() {
                    self.slot(members, caller_idx)?;
                }
            }
            Member::Element(el)
                if el.action.is_none() && self.program.views.iter().any(|v| v.name == el.name) =>
            {
                let Some(view) = self.program.views.iter().find(|v| v.name == el.name) else {
                    return Err((el.span, "unsupported native element"));
                };
                if !el.children.is_empty()
                    && !view
                        .params
                        .iter()
                        .any(|p| p.name.as_str() == crate::interp::eval::RESERVED_CONTENT)
                {
                    return Err((el.span, "view does not accept child content"));
                }
                self.component(view, Some(el), env)?;
            }
            Member::When {
                binding: None,
                cond,
                then,
                els,
                ..
            } => {
                self.lower_when(cond, then, els.as_deref(), env)?;
            }
            Member::For {
                var,
                index,
                iter,
                key,
                body,
                ..
            } => {
                self.lower_for(var, index.as_ref(), iter, key.as_ref(), body, env)?;
            }
            Member::Lifecycle {
                kind,
                binding: None,
                action,
                span,
            } if matches!(kind, LifecycleKind::Mount | LifecycleKind::Unmount) => {
                self.lower_lifecycle(*kind, action, *span, env)?;
            }
            Member::Lifecycle {
                kind: kind @ (LifecycleKind::NotificationClick | LifecycleKind::Open),
                binding,
                action,
                span,
            } => {
                self.lower_system_event(
                    matches!(kind, LifecycleKind::Open),
                    binding.as_ref(),
                    action,
                    *span,
                    env,
                )?;
            }
            Member::Lifecycle { span, .. } => {
                return Err((*span, "unsupported lifecycle event in native view"));
            }
            Member::MemoryPressure {
                param,
                action,
                span,
                ..
            } => {
                self.lower_memory_pressure(param, action, *span, env)?;
            }
            Member::Timer {
                every,
                dur,
                action,
                span,
            } => {
                self.lower_timer(*every, dur, action, *span, env)?;
            }
            Member::Change {
                watched,
                action,
                span,
            } => self.lower_change(watched, action, *span, env)?,
            Member::Shortcut {
                chord,
                chord_span,
                attrs,
                action,
                span,
            } => self.lower_shortcut(chord, *chord_span, attrs, action, *span, env)?,
            _ => {
                return Err((
                    member_span(member),
                    "expected a native element, when, lifecycle, timer or for item in [strings] key item",
                ));
            }
        }
        Ok(())
    }

    /// A navigation target or branch predicate runs outside visit(), where
    /// the local bindings normally live. Emit only its dependencies.
    fn sync_bindings(&self, env: &Bindings<'_>, expression: &str) -> String {
        let mut required = Vec::new();
        let mut reads = vec![expression];
        for &id in env.lets.iter().rev() {
            let binding = &self.lets[id];
            if reads.iter().any(|expr| {
                expr.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .any(|word| word == binding.local)
            }) {
                required.push(id);
                reads.push(self.expressions.code_by_id(binding.rhs_code));
            }
        }
        let mut sync = String::from("{\n");
        for id in required.into_iter().rev() {
            self.lets[id].write_stmt(&mut sync, &self.expressions, "unreachable!()");
        }
        sync
    }

    fn lower_when(
        &mut self,
        cond: &'a Expr,
        then: &'a [Member],
        els: Option<&'a [Member]>,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        let test = self.expressions.compile_in(cond, &env.values, None)?;
        if test.kind != Kind::Bool {
            return Err((cond.span(), "expected a Boolean condition"));
        }
        let test_code = self.expressions.code(test);
        // Whether a callback was given is known here, and settles which branch
        // there is. One with effects stays a branch, for they run in its turn.
        let settled = self
            .expressions
            .known(test)
            .or_else(|| self.expressions.fixed_guard(cond, &env.values))
            .map(|holds| if holds { then } else { els.unwrap_or_default() });
        let cond_expr = if test.optional {
            format!("matches!({test_code}, Some(true))")
        } else if settled.is_some() {
            "true".into()
        } else {
            format!("({test_code})")
        };
        if let Some(members) = settled
            && !self.any_in(members, env, &is_effect)
        {
            let mut local = env.child();
            let dynamic = self.passive_depth == 0;
            return self.branch_members(members, &mut local, None, dynamic);
        }
        let (then, els) = settled.map_or((then, els), |members| (members, None));
        // One in a branch that is on its way out stays as it was.
        let going = self.going();
        let goes = |members| settled.is_none() && self.any_leaves(members, env);
        let goes = [goes(then), els.is_some_and(goes)];
        leaving::refuse(goes[0] && narrows(then, cond), cond.span(), leaving::LET)?;
        let own = |members| self.any_in(members, env, &|m| is_dynamic(m, &self.own_styles));
        let keeps = |members, goes| goes || going.is_some() || own(members);
        let then_dyn = keeps(then, goes[0]);
        let els_dyn = els.is_some_and(|members| keeps(members, goes[1]));
        let parent = self.cur_scope;
        if !then_dyn && !els_dyn {
            let _ = writeln!(self.scopes[parent].visit_body, "if {cond_expr} {{");
            self.passive_branch(then, env, Some(cond))?;
            if let Some(other) = els {
                self.scopes[parent].visit_body.push_str("} else {\n");
                self.passive_branch(other, env, None)?;
            }
            self.scopes[parent].visit_body.push_str("}\n");
            return Ok(());
        }
        let mut branch = |dynamic: bool, leaves: bool| {
            dynamic.then(|| {
                let id = self.scopes.len();
                let mut scope = ScopeNode::new(Some(parent), ScopeKind::Branch);
                scope.leaves = leaves;
                self.scopes.push(scope);
                self.scopes[parent].children.push(id);
                id
            })
        };
        let ids = [branch(then_dyn, goes[0]), branch(els_dyn, goes[1])];
        let prefix = self.scope_child_prefix(parent);
        let at = |id: usize| format!("{prefix}b_{id}");
        let call_args = self.sync_call_args(parent);
        let mut sync = self.sync_bindings(env, &cond_expr);
        let _ = writeln!(sync, "if {cond_expr} {{");
        for (there, gone) in [(0, 1), (1, 0)] {
            if there == 1 {
                sync.push_str("} else {\n");
            }
            if let Some(id) = ids[there] {
                let _ = writeln!(sync, "byld_sync_{id}(&mut {}, {call_args});", at(id));
            }
            if let Some(id) = ids[gone] {
                let _ = if goes[gone] {
                    writeln!(
                        sync,
                        "{}.leave(|s| _rvars.gone.contains(&s.token));",
                        at(id)
                    )
                } else {
                    writeln!(sync, "{}.mounted = false;", at(id))
                };
            }
        }
        sync.push_str("}\n}\n");
        self.scopes[parent].sync_body.push_str(&sync);

        let on = match (going, ids) {
            (Some(going), [Some(id), _]) => {
                format!("if {going} {{ {}.mounted }} else {{ {cond_expr} }}", at(id))
            }
            _ => cond_expr,
        };
        let mut bodies = [String::new(), String::new()];
        for (which, members) in [Some(then), els].into_iter().enumerate() {
            let Some(members) = members else { continue };
            let guard = (which == 0).then_some(cond);
            let Some(id) = ids[which] else {
                let before = std::mem::take(&mut self.scopes[parent].visit_body);
                self.passive_branch(members, env, guard)?;
                let body = std::mem::replace(&mut self.scopes[parent].visit_body, before);
                bodies[which] = if body.len() >= OUTLINE_BRANCH_BYTES {
                    format!("byld_branch(|| {{\n{body}}});\n")
                } else {
                    body
                };
                continue;
            };
            self.cur_scope = id;
            let saved_anchors = self.anchors.len();
            let mut local = env.child_live();
            self.branch_members(members, &mut local, guard, true)?;
            self.end_anchor_branch(saved_anchors);
            self.cur_scope = parent;
            self.propagate_effect_flags(id);
            self.emit_sync_branch(id, parent, &env.lets);
            let body = std::mem::take(&mut self.scopes[id].visit_body);
            let at = at(id);
            bodies[which] = if goes[which] {
                let on = ["_on", "!_on"][which];
                let outlined = if body.len() >= OUTLINE_BRANCH_BYTES {
                    format!("byld_branch(|| {{\n{body}}});\n")
                } else {
                    body
                };
                self.drawn_until_gone(id, &at, on, &outlined)
            } else {
                let vars = if self.scopes[id].vars.is_empty() {
                    String::new()
                } else {
                    format!("let _v{id} = &_s{id}.vars;\n")
                };
                if vars.len() + body.len() >= OUTLINE_BRANCH_BYTES {
                    format!(
                        "if {at}.mounted && let Some(_s{id}) = &{at}.state {{\nbyld_branch(|| {{\n{vars}{body}}});\n}}\n"
                    )
                } else {
                    format!(
                        "if {at}.mounted && let Some(_s{id}) = &{at}.state {{\n{vars}{body}}}\n"
                    )
                }
            };
        }
        let [then, other] = bodies;
        let visit = match goes {
            [false, false] if els.is_none() => format!("if {on} {{\n{then}}}\n"),
            [false, false] => format!("if {on} {{\n{then}}} else {{\n{other}}}\n"),
            // The one on its way out is drawn before the one that has come.
            [true, false] => format!("{{\nlet _on = {on};\n{then}if !_on {{\n{other}}}\n}}\n"),
            [false, true] => format!("{{\nlet _on = {on};\n{other}if _on {{\n{then}}}\n}}\n"),
            [true, true] => format!(
                "{{\nlet _on = {on};\nfor _then in [!_on, _on] {{\nif _then {{\n{then}}} else {{\n{other}}}\n}}\n}}\n"
            ),
        };
        self.scopes[parent].visit_body.push_str(&visit);
        Ok(())
    }

    /// Whether something `counts` in `members`, read in a view whose names are
    /// `env`: a slot there holds what the caller wrote for it.
    fn any_in(
        &self,
        members: &'a [Member],
        env: &Bindings<'a>,
        counts: &dyn Fn(&Member) -> bool,
    ) -> bool {
        self.any_within(members, env, counts, true)
    }

    /// Whether what is in `members` says how it goes. What is on a screen in there
    /// goes with that one.
    fn any_leaves(&self, members: &'a [Member], env: &Bindings<'a>) -> bool {
        self.leaving_styles.as_ref().is_some_and(|styles| {
            self.any_within(members, env, &|m| leaving::leaves(m, styles), false)
        })
    }

    /// [`any_in`](Self::any_in), on the `screens` in there too or not.
    fn any_within(
        &self,
        members: &'a [Member],
        env: &Bindings<'a>,
        counts: &dyn Fn(&Member) -> bool,
        screens: bool,
    ) -> bool {
        let slot = |name: &Symbol| {
            matches!(env.slots.get(name), Some(&Some((members, caller)))
                if self.any_within(members, &self.slot_envs[caller].names, counts, screens))
        };
        any_member(
            members,
            &self.program.views,
            &mut HashSet::new(),
            &slot,
            counts,
            screens,
        )
    }

    fn scope_child_prefix(&self, scope: usize) -> String {
        if scope == 0 {
            "self.".to_owned()
        } else {
            format!("_s{scope}.")
        }
    }

    fn passive_branch(
        &mut self,
        members: &'a [Member],
        env: &Bindings<'a>,
        guard: Option<&Expr>,
    ) -> Result<(), Failure> {
        let mut local = env.child();
        // A passive branch runs under its condition, with no writes between
        // the test and its reads. A synthetic when-let already binds the item.
        if let Some(cond) = guard
            && !narrows(members, cond)
            && let Some((name, true)) = expr::optional_guard(cond, &env.values)
            && let Some((&symbol, &value)) = env.values.binding(name)
        {
            let (_, present) = self.hold_let(value, Readers::Narrowed);
            local.values.insert(symbol, present);
            local.init_values.insert(symbol, present);
        }
        self.passive_depth += 1;
        let saved_anchors = self.anchors.len();
        let result = self.branch_members(members, &mut local, guard, false);
        self.end_anchor_branch(saved_anchors);
        self.passive_depth -= 1;
        result
    }

    fn branch_members(
        &mut self,
        members: &'a [Member],
        local: &mut Bindings<'a>,
        guard: Option<&Expr>,
        in_dynamic_scope: bool,
    ) -> Result<(), Failure> {
        for child in members {
            let Member::Let {
                name,
                init,
                ty,
                span,
            } = child
            else {
                self.member(child, local)?;
                continue;
            };
            if ty.is_none() && effects::is_shadow_expr(init, &local.shadows) {
                let bound = match init {
                    Expr::Ident(id, _) => local.shadows.get(id).copied().unwrap_or(init),
                    _ => init,
                };
                local.styles.remove(name);
                local.shadows.insert(name, bound);
                continue;
            }
            local.shadows.remove(name);
            let readers = if guard.is_some_and(|cond| narrowed_by(cond, *span, init)) {
                Readers::Narrowed
            } else {
                Readers::Any
            };
            self.bind_let(name, init, ty.as_ref(), local, readers, in_dynamic_scope)?;
        }
        Ok(())
    }

    /// The code of the key of the item `item_expr` is, and whether no two items
    /// can have the same one.
    fn loop_key(
        &mut self,
        elem_kind: ElemKind,
        key_expr: Option<&'a Expr>,
        var: &Symbol,
        literal: Option<ListLiteral<'_>>,
        item_expr: &str,
        at: &str,
    ) -> Result<(String, bool), Failure> {
        // A row with no key of its own is the one in its place.
        let Some(key_expr) = key_expr else {
            return Ok((format!("Key::Int({at} as i64)"), true));
        };
        let distinct = |path: &[&str], kind| {
            literal.map_or(Ok(false), |list| {
                literal_keys_differ(list.items, path, kind).map(|differ| differ && list.fixed)
            })
        };
        match (elem_kind, key_expr) {
            (
                ElemKind {
                    base: ScalarKind::Enum(id),
                    optional: false,
                },
                Expr::Ident(key, _),
            ) if key == var && self.expressions.enums()[id].is_plain() => {
                Ok((format!("Key::Int(*({item_expr}) as i64)"), false))
            }
            (ElemKind::STR, Expr::Ident(key, _)) if key == var => {
                Ok((format!("Key::Str({item_expr})"), distinct(&[], Kind::Str)?))
            }
            (ElemKind::INT, Expr::Ident(key, _)) if key == var => Ok((
                format!("Key::Int(*({item_expr}))"),
                distinct(&[], Kind::Int)?,
            )),
            (
                ElemKind {
                    base: ScalarKind::Record(rec_id),
                    optional: false,
                },
                _,
            ) => {
                let path = field_path(key_expr, var)
                    .ok_or((key_expr.span(), "expected a key field on the loop item"))?;
                let mut cur = Kind::Record(rec_id);
                let mut access = format!("(*({item_expr}))");
                for segment in &path {
                    let Kind::Record(cur_id) = cur else {
                        return Err((key_expr.span(), "expected a key field on the loop item"));
                    };
                    let (idx, next) = self
                        .expressions
                        .record_field(cur_id, segment)
                        .ok_or((key_expr.span(), "unknown record field"))?;
                    let _ = write!(access, ".f{idx}");
                    if next.optional {
                        return Err((key_expr.span(), "loop key cannot be optional"));
                    }
                    cur = next.kind;
                }
                let row_key = match cur {
                    Kind::Str => format!("Key::Str(&({access}))"),
                    Kind::Int => format!("Key::Int({access})"),
                    _ => {
                        return Err((key_expr.span(), "loop key must be a Str or Int field"));
                    }
                };
                Ok((row_key, distinct(&path, cur)?))
            }
            _ => Err((
                key_expr.span(),
                "loop key must be a Str or Int item or field",
            )),
        }
    }

    fn lower_for(
        &mut self,
        var: &'a Symbol,
        index: Option<&'a Symbol>,
        iter: &'a Expr,
        key_expr: Option<&'a Expr>,
        body: &'a [Member],
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        let iter_val = self.expressions.compile_in(iter, &env.values, None)?;
        if iter_val.optional {
            return Err((iter.span(), "cannot iterate over an optional list"));
        }
        if matches!(iter_val.kind, Kind::Map(_) | Kind::Set(_)) {
            return self.lower_collection_for(var, index, iter, iter_val, key_expr, body, env);
        }
        let Kind::List(elem_kind) = iter_val.kind else {
            return Err((iter.span(), "expected a list"));
        };
        let rows = self.rows.iter().rposition(|list| list.contains(iter));
        let literal = if iter_val.place {
            env.list_literals.get(&iter_val.code).copied()
        } else if let Expr::Array(items, _) = iter {
            Some(ListLiteral { items, fixed: true })
        } else {
            None
        };
        let leaves = self.any_leaves(body, env);
        leaving::refuse(
            leaves && (rows.is_some() || key_expr.is_none()),
            iter.span(),
            leaving::ROWS,
        )?;
        let changes = !literal.is_some_and(|list| list.fixed) && self.going().is_some();
        // A leaving branch stops syncing, but its input can already be empty.
        // Keep the last mounted items until the exit animation completes.
        leaving::refuse(changes && rows.is_some(), iter.span(), leaving::LIST)?;
        let mut row_dyn = self.any_in(body, env, &|member| is_dynamic(member, &self.own_styles));
        let parent = self.cur_scope;
        let label_site = self.site;
        let iter_code_id = iter_val.code;
        let tmp = self.passive_tmp;
        self.passive_tmp += 1;
        let item_name = format!("_pitem_{tmp}");
        let idx_name = format!("_pidx_{tmp}");
        let id = self.scopes.len();
        let computed = if let Some(key) = key_expr
            && matches!(
                key,
                Expr::Call { .. } | Expr::StrLit(..) | Expr::Binary { .. }
            )
            && !elem_kind.optional
        {
            let mut values = env.values.child();
            let kind = self.expressions.elem_to_kind(elem_kind);
            values.insert(var, self.expressions.place(kind, format!("(*_item_{id})")));
            let value = self.expressions.compile_in(key, &values, None)?;
            if value.optional || !matches!(value.kind, Kind::Str | Kind::Int) {
                return Err((key.span(), "loop key must be a Str or Int"));
            }
            Some((value.kind, self.expressions.owned(value).into_owned()))
        } else {
            None
        };
        let (visit_key, distinct) = if computed.is_some() {
            row_dyn = true;
            (String::new(), false)
        } else {
            self.loop_key(elem_kind, key_expr, var, literal, &item_name, &idx_name)?
        };
        // How many rows there are is known before they are visited where the ones
        // that repeat are found as the list changes.
        row_dyn |= leaves || changes || (rows.is_some() && !distinct);
        if !row_dyn {
            let mut nested = env.child();
            let elem_k = self.expressions.elem_to_kind(elem_kind);
            let item_place = self.expressions.place(elem_k, format!("(*{item_name})"));
            nested.values.insert(var, item_place);
            nested.init_values.insert(var, item_place);
            nested.writable.remove(var);
            if let Some(index) = index {
                let idx_val = self
                    .expressions
                    .value(Kind::Int, format!("({idx_name} as i64)"));
                nested.values.insert(index, idx_val);
                nested.init_values.insert(index, idx_val);
                nested.writable.remove(index);
            }
            let list = self.expressions.code_by_id(iter_code_id);
            let out = &mut self.scopes[parent].visit_body;
            if let Some(rows) = &rows {
                out.push_str(&self.rows[*rows].ask(tmp, &format!("({list}).len()")));
                let _ = writeln!(
                    out,
                    "for ({idx_name}, {item_name}) in ({list}).iter().enumerate().take(_shown_{tmp}.end).skip(_shown_{tmp}.start) {{\nlet _ = {idx_name};"
                );
            } else if distinct {
                let _ = if index.is_some() || key_expr.is_none() {
                    writeln!(
                        out,
                        "for ({idx_name}, {item_name}) in ({list}).iter().enumerate() {{"
                    )
                } else {
                    writeln!(out, "for {item_name} in ({list}).iter() {{")
                };
            } else {
                // The second of two items with one key is not shown, and does
                // not count.
                self.model.repeats = true;
                let _ = writeln!(
                    out,
                    "let _plist_{tmp} = &({list});\nlet mut _pseen_{tmp} = std::collections::HashSet::new();"
                );
                if index.is_some() {
                    let _ = writeln!(out, "let mut _pnext_{tmp} = 0usize;");
                }
                let _ = writeln!(
                    out,
                    "for (_pat_{tmp}, {item_name}) in _plist_{tmp}.iter().enumerate() {{\nif byld_repeats(&mut _pseen_{tmp}, &_plist_{tmp}[..], _pat_{tmp}, |{item_name}| {visit_key}) {{ continue; }}"
                );
                if index.is_some() {
                    let _ = writeln!(out, "let {idx_name} = _pnext_{tmp};\n_pnext_{tmp} += 1;");
                }
            }
            self.rows_stack.push(RowMeta {
                label_site,
                key: visit_key,
            });
            self.passive_depth += 1;
            let result = self.branch_members(body, &mut nested, None, false);
            self.passive_depth -= 1;
            self.rows_stack.pop();
            result?;
            self.scopes[parent].visit_body.push_str("}\n");
            if rows.is_some() {
                self.scopes[parent]
                    .visit_body
                    .push_str("send(Node::EndRows);\n");
            }
            return Ok(());
        }
        let (sync_key, visit_key) = if let Some((kind, code)) = &computed {
            let (sync, visit) = if *kind == Kind::Str {
                (
                    format!("Key::Str(&_keys_{id}[_at])"),
                    format!("Key::Str(&({code}))"),
                )
            } else {
                (
                    format!("Key::Int(_keys_{id}[_at])"),
                    format!("Key::Int({code})"),
                )
            };
            let visit = if leaves {
                visit
            } else {
                let prefix = self.scope_child_prefix(parent);
                format!("{prefix}r_{id}.keys[ii_{id}].borrowed()")
            };
            (sync, visit)
        } else {
            let (sync, _) = self.loop_key(elem_kind, key_expr, var, literal, "item", "_at")?;
            let (visit, _) = self.loop_key(
                elem_kind,
                key_expr,
                var,
                None,
                &format!("_item_{id}"),
                &format!("ii_{id}"),
            )?;
            (sync, visit)
        };
        let elem_k = self.expressions.elem_to_kind(elem_kind);
        let elem_ty = self.expressions.rust_type(elem_k);
        self.scopes.push(ScopeNode::new(
            Some(parent),
            ScopeKind::Row {
                freeze: changes || leaves,
                iter_code: iter_code_id,
                elem: elem_k,
                elem_ty,
                sync_key,
            },
        ));
        self.scopes[id].leaves = leaves;
        self.scopes[parent].children.push(id);
        let call_args = self.sync_call_args(parent);
        let parent_prefix = self.scope_child_prefix(parent);
        let _ = writeln!(
            self.scopes[parent].sync_body,
            "byld_sync_{id}(&mut {parent_prefix}r_{id}, {call_args});"
        );
        let mut nested = env.child_live();
        let item_place = self.expressions.place(elem_k, format!("(*_item_{id})"));
        nested.values.insert(var, item_place);
        nested.init_values.insert(var, item_place);
        nested.writable.remove(var);
        if let Some(index) = index {
            let idx_val = self.expressions.value(Kind::Int, format!("_idx_{id}"));
            nested.values.insert(index, idx_val);
            nested.init_values.insert(index, idx_val);
            nested.writable.remove(index);
        }
        self.cur_scope = id;
        let saved_anchors = self.anchors.len();
        self.rows_stack.push(RowMeta {
            label_site,
            key: visit_key,
        });
        self.branch_members(body, &mut nested, None, true)?;
        self.anchors.truncate(saved_anchors);
        self.rows_stack.pop();
        self.cur_scope = parent;
        self.propagate_effect_flags(id);
        leaving::refuse(
            leaves && !self.scopes[id].navs.is_empty(),
            iter.span(),
            leaving::ROWS,
        )?;
        self.emit_sync_row(
            id,
            parent,
            &env.lets,
            computed.as_ref().map(|(_, code)| code.as_str()),
        );
        if leaves {
            self.draw_leaving_rows(id, parent, &parent_prefix);
            return Ok(());
        }
        let visible = format!("{parent_prefix}r_{id}.visible");
        let (ask, some) = rows.map_or_else(Default::default, |rows| {
            let ask = self.rows[rows].ask(tmp, &format!("{visible}.len()"));
            (
                ask,
                format!(".take(_shown_{tmp}.end).skip(_shown_{tmp}.start)"),
            )
        });
        let out = &mut self.scopes[parent].visit_body;
        out.push_str(&ask);
        if !changes {
            let _ = writeln!(
                out,
                "let _items_{id} = &({});",
                self.expressions.code_by_id(iter_code_id)
            );
        }
        let _ = writeln!(
            out,
            "for (ri_{id}, &(ii_{id}, _tok_{id})) in {visible}.iter().enumerate(){some} {{\nlet _s{id} = &{parent_prefix}r_{id}.state[ri_{id}];"
        );
        if !self.scopes[id].vars.is_empty() {
            let _ = writeln!(self.scopes[parent].visit_body, "let _v{id} = &_s{id}.vars;");
        }
        let item = if changes {
            format!("_s{id}.snap_item")
        } else {
            format!("_items_{id}[ii_{id}]")
        };
        let _ = writeln!(
            self.scopes[parent].visit_body,
            "let _item_{id} = &{item};\nlet _idx_{id} = ri_{id} as i64;"
        );
        let body_visit = std::mem::take(&mut self.scopes[id].visit_body);
        self.scopes[parent].visit_body.push_str(&body_visit);
        self.scopes[parent].visit_body.push_str("}\n");
        if rows.is_some() {
            self.scopes[parent]
                .visit_body
                .push_str("send(Node::EndRows);\n");
        }
        Ok(())
    }

    fn container(&mut self, el: &'a ElementNode, env: &Bindings<'a>) -> Result<(), Failure> {
        if !el.content.is_empty() {
            return Err((el.span, "expected a layout container without content"));
        }
        let shape = match el.name.as_str() {
            "Row" => "Row",
            "Box" => "Box",
            "Clip" => "Clip",
            "ZStack" => "ZStack",
            "Grid" => "Grid",
            "ScrollView" => "ScrollView",
            "Button" => "Button",
            _ => "Column",
        };
        let mut parts = self.parts(el, env)?;
        // The list of a view that shows only the rows in view takes this from it
        // right below.
        let mut rows = None;
        let mut collapse_id = None;
        if shape == "ScrollView" {
            rows = self.rows(el, &mut parts.rest, env)?;
            let (scrolls, frac_id) = self.scroll(&mut parts.rest, env)?;
            parts.before.push_str(&scrolls);
            collapse_id = frac_id;
        }
        parts.before.push_str(&Self::anchor(&mut parts.rest)?);
        parts
            .before
            .push_str(&self.anchor_to(el, &mut parts.rest, env)?);
        let role = if el.name.as_str() == "Button" {
            layout::Role::Button
        } else {
            layout::Role::Container(shape)
        };
        let mask_index = (shape == "Clip")
            .then(|| {
                el.children.iter().position(
                    |child| matches!(child, Member::Element(m) if m.name.as_str() == "path"),
                )
            })
            .flatten();
        let props = self.props_in(&parts.rest, &parts.states, role, el, env)?;
        self.scopes[self.cur_scope]
            .visit_body
            .push_str(&parts.before);
        if el.anchor_name.is_some() || !self.anchor_aliases(el).is_empty() {
            let target = parts
                .id
                .as_deref()
                .map(|id| format!("Target::Action({id})"));
            self.register_anchor(el, target.as_deref(), &parts.enabled);
        }
        if let Some(idx) = mask_index
            && let Member::Element(mask) = &el.children[idx]
        {
            self.clip_mask(mask, env)?;
        }
        if el.name.as_str() == "Canvas" {
            self.canvas(el, env)?;
            let node = props.sent(|props| format!("send(Node::Canvas {{ props: {props} }});"));
            self.scopes[self.cur_scope].visit_body.push_str(&node);
            return Ok(());
        }
        let open = props.sent(|props| format!("send(Node::Open {{ props: {props} }});"));
        let visit = &mut self.scopes[self.cur_scope].visit_body;
        visit.push_str(&open);
        // `parts` has read how it is measured.
        let drawn = |(i, child): (usize, &'a Member)| {
            Some(i) != mask_index && !matches!(child, Member::Measure { .. })
        };
        let depth = self.rows.len();
        self.rows.extend(rows);
        let mut drawn_children = el.children.iter().enumerate().filter(|&item| drawn(item));
        if let Some(frac_id) = collapse_id
            && let Some((_, first)) = drawn_children.next()
        {
            let mut header_env = env.child_live();
            let sym = scroll::scroll_fraction_sym();
            let owner = self.scope_child_prefix(self.cur_scope);
            let frac_val = self
                .expressions
                .place(Kind::Float, format!("{owner}fraction_{frac_id}.get()"));
            header_env.writable.remove(sym);
            header_env.values.insert(sym, frac_val);
            header_env.init_values.insert(sym, frac_val);
            self.member(first, &header_env)?;
        }
        for (_, child) in drawn_children {
            if let Some(popup) = &parts.context
                && matches!(child, Member::Element(e) if e.name.as_str()=="ContextMenu")
            {
                self.scopes[self.cur_scope].visit_body.push_str(popup);
            } else {
                self.member(child, env)?;
            }
        }
        self.rows.truncate(depth);
        self.scopes[self.cur_scope]
            .visit_body
            .push_str("send(Node::Close);\n");
        Ok(())
    }

    fn propagate_effect_flags(&mut self, id: usize) {
        let has_fx = !self.scopes[id].effects.is_empty()
            || self.scopes[id]
                .children
                .iter()
                .any(|&c| self.scopes[c].has_effect_subtree);
        let has_unmount = self.scopes[id]
            .effects
            .iter()
            .any(|&e| matches!(self.model.effects[e].kind, EffectKind::Unmount))
            || self.scopes[id]
                .children
                .iter()
                .any(|&c| self.scopes[c].has_unmount_subtree);
        self.scopes[id].has_effect_subtree = has_fx;
        self.scopes[id].has_unmount_subtree = has_unmount;
    }

    fn lower_lifecycle(
        &mut self,
        kind: LifecycleKind,
        action: &'a Expr,
        span: Span,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        let is_unmount = matches!(kind, LifecycleKind::Unmount);
        self.calls.unmount = is_unmount;
        let body = self.handler(action, env)?;
        self.calls.unmount = false;
        let (_dynamic, action_code) = if is_unmount {
            self.build_unmount_action_code(&body, env)
        } else {
            self.build_action_code(&body, env)
        };
        let cur = self.cur_scope;
        let eid = self.model.effects.len();
        self.model.sites.push(("effect", span));
        self.model.effects.push(EffectMeta {
            kind: if is_unmount {
                EffectKind::Unmount
            } else {
                EffectKind::Mount
            },
            action_code,
            dur_setup: String::new(),
            set_timer_code: String::new(),
        });
        self.scopes[cur].effects.push(eid);
        Ok(())
    }

    fn lower_system_event(
        &mut self,
        open: bool,
        binding: Option<&'a Symbol>,
        action: &'a Expr,
        span: Span,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        let mut body_env = env.snapshot();
        let mut setup = String::new();
        if let Some(binding) = binding {
            let kind = if open {
                let fields = ["url", "path"]
                    .into_iter()
                    .map(|name| expr::RecordFieldInfo {
                        name: name.into(),
                        kind: Kind::Str,
                        optional: true,
                    })
                    .collect();
                let id = self.expressions.add_synthetic_record(fields);
                let _ = writeln!(
                    setup,
                    "let _event_id = ByldRec{id} {{ f0: _payload.0.map(|s| Str::Owned(s.to_owned())), f1: _payload.1.map(|s| Str::Owned(s.to_owned())) }};"
                );
                Kind::Record(id)
            } else {
                setup.push_str("let _event_id: Str = Str::Owned(String::from(_payload));\n");
                Kind::Str
            };
            let val = self.expressions.place(kind, "_event_id".to_owned());
            body_env.writable.remove(binding);
            body_env.values.push_local(binding, val);
        }
        let body = self.handler(action, &body_env)?;
        let (_dynamic, mut action_code) = self.build_action_code(&body, env);
        action_code.insert_str(0, &setup);
        let cur = self.cur_scope;
        let eid = self.model.effects.len();
        self.model.sites.push(("effect", span));
        self.model.effects.push(EffectMeta {
            kind: if open {
                EffectKind::Open
            } else {
                EffectKind::NotificationClick
            },
            action_code,
            dur_setup: String::new(),
            set_timer_code: String::new(),
        });
        self.scopes[cur].effects.push(eid);
        Ok(())
    }

    fn lower_memory_pressure(
        &mut self,
        param: &'a Symbol,
        action: &'a Expr,
        span: Span,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        let mp_id = self
            .expressions
            .try_resolve_enum_name("MemoryPressure", span)?
            .ok_or((span, "unknown enum `MemoryPressure`"))?;
        let mut body_env = env.snapshot();
        let val = self
            .expressions
            .place(Kind::Enum(mp_id), "_event_level".to_owned());
        body_env.writable.remove(param);
        body_env.values.push_local(param, val);
        let body = self.handler(action, &body_env)?;
        let (_dynamic, mut action_code) = self.build_action_code(&body, env);
        action_code.insert_str(0, "let _event_level = _payload;\n");
        let cur = self.cur_scope;
        let eid = self.model.effects.len();
        self.model.sites.push(("effect", span));
        self.model.effects.push(EffectMeta {
            kind: EffectKind::MemoryPressure,
            action_code,
            dur_setup: String::new(),
            set_timer_code: String::new(),
        });
        self.scopes[cur].effects.push(eid);
        Ok(())
    }

    fn effect_pattern(&self, wanted: impl Fn(&EffectKind) -> bool) -> Option<String> {
        let mut pattern = String::new();
        for (id, effect) in self.model.effects.iter().enumerate() {
            if wanted(&effect.kind) {
                if !pattern.is_empty() {
                    pattern.push_str(" | ");
                }
                let _ = write!(pattern, "{id}");
            }
        }
        (!pattern.is_empty()).then_some(pattern)
    }

    pub(super) fn memory_pressure_effects(&self) -> Option<String> {
        self.effect_pattern(|kind| matches!(kind, EffectKind::MemoryPressure))
    }

    pub(super) fn notification_click_effects(&self) -> Option<String> {
        self.effect_pattern(|kind| matches!(kind, EffectKind::NotificationClick))
    }

    pub(super) fn memory_pressure_enum(&self) -> Option<(usize, usize, usize)> {
        let mp_id = self.expressions.enum_id_by_name("MemoryPressure")?;
        let moderate = self.expressions.enum_variant_index(mp_id, "moderate")?;
        let critical = self.expressions.enum_variant_index(mp_id, "critical")?;
        Some((mp_id, moderate, critical))
    }

    fn lower_timer(
        &mut self,
        every: bool,
        dur: &'a Expr,
        action: &'a Expr,
        span: Span,
        env: &Bindings<'a>,
    ) -> Result<(), Failure> {
        if matches!(dur, Expr::IntLit(0, _) | Expr::DurationLit(0, _)) {
            let msg = if every {
                "`every 0ms` never fires: a timer needs a duration above zero"
            } else {
                "`after 0ms` never fires: a timer needs a duration above zero"
            };
            return Err((span, msg));
        }
        let dur_val = self.expressions.compile_in(dur, &env.values, None)?;
        if !dur_val.kind.is_numeric() || dur_val.optional {
            return Err((dur.span(), "expected a numeric timer duration"));
        }
        let dur_code = dur_val.code;
        let dur_is_float = dur_val.kind == Kind::Float;
        let body = self.handler(action, env)?;
        let (_dynamic, action_code) = self.build_action_code(&body, env);
        let dur_setup = self.build_dur_setup(dur_code, dur_is_float, env);
        let cur = self.cur_scope;
        let local_slot = self.scopes[cur].effects.len();
        let set_timer_code = self.build_set_timer_code(cur, local_slot);
        let eid = self.model.effects.len();
        self.model.sites.push(("timer", span));
        self.model.effects.push(EffectMeta {
            kind: EffectKind::Timer { every },
            action_code,
            dur_setup,
            set_timer_code,
        });
        self.scopes[cur].effects.push(eid);
        Ok(())
    }

    /// The `let`s in scope that `codes` read, in the order they were written.
    fn lets_read<'c>(
        &self,
        codes: impl IntoIterator<Item = &'c str>,
        env: &Bindings<'a>,
    ) -> BTreeSet<usize> {
        flow::reads(codes, &env.lets, &self.lets, &self.expressions)
    }

    fn build_dur_setup(
        &mut self,
        dur_code: usize,
        dur_is_float: bool,
        env: &Bindings<'a>,
    ) -> String {
        let cur = self.cur_scope;
        let chain = self.ancestors(cur);
        // The rows on the way are bound again, each from its list.
        let iterated = chain.iter().filter_map(|&id| match self.scopes[id].kind {
            ScopeKind::Row { iter_code, .. } => Some(iter_code),
            _ => None,
        });
        let codes = iterated.chain([dur_code]);
        let read = self.lets_read(codes.map(|code| self.expressions.code_by_id(code)), env);
        let conv = if dur_is_float {
            "byld_dur_ms_float"
        } else {
            "byld_dur_ms_int"
        };
        if cur == 0 {
            let mut out = String::new();
            if !self.model.integers.is_empty() {
                out.push_str("let _rstate = &self.state;\n");
            }
            if !self.model.fields.is_empty() {
                out.push_str("let _rvars = &self.vars;\n");
            }
            for &lid in &read {
                self.lets[lid].write_stmt(&mut out, &self.expressions, "return 0");
            }
            let _ = writeln!(out, "{conv}({})", self.expressions.code_by_id(dur_code));
            return out;
        }
        let row_ids = self.scope_row_ids(&chain);
        let mut out = self.call_scope_finder(cur, &row_ids, true, "return 0");
        if !self.model.integers.is_empty() {
            out.push_str("let _rstate = &self.state;\n");
        }
        if !self.model.fields.is_empty() {
            out.push_str("let _rvars = &self.vars;\n");
        }
        for &id in &chain {
            if id == 0 {
                for &lid in &read {
                    if self.lets[lid].scope == 0 {
                        self.lets[lid].write_stmt(&mut out, &self.expressions, "return 0");
                    }
                }
                continue;
            }
            let parent = self.scopes[id].parent.unwrap_or(0);
            let prefix = self.scope_child_prefix(parent);
            match self.scopes[id].kind {
                ScopeKind::Row { iter_code, .. } => {
                    let _ = writeln!(
                        out,
                        "let _items_{id} = &({});",
                        self.expressions.code_by_id(iter_code)
                    );
                    let _ = writeln!(out, "let _item_{id} = &_items_{id}[ii_{id}];");
                    let _ = writeln!(out, "let _idx_{id} = ri_{id} as i64;");
                    let _ = writeln!(out, "let _s{id} = &{prefix}r_{id}.state[ri_{id}];");
                }
                ScopeKind::Branch => {
                    let _ = writeln!(
                        out,
                        "let Some(_s{id}) = &{prefix}b_{id}.state else {{ return 0; }};"
                    );
                }
                ScopeKind::NavCase { nav_id, case_idx } => {
                    let _ = writeln!(
                        out,
                        "let Some(_ne_{id}) = {prefix}n_{nav_id}.entries.get(ri_{id}) else {{ return 0; }};\nlet ByldNavBody{nav_id}::C{case_idx}(_s{id}, _route_{id}) = &_ne_{id}.body else {{ return 0; }};"
                    );
                }
                ScopeKind::Root => unreachable!(),
            }
            if !self.scopes[id].vars.is_empty() {
                let _ = writeln!(out, "let _v{id} = &_s{id}.vars;");
            }
            for &lid in &read {
                if self.lets[lid].scope == id {
                    self.lets[lid].write_stmt(&mut out, &self.expressions, "return 0");
                }
            }
        }
        let _ = writeln!(out, "{conv}({})", self.expressions.code_by_id(dur_code));
        out
    }

    fn build_set_timer_code(&mut self, cur: usize, local_slot: usize) -> String {
        if cur == 0 {
            return format!("self.effects[{local_slot}].timer = _tid;\n");
        }
        let chain = self.ancestors(cur);
        let row_ids = self.scope_row_ids(&chain);
        let mut out = self.call_scope_finder(cur, &row_ids, false, "return");
        for &id in &chain {
            if id == 0 {
                continue;
            }
            let parent = self.scopes[id].parent.unwrap_or(0);
            let prefix = self.scope_child_prefix(parent);
            match &self.scopes[id].kind {
                ScopeKind::Row { .. } => {
                    let _ = writeln!(out, "let _s{id} = &mut {prefix}r_{id}.state[ri_{id}];");
                }
                ScopeKind::Branch => {
                    let _ = writeln!(
                        out,
                        "let Some(_s{id}) = {prefix}b_{id}.state.as_mut() else {{ return; }};"
                    );
                }
                ScopeKind::NavCase { nav_id, case_idx } => {
                    let _ = writeln!(
                        out,
                        "let Some(_ne_{id}) = {prefix}n_{nav_id}.entries.get_mut(ri_{id}) else {{ return; }};\nlet ByldNavBody{nav_id}::C{case_idx}(_s{id}, _) = &mut _ne_{id}.body else {{ return; }};"
                    );
                }
                ScopeKind::Root => unreachable!(),
            }
        }
        let _ = writeln!(out, "_s{cur}.effects[{local_slot}].timer = _tid;");
        out
    }

    fn scope_row_ids(&self, chain: &[usize]) -> Vec<usize> {
        chain
            .iter()
            .copied()
            .filter(|&id| {
                matches!(
                    self.scopes[id].kind,
                    ScopeKind::Row { .. } | ScopeKind::NavCase { .. }
                )
            })
            .collect()
    }

    fn top_scope_field(&self, top: usize) -> (String, String) {
        if let ScopeKind::NavCase { nav_id, .. } = &self.scopes[top].kind {
            (
                format!("n_{nav_id}"),
                format!("ByldNav<ByldNavBody{nav_id}>"),
            )
        } else {
            let (field, ty, _) = self.scope_field_desc(top);
            (field, ty)
        }
    }

    fn call_scope_finder(
        &mut self,
        cur: usize,
        row_ids: &[usize],
        with_items: bool,
        miss: &str,
    ) -> String {
        let chain = self.ancestors(cur);
        let (top_field, _) = self.top_scope_field(chain[1]);
        self.scope_finders.insert(cur);
        if row_ids.is_empty() {
            return format!(
                "if Self::byld_find_{cur}(&self.{top_field}, _token).is_none() {{ {miss}; }}\n"
            );
        }
        let mut out = String::from("let Some((");
        for &rid in row_ids {
            if with_items {
                let _ = write!(out, "ri_{rid}, ii_{rid}, ");
            } else {
                let _ = write!(out, "ri_{rid}, _, ");
            }
        }
        let _ = writeln!(
            out,
            ")) = Self::byld_find_{cur}(&self.{top_field}, _token) else {{ {miss}; }};"
        );
        out
    }

    pub(super) fn emit_scope_finders(&self, out: &mut String) {
        for &cur in &self.scope_finders {
            let chain = self.ancestors(cur);
            let row_ids = self.scope_row_ids(&chain);
            let (top_field, top_ty) = self.top_scope_field(chain[1]);
            let ret_ty = if row_ids.is_empty() {
                "()".to_owned()
            } else {
                format!("({})", "usize, usize, ".repeat(row_ids.len()))
            };
            let _ = writeln!(
                out,
                "#[inline(never)]\n#[allow(dead_code, unused_variables)]\nfn byld_find_{cur}({top_field}: &{top_ty}, _token: usize) -> Option<{ret_ty}> {{"
            );
            let mut closes = 0usize;
            for (idx, &id) in chain.iter().enumerate() {
                if id == 0 {
                    continue;
                }
                let parent = self.scopes[id].parent.unwrap_or(0);
                let prefix = if parent == 0 {
                    String::new()
                } else {
                    self.scope_child_prefix(parent)
                };
                let is_last = idx + 1 == chain.len();
                match &self.scopes[id].kind {
                    ScopeKind::Row { .. } => {
                        let _ = writeln!(
                            out,
                            "for (ri_{id}, &(ii_{id}, _tok_{id})) in {prefix}r_{id}.visible.iter().enumerate() {{"
                        );
                        if is_last {
                            let _ = write!(out, "if _tok_{id} == _token {{ return Some((");
                            for &rid in &row_ids {
                                let _ = write!(out, "ri_{rid}, ii_{rid}, ");
                            }
                            out.push_str(")); }\n");
                        } else {
                            let _ = writeln!(out, "let _s{id} = &{prefix}r_{id}.state[ri_{id}];");
                        }
                        closes += 1;
                    }
                    ScopeKind::Branch => {
                        let _ = writeln!(
                            out,
                            "if {prefix}b_{id}.mounted && let Some(_s{id}) = &{prefix}b_{id}.state {{"
                        );
                        if is_last {
                            let _ = write!(out, "if _s{id}.token == _token {{ return Some((");
                            for &rid in &row_ids {
                                let _ = write!(out, "ri_{rid}, ii_{rid}, ");
                            }
                            out.push_str(")); }\n");
                        }
                        closes += 1;
                    }
                    ScopeKind::NavCase { nav_id, case_idx } => {
                        let _ = writeln!(
                            out,
                            "for ri_{id} in {prefix}n_{nav_id}.on_screen() {{\nlet ii_{id} = ri_{id};\nif let Some(_ne_{id}) = {prefix}n_{nav_id}.entries.get(ri_{id}) && let ByldNavBody{nav_id}::C{case_idx}(_s{id}, _) = &_ne_{id}.body {{"
                        );
                        if is_last {
                            let _ = write!(out, "if _s{id}.token == _token {{ return Some((");
                            for &rid in &row_ids {
                                let _ = write!(out, "ri_{rid}, ii_{rid}, ");
                            }
                            out.push_str(")); }\n");
                        }
                        closes += 2;
                    }
                    ScopeKind::Root => unreachable!(),
                }
            }
            for _ in 0..closes {
                out.push_str("}\n");
            }
            out.push_str("None\n}\n");
        }
    }

    fn build_unmount_action_code(&mut self, body: &str, env: &Bindings<'a>) -> (bool, String) {
        let cur = self.cur_scope;
        let read = self.lets_read([body], env);
        if cur == 0 {
            let mut out = String::new();
            if !self.model.integers.is_empty() {
                out.push_str("let _rstate = &mut self.state;\n");
            }
            if !self.model.fields.is_empty() {
                out.push_str("let _rvars = &mut self.vars;\n");
            }
            for &lid in &read {
                self.lets[lid].write_stmt(&mut out, &self.expressions, "return None");
            }
            out.push_str(body);
            return (false, out);
        }
        let chain = self.ancestors(cur);
        let row_ids: Vec<usize> = chain
            .iter()
            .copied()
            .filter(|&id| {
                matches!(
                    self.scopes[id].kind,
                    ScopeKind::Row { .. } | ScopeKind::NavCase { .. }
                )
            })
            .collect();
        // Phase 1: search both live and retired rows/nav entries.
        let mut out = String::from("let mut _found = None;\n'search: {\n");
        let mut closes = 0usize;
        for (idx, &id) in chain.iter().enumerate() {
            if id == 0 {
                continue;
            }
            let parent = self.scopes[id].parent.unwrap_or(0);
            let prefix = self.scope_child_prefix(parent);
            let is_last = idx + 1 == chain.len();
            match &self.scopes[id].kind {
                ScopeKind::Row { .. } => {
                    let _ = writeln!(
                        out,
                        "for _pass_{id} in 0..2usize {{\nlet _len_{id} = if _pass_{id} == 0 {{ {prefix}r_{id}.state.len() }} else {{ {prefix}r_{id}.retired.len() }};\nfor ri_{id} in 0.._len_{id} {{\nlet (_tok_{id}, _s{id}) = if _pass_{id} == 0 {{ ({prefix}r_{id}.visible[ri_{id}].1, &{prefix}r_{id}.state[ri_{id}]) }} else {{ ({prefix}r_{id}.retired[ri_{id}].0, &{prefix}r_{id}.retired[ri_{id}].1) }};\nlet _ret_{id} = _pass_{id} == 1;"
                    );
                    if is_last {
                        let _ = write!(out, "if _tok_{id} == _token {{ _found = Some((");
                        for &rid in &row_ids {
                            let _ = write!(out, "_ret_{rid}, ri_{rid}, ");
                        }
                        out.push_str(")); break 'search; }\n");
                    }
                    closes += 2;
                }
                ScopeKind::NavCase { nav_id, case_idx } => {
                    let _ = writeln!(
                        out,
                        "for _pass_{id} in 0..2usize {{\nlet _len_{id} = if _pass_{id} == 0 {{ {prefix}n_{nav_id}.entries.len() }} else {{ {prefix}n_{nav_id}.retired.len() }};\nfor ri_{id} in 0.._len_{id} {{\nlet _ne_{id} = if _pass_{id} == 0 {{ &{prefix}n_{nav_id}.entries[ri_{id}] }} else {{ &{prefix}n_{nav_id}.retired[ri_{id}] }};\nif let ByldNavBody{nav_id}::C{case_idx}(_s{id}, _) = &_ne_{id}.body {{\nlet _ret_{id} = _pass_{id} == 1;"
                    );
                    if is_last {
                        let _ = write!(out, "if _s{id}.token == _token {{ _found = Some((");
                        for &rid in &row_ids {
                            let _ = write!(out, "_ret_{rid}, ri_{rid}, ");
                        }
                        out.push_str(")); break 'search; }\n");
                    }
                    closes += 3;
                }
                ScopeKind::Branch => {
                    let _ = writeln!(out, "if let Some(_s{id}) = &{prefix}b_{id}.state {{");
                    if is_last {
                        let _ = write!(out, "if _s{id}.token == _token {{ _found = Some((");
                        for &rid in &row_ids {
                            let _ = write!(out, "_ret_{rid}, ri_{rid}, ");
                        }
                        out.push_str(")); break 'search; }\n");
                    }
                    closes += 1;
                }
                ScopeKind::Root => unreachable!(),
            }
        }
        for _ in 0..closes {
            out.push_str("}\n");
        }
        out.push_str("}\nlet Some((");
        for &rid in &row_ids {
            let _ = write!(out, "_ret_{rid}, ri_{rid}, ");
        }
        out.push_str(")) = _found else { return None; };\n");

        // Phase 2: bind disjoint mutable borrows along the path using snap_item/snap_idx.
        if !self.model.integers.is_empty() {
            out.push_str("let _rstate = &mut self.state;\n");
        }
        if !self.model.fields.is_empty() {
            out.push_str("let _rvars = &mut self.vars;\n");
        }
        for &id in &chain {
            if id == 0 {
                for &lid in &read {
                    if self.lets[lid].scope == 0 {
                        self.lets[lid].write_stmt(&mut out, &self.expressions, "return None");
                    }
                }
                continue;
            }
            let parent = self.scopes[id].parent.unwrap_or(0);
            let prefix = self.scope_child_prefix(parent);
            match &self.scopes[id].kind {
                ScopeKind::Row { .. } => {
                    let _ = writeln!(
                        out,
                        "let _s{id} = if _ret_{id} {{ &mut {prefix}r_{id}.retired[ri_{id}].1 }} else {{ &mut {prefix}r_{id}.state[ri_{id}] }};\nlet _item_{id} = &_s{id}.snap_item;\nlet _idx_{id} = _s{id}.snap_idx;"
                    );
                }
                ScopeKind::NavCase { nav_id, case_idx } => {
                    let _ = writeln!(
                        out,
                        "let _ne_{id} = if _ret_{id} {{ &mut {prefix}n_{nav_id}.retired[ri_{id}] }} else {{ &mut {prefix}n_{nav_id}.entries[ri_{id}] }};\nlet ByldNavBody{nav_id}::C{case_idx}(_s{id}, _r{id}) = &mut _ne_{id}.body else {{ return None; }};\nlet _route_{id} = &*_r{id};"
                    );
                }
                ScopeKind::Branch => {
                    let _ = writeln!(
                        out,
                        "let Some(_s{id}) = {prefix}b_{id}.state.as_mut() else {{ return None; }};"
                    );
                }
                ScopeKind::Root => unreachable!(),
            }
            if !self.scopes[id].vars.is_empty() {
                let _ = writeln!(out, "let _v{id} = &mut _s{id}.vars;");
            }
            for &lid in &read {
                if self.lets[lid].scope == id {
                    self.lets[lid].write_stmt(&mut out, &self.expressions, "return None");
                }
            }
        }
        out.push_str(body);
        (true, out)
    }

    fn build_action_code(&mut self, body: &str, env: &Bindings<'a>) -> (bool, String) {
        let cur = self.cur_scope;
        let read = self.lets_read([body], env);
        if cur == 0 {
            let mut out = String::new();
            if !self.model.integers.is_empty() {
                out.push_str("let _rstate = &mut self.state;\n");
            }
            if !self.model.fields.is_empty() {
                out.push_str("let _rvars = &mut self.vars;\n");
            }
            for &lid in &read {
                self.lets[lid].write_stmt(&mut out, &self.expressions, "return None");
            }
            out.push_str(body);
            return (false, out);
        }
        let chain = self.ancestors(cur);
        // Phase 1: find the live mounted path matching `_token`.
        let row_ids = self.scope_row_ids(&chain);
        let mut out = self.call_scope_finder(cur, &row_ids, true, "return None");

        // Phase 2: snapshot any referenced loop items BEFORE mutating state.
        let mut needed: HashSet<usize> = HashSet::new();
        for &rid in row_ids.iter().rev() {
            let marker = format!("_item_{rid}");
            let used = flow::mentions(body, &marker)
                || read.iter().any(|&lid| {
                    flow::mentions(
                        self.expressions.code_by_id(self.lets[lid].rhs_code),
                        &marker,
                    )
                })
                || row_ids.iter().any(|&other| {
                    needed.contains(&other)
                        && matches!(
                            self.scopes[other].kind,
                            ScopeKind::Row { iter_code, .. }
                                if flow::mentions(self.expressions.code_by_id(iter_code), &marker)
                        )
                });
            if used {
                needed.insert(rid);
            }
        }
        let snap_ids: Vec<usize> = row_ids
            .iter()
            .copied()
            .filter(|rid| needed.contains(rid))
            .collect();
        if !snap_ids.is_empty() {
            let iterated = row_ids
                .iter()
                .filter_map(|&rid| match self.scopes[rid].kind {
                    ScopeKind::Row { iter_code, .. } => {
                        Some(self.expressions.code_by_id(iter_code))
                    }
                    _ => None,
                });
            let read = self.lets_read(iterated, env);
            let need_copy: Vec<(usize, bool)> = snap_ids
                .iter()
                .map(|&rid| {
                    let ScopeKind::Row { elem, .. } = self.scopes[rid].kind else {
                        unreachable!()
                    };
                    let copy = self.expressions.needs_copy(elem);
                    if copy {
                        self.expressions.mark_traits();
                    }
                    (rid, copy)
                })
                .collect();
            out.push_str("let (");
            for &(rid, _) in &need_copy {
                let _ = write!(out, "_snap_{rid}, ");
            }
            out.push_str(") = {\n");
            if !self.model.integers.is_empty() {
                out.push_str("let _rstate = &self.state;\n");
            }
            if !self.model.fields.is_empty() {
                out.push_str("let _rvars = &self.vars;\n");
            }
            for &id in &chain {
                if id == 0 {
                    for &lid in &read {
                        if self.lets[lid].scope == 0 {
                            self.lets[lid].write_stmt(&mut out, &self.expressions, "return None");
                        }
                    }
                    continue;
                }
                let parent = self.scopes[id].parent.unwrap_or(0);
                let prefix = self.scope_child_prefix(parent);
                match self.scopes[id].kind {
                    ScopeKind::Row { iter_code, .. } => {
                        let _ = writeln!(
                            out,
                            "let _items_{id} = &({});",
                            self.expressions.code_by_id(iter_code)
                        );
                        let _ = writeln!(out, "let _item_{id} = &_items_{id}[ii_{id}];");
                        let _ = writeln!(out, "let _idx_{id} = ri_{id} as i64;");
                        let _ = writeln!(out, "let _s{id} = &{prefix}r_{id}.state[ri_{id}];");
                    }
                    ScopeKind::Branch => {
                        let _ = writeln!(
                            out,
                            "let Some(_s{id}) = &{prefix}b_{id}.state else {{ return None; }};"
                        );
                    }
                    ScopeKind::NavCase { nav_id, case_idx } => {
                        let _ = writeln!(
                            out,
                            "let Some(_ne_{id}) = {prefix}n_{nav_id}.entries.get(ri_{id}) else {{ return None; }};\nlet ByldNavBody{nav_id}::C{case_idx}(_s{id}, _route_{id}) = &_ne_{id}.body else {{ return None; }};"
                        );
                    }
                    ScopeKind::Root => unreachable!(),
                }
                if !self.scopes[id].vars.is_empty() {
                    let _ = writeln!(out, "let _v{id} = &_s{id}.vars;");
                }
                for &lid in &read {
                    if self.lets[lid].scope == id {
                        self.lets[lid].write_stmt(&mut out, &self.expressions, "return None");
                    }
                }
            }
            out.push('(');
            for &(rid, copy) in &need_copy {
                if copy {
                    let _ = write!(out, "ByldCopy::byld_copy(_item_{rid}), ");
                } else {
                    let _ = write!(out, "*_item_{rid}, ");
                }
            }
            out.push_str(")\n};\n");
        }

        // Phase 3: disjoint mutable borrows along the scope path + action body.
        if !self.model.integers.is_empty() {
            out.push_str("let _rstate = &mut self.state;\n");
        }
        if !self.model.fields.is_empty() {
            out.push_str("let _rvars = &mut self.vars;\n");
        }
        // The finder has validated the full path, even for a root-only write.
        // Borrow down to the last binding used by the action or its locals.
        let last = chain
            .iter()
            .rposition(|&id| {
                id == 0
                    || needed.contains(&id)
                    || read.iter().any(|&lid| self.lets[lid].scope == id)
                    || ["_s", "_v", "_idx_", "_route_", "_ne_", "_r"]
                        .iter()
                        .any(|stem| flow::mentions(body, &format!("{stem}{id}")))
            })
            .unwrap_or(0);
        for &id in &chain[..=last] {
            if id == 0 {
                for &lid in &read {
                    if self.lets[lid].scope == 0 {
                        self.lets[lid].write_stmt(&mut out, &self.expressions, "return None");
                    }
                }
                continue;
            }
            let parent = self.scopes[id].parent.unwrap_or(0);
            let prefix = self.scope_child_prefix(parent);
            match &self.scopes[id].kind {
                ScopeKind::Row { .. } => {
                    let _ = writeln!(out, "let _s{id} = &mut {prefix}r_{id}.state[ri_{id}];");
                    if needed.contains(&id) {
                        let _ = writeln!(out, "let _item_{id} = &_snap_{id};");
                    }
                    let _ = writeln!(out, "let _idx_{id} = ri_{id} as i64;");
                }
                ScopeKind::Branch => {
                    let _ = writeln!(
                        out,
                        "let Some(_s{id}) = {prefix}b_{id}.state.as_mut() else {{ return None; }};"
                    );
                }
                ScopeKind::NavCase { nav_id, case_idx } => {
                    let _ = writeln!(
                        out,
                        "let Some(_ne_{id}) = {prefix}n_{nav_id}.entries.get_mut(ri_{id}) else {{ return None; }};\nlet ByldNavBody{nav_id}::C{case_idx}(_s{id}, _r{id}) = &mut _ne_{id}.body else {{ return None; }};\nlet _route_{id} = &*_r{id};"
                    );
                }
                ScopeKind::Root => unreachable!(),
            }
            if !self.scopes[id].vars.is_empty() {
                let _ = writeln!(out, "let _v{id} = &mut _s{id}.vars;");
            }
            for &lid in &read {
                if self.lets[lid].scope == id {
                    self.lets[lid].write_stmt(&mut out, &self.expressions, "return None");
                }
            }
        }
        out.push_str(body);
        (true, out)
    }

    fn label(&mut self, el: &'a ElementNode, env: &Bindings<'a>) -> Result<(), Failure> {
        let error = (el.span, "expected a single label without children");
        let [arg] = el.content.as_slice() else {
            return Err(error);
        };
        if arg.name.is_some() || arg.bind || !el.children.is_empty() {
            return Err(error);
        }
        let role = if el.name.as_str() == "Text" {
            layout::Role::Text
        } else {
            layout::Role::Button
        };
        let parts = self.parts(el, env)?;
        let props = self.props_in(&parts.rest, &parts.states, role, el, env)?;
        let (said, label) = self.format_text_arg(arg, env, error, true)?;
        let node = if role == layout::Role::Text {
            let row = self.rows_stack.last().map_or_else(
                || "None".into(),
                |row| format!("Some(({},{}))", row.label_site, row.key),
            );
            props.sent(|props| {
                format!("send(Node::Text {{ label: {label}, row: {row}, props: {props} }});")
            })
        } else {
            let Some(id) = &parts.id else {
                return Err(error);
            };
            let enabled = &parts.enabled;
            props.sent(|props| format!("send(Node::Button {{ label: {label}, action: {id}, enabled: {enabled}, props: {props} }});"))
        };
        self.scopes[self.cur_scope]
            .visit_body
            .push_str(&parts.before);
        if el.anchor_name.is_some() || !self.anchor_aliases(el).is_empty() {
            let target = parts
                .id
                .as_deref()
                .map(|id| format!("Target::Action({id})"));
            self.register_anchor(el, target.as_deref(), &parts.enabled);
        }
        let visit = &mut self.scopes[self.cur_scope].visit_body;
        visit.push_str(&said);
        visit.push_str(&node);
        self.site += 1;
        Ok(())
    }

    fn format_text_arg(
        &mut self,
        arg: &'a Arg,
        env: &Bindings<'a>,
        error: Failure,
        label: bool,
    ) -> Result<(String, String), Failure> {
        let mut args = String::new();
        let mut count = 0usize;
        if let Expr::StrLit(items, span) = &arg.value {
            if self.expressions.source_text_literal(*span).is_some() {
                let value = self.expressions.text(items, *span, &env.values)?;
                let formatted = format!("format_args!(\"{{}}\", {})", self.expressions.code(value));
                let fixed = items.iter().all(|item| matches!(item, StrPart::Text(_)));
                return Ok(if fixed {
                    (String::new(), formatted)
                } else {
                    self.kept_label(formatted)
                });
            }
            for item in items {
                if count > 0 {
                    args.push_str(", ");
                }
                match item {
                    StrPart::Text(text) => {
                        let _ = write!(args, "{text:?}");
                    }
                    StrPart::Interp(expr, spec) => {
                        self.expressions
                            .compile_interp(expr, *spec, &env.values, &mut args)?;
                    }
                }
                count += 1;
            }
        } else {
            let value = self.expressions.compile_in(&arg.value, &env.values, None)?;
            // Legacy labels use Value::to_text for scalar content. Image
            // sources still require strings.
            let scalar_label = label
                && self.expressions.root.editions.at(arg.value.span()) < Edition::E2027
                && !value.optional
                && matches!(value.kind, Kind::Bool | Kind::Int | Kind::Float);
            if value.kind != Kind::Str && !scalar_label {
                return Err(error);
            }
            if value.optional {
                self.expressions.mark_traits();
                let _ = write!(args, "ByldShown(&({}))", self.expressions.code(value));
            } else {
                args.push_str(self.expressions.code(value));
            }
            count = 1;
        }
        let formatted = format!("format_args!({:?}, {args})", "{}".repeat(count));
        let fixed = matches!(&arg.value, Expr::StrLit(items, _)
            if items.iter().all(|item| matches!(item, StrPart::Text(_))));
        Ok(if fixed {
            (String::new(), formatted)
        } else {
            self.kept_label(formatted)
        })
    }

    fn image(&mut self, el: &'a ElementNode, env: &Bindings<'a>) -> Result<(), Failure> {
        let error = (
            el.span,
            "expected a single image source without anchors, children or actions",
        );
        let [arg] = el.content.as_slice() else {
            return Err(error);
        };
        if arg.name.is_some()
            || arg.bind
            || el.action.is_some()
            || el.anchor_name.is_some()
            || !el.children.is_empty()
        {
            return Err(error);
        }
        let parts = self.parts(el, env)?;
        let props = self.props_in(&parts.rest, &parts.states, layout::Role::Image, el, env)?;
        let (said, src) = self.format_text_arg(arg, env, error, false)?;
        let node =
            props.sent(|props| format!("send(Node::Image {{ src: {src}, props: {props} }});"));
        let visit = &mut self.scopes[self.cur_scope].visit_body;
        visit.push_str(&parts.before);
        visit.push_str(&said);
        visit.push_str(&node);
        self.site += 1;
        Ok(())
    }
}

/// Whether something `counts` in `members`: in them, in the views they call,
/// and in what those are given for their slots. `slot` tells what a name that is
/// no view was given, in a body whose own slots are filled already.
fn any_member<'a>(
    members: &'a [Member],
    views: &'a [ViewDecl],
    seen: &mut HashSet<&'a Symbol>,
    slot: &dyn Fn(&Symbol) -> bool,
    counts: &dyn Fn(&Member) -> bool,
    screens: bool,
) -> bool {
    members.iter().any(|m| {
        if counts(m) {
            return true;
        }
        let mut inside =
            |members: &'a [Member]| any_member(members, views, seen, slot, counts, screens);
        match m {
            Member::Element(el) => {
                let given = el.content.iter().any(
                    |arg| matches!(&arg.value, Expr::SlotBlock { members, .. } if inside(members)),
                );
                if given || inside(&el.children) || slot(&el.name) {
                    return true;
                }
                let Some(view) = views.iter().find(|v| v.name == el.name) else {
                    return false;
                };
                if !seen.insert(&view.name) {
                    return false;
                }
                // What its slots are given was looked through where it is
                // written, which is here.
                let found = any_member(&view.body, views, seen, &|_| false, counts, screens);
                seen.remove(&view.name);
                found
            }
            Member::When { then, els, .. } => inside(then) || els.as_deref().is_some_and(inside),
            Member::For { body, .. } => inside(body),
            Member::Route { body, .. } => screens && inside(body),
            _ => false,
        }
    })
}

/// Whether `members` begin with what `cond` says is not nothing, as a `when let`
/// does.
fn narrows(members: &[Member], cond: &Expr) -> bool {
    members.iter().any(
        |member| matches!(member, Member::Let { init, span, .. } if narrowed_by(cond, *span, init)),
    )
}

/// Whether `cond` is that the value a `let` written at `at` takes is not nothing.
fn narrowed_by(cond: &Expr, at: Span, init: &Expr) -> bool {
    matches!(cond,
        Expr::Binary { op: crate::parser::ast::BinOp::Ne, lhs, rhs, span }
            if *span == at && lhs.span() == init.span()
                && matches!(rhs.as_ref(), Expr::Ident(word, _) if word.as_str() == "none"))
}

/// Whether a member keeps something from one frame to the next, or answers to
/// an input, and so has to know which mount of it it is.
fn is_dynamic(member: &Member, own_styles: &HashSet<&Symbol>) -> bool {
    match member {
        Member::For {
            key: Some(Expr::Call { .. } | Expr::StrLit(..) | Expr::Binary { .. }),
            ..
        }
        | Member::Var { .. }
        | Member::Lifecycle { .. }
        | Member::Timer { .. }
        | Member::Shortcut { .. }
        | Member::Change { .. } => true,
        Member::Element(el) => {
            el.action.is_some()
                || el.anchor_name.is_some()
                || el.declaration.is_some()
                || platform::linked(el).is_some()
                || area::is_own(&el.attrs, own_styles)
                || matches!(
                    el.name.as_str(),
                    "Window"
                        | "MenuBar"
                        | "ContextMenu"
                        | "Panel"
                        | "CodeEditor"
                        | "TextField"
                        | "Toggle"
                        | "Checkbox"
                        | "RadioButton"
                        | "Slider"
                        | "NavStack"
                        | "NavHost"
                )
        }
        _ => false,
    }
}

fn is_effect(member: &Member) -> bool {
    matches!(
        member,
        Member::Lifecycle { .. }
            | Member::Timer { .. }
            | Member::Change { .. }
            | Member::MemoryPressure { .. }
    )
}

fn is_nav(member: &Member) -> bool {
    matches!(member, Member::Element(el) if matches!(el.name.as_str(), "NavStack" | "NavHost"))
}

fn field_path<'a>(mut expr: &'a Expr, var: &Symbol) -> Option<Vec<&'a str>> {
    let mut path = Vec::new();
    while let Expr::Member { base, field, .. } = expr {
        path.push(field.as_str());
        expr = base;
    }
    if path.is_empty() {
        return None;
    }
    let Expr::Ident(root, _) = expr else {
        return None;
    };
    if root != var {
        return None;
    }
    path.reverse();
    Some(path)
}

fn literal_field<'a>(mut expr: &'a Expr, path: &[&str]) -> Option<&'a Expr> {
    for segment in path {
        let Expr::Record {
            fields,
            spread: None,
            ..
        } = expr
        else {
            return None;
        };
        expr = &fields.iter().find(|(k, _)| k.as_str() == *segment)?.1;
    }
    Some(expr)
}

/// Whether each item of a list has a key that can be told from here, the value
/// at `path` of it, and no two have the same. Two that surely do are an error.
fn literal_keys_differ(items: &[Expr], path: &[&str], key_kind: Kind) -> Result<bool, Failure> {
    let mut seen_str = HashSet::new();
    let mut seen_int = HashSet::new();
    let mut all_known = true;
    for item in items {
        let Some(key_expr) = literal_field(item, path) else {
            all_known = false;
            continue;
        };
        match key_kind {
            Kind::Str => {
                let Expr::StrLit(parts, _) = key_expr else {
                    all_known = false;
                    continue;
                };
                let key = match parts.as_slice() {
                    [] => "",
                    [StrPart::Text(s)] => s.as_str(),
                    _ => continue,
                };
                if !seen_str.insert(key) {
                    return Err((item.span(), "duplicate row key"));
                }
            }
            Kind::Int => {
                let key = match key_expr {
                    Expr::IntLit(n, _) => *n,
                    Expr::Unary {
                        op: crate::parser::ast::UnOp::Neg,
                        rhs,
                        ..
                    } => {
                        let Expr::IntLit(n, _) = rhs.as_ref() else {
                            all_known = false;
                            continue;
                        };
                        n.wrapping_neg()
                    }
                    _ => continue,
                };
                if !seen_int.insert(key) {
                    return Err((item.span(), "duplicate row key"));
                }
            }
            _ => all_known = false,
        }
    }
    Ok(all_known)
}

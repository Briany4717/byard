//! Lowering an element (RFC-0005).
//!
//! `lower_element` turns one element node into a `RenderNode`: it expands the
//! `..style` spreads, validates the call against the intrinsic's contract,
//! and builds the node for the intrinsic's family (text, boxes, canvas,
//! navigation, overlays, and the rest), lowering the children and routing
//! the structural members (`when`, `for`) to their pools. The `ClipPath` mask
//! a box may carry is split out of its members and lowered here too.

use super::canvas::{
    CachedMesh, PathCommand, flatness, lower_canvas_items, path_fingerprint, tessellate_path,
};
use super::layout::{ForPool, WhenPool};
use super::states::attrs_with_states;
use super::{Interpreter, RenderNode, controller, members_span};
use crate::diagnostics::{CompileError, Span};
use crate::interp::env::{Captured, Value};
use crate::interp::intrinsics::validate_element_in;
use crate::parser::ast::{
    Attr, AttrKind, ElementNode, Expr, LifecycleKind, Member, RemoteState, StateBlock,
};
use crate::symbol::Symbol;

impl Interpreter {
    // A program typically passes the same names to every branch. Callers
    // can also supply a different slice, so check its contents before reuse.
    fn deferred_views(&mut self, names: &[&str]) -> std::rc::Rc<[String]> {
        if self.deferred_names.as_ref() != names {
            self.deferred_names = names.iter().map(|s| (*s).to_owned()).collect();
        }
        std::rc::Rc::clone(&self.deferred_names)
    }

    /// Capture names used by attributes evaluated at layout or paint time.
    /// Numeric literals cannot read bindings. Keep the full scope for events,
    /// state blocks and other expressions, including interpolated strings.
    fn attrs_snapshot(
        &self,
        attrs: &[crate::parser::ast::Attr],
        state_blocks: &[crate::parser::ast::StateBlock],
    ) -> Option<Captured> {
        if state_blocks.is_empty()
            && attrs.iter().all(|attr| {
                matches!(
                    attr.kind,
                    crate::parser::ast::AttrKind::Prop {
                        value: Expr::IntLit(..) | Expr::FloatLit(..) | Expr::AngleLit(..)
                    }
                )
            })
        {
            None
        } else {
            self.capture_env_snapshot()
        }
    }

    /// Whether `value` is, or chooses between, bare words one of which sits at
    /// `span` and names something in scope.
    fn names_bound_word(&self, value: &Expr, span: crate::diagnostics::Span) -> bool {
        match value {
            Expr::Ident(sym, sp) => *sp == span && self.env.lookup(sym).is_some(),
            Expr::Ternary { then, els, .. } => {
                self.names_bound_word(then, span) || self.names_bound_word(els, span)
            }
            _ => false,
        }
    }

    /// Whether `error` is the keyword complaint about a `weight:` or an
    /// `a11y_role:` whose bare word names something in scope (a view parameter,
    /// a `let`, a `var`), in the value itself or in either branch of a `?:`.
    fn is_bound_keyword_word(
        &self,
        attrs: &[crate::parser::ast::Attr],
        error: &CompileError,
    ) -> bool {
        let CompileError::AttributeTypeMismatch { span, .. } = error else {
            return false;
        };
        attrs.iter().any(|a| {
            matches!(a.name.as_str(), "weight" | "a11y_role" | "cursor")
                && matches!(&a.kind, crate::parser::ast::AttrKind::Prop { value }
                    if self.names_bound_word(value, *span))
        })
    }

    /// The generated label follows the button's states, including presses on
    /// its padding. Keep the original selectors and animation spans, but only
    /// forward colour so the label does not paint the button's background.
    fn button_label_states(&mut self, uid: u32, blocks: &[StateBlock]) -> Vec<StateBlock> {
        let mut label = Vec::new();
        for block in blocks {
            let attrs: Vec<_> = block
                .attrs
                .iter()
                .filter(|a| a.name.as_str() == "color")
                .cloned()
                .collect();
            if attrs.is_empty() {
                continue;
            }
            let mut remote = block.remote.clone();
            if !block.states.is_empty() {
                self.remote_targets.insert(uid);
                remote.extend(block.states.iter().map(|&kind| RemoteState {
                    name: Symbol::intern("Button"),
                    kind,
                    span: block.span,
                    target: Some(uid),
                }));
            }
            label.push(StateBlock {
                states: Vec::new(),
                remote,
                attrs,
                viewport: block.viewport.clone(),
                span: block.span,
            });
        }
        label
    }

    // ── element lowering (RFC-0005) ─────────────────────────────────────

    /// The instance a node made of `el` is: the view's, or its own when it takes
    /// a `with` from a style, which others may take too.
    fn node_inst(&mut self, el: &ElementNode, attrs: &[Attr], states: &[StateBlock]) -> u32 {
        let spreads = |attr: &Attr| matches!(attr.kind, AttrKind::Spread { .. });
        if !el.attrs.iter().any(spreads) {
            return self.cur_inst;
        }
        let mut all = attrs
            .iter()
            .chain(states.iter().flat_map(|block| &block.attrs));
        let borrows = all.any(|attr| match &attr.kind {
            AttrKind::Prop { value } => super::intrinsics::animated_anywhere(value),
            AttrKind::Event { .. } | AttrKind::Spread { .. } => false,
        });
        if borrows {
            self.instances.element(self.cur_inst, el.span)
        } else {
            self.cur_inst
        }
    }

    /// Lowers an element to a [`RenderNode`], validating it against the §5
    /// attribute contract first (diagnostics accumulate in [`Interpreter::errors`]).
    /// `known_views` are user `ViewDecl` names in scope.
    pub fn lower_element(&mut self, el: &ElementNode, known_views: &[&str]) -> RenderNode {
        for m in &el.children {
            let (keyword, name, span) = match m {
                Member::Let { name, span, .. } => ("let", name, span),
                Member::Var { name, span, .. } => ("var", name, span),
                _ => continue,
            };
            self.errors.push(CompileError::LetInElementBody {
                span: *span,
                keyword: keyword.to_string(),
                name: name.as_str().to_string(),
                element: el.name.as_str().to_string(),
            });
        }
        // RFC-0016: expand `..style` spreads into a flat attribute set *before*
        // validating or lowering, so everything downstream sees ordinary
        // resolved attributes (and a spread can never leak into the checker).
        let (mut attrs, mut state_blocks) = self.expand_style_spreads(&el.attrs);
        let inst = self.node_inst(el, &attrs, &state_blocks);
        // RFC-0062: `on field.focused` names another element; find it.
        self.resolve_remote_states(&mut state_blocks);
        self.check_element_refs(&attrs);
        // RFC-0066: an `on enter` needs the element to be told apart from the
        // same one on the frame before, which a canvas or a package's native
        // view cannot be. Said, not dropped.
        let contract = super::intrinsics::Contract::of(el);
        if el.name.as_str() == "Canvas" || contract.as_ref().is_some_and(|c| !c.platform()) {
            if let Some(block) = state_blocks.iter().find(|b| {
                b.states
                    .contains(&crate::parser::ast::StyleStateKind::Enter)
            }) {
                self.errors.push(CompileError::InvalidAttributeCombination {
                    span: block.span,
                    message: format!(
                        "`on enter` is for boxes, text and images: a `{}` has no first frame \
                         of its own to start from. Put it on the `Box` around it",
                        el.name.as_str()
                    ),
                });
            }
        }
        // Validate the base *and* every state block's attributes against the
        // intrinsic's contract (an `on hover { bg: … }` must obey the same §5
        // rules as an inline `bg:`); the state attrs are validation-only and do
        // not affect the emitted base set.
        self.check_breakpoints(&state_blocks);
        let to_validate = attrs_with_states(&attrs, &state_blocks);
        let mut found = validate_element_in(el, &to_validate, known_views, Some(&self.theme));
        // The contract reads a bare word in `weight:` or `a11y_role:` as a
        // keyword, because without a scope that is all it can be. Here the
        // scope is known: a word the view binds is a value (`weight: w`,
        // `a11y_role: role`), and is not an error.
        if !found.is_empty() {
            found.retain(|e| !self.is_bound_keyword_word(&to_validate, e));
        }
        self.errors.extend(found);
        // RFC-0038: an `on measure` member is *about* this element, so it is
        // consumed here and never reaches the child list. `el_children` is the
        // element's members minus those declarations, borrowed unchanged in the
        // overwhelming case where there are none.
        let (measure, el_children) = self.lower_measures(el, &attrs);
        // RFC-0062: an element tagged `as name` has the identity its scope
        // declared for the name before lowering began, so that a state block
        // written before the element can name it too.
        let uid = el
            .anchor_name
            .as_ref()
            .and_then(|name| self.declared_uid(name))
            .unwrap_or_else(|| self.fresh_elem_uid());
        // RFC-0077 §2: where it is written and what it is, for a tool.
        self.inspect_note(uid, &el.name, el.span);
        let el_children: &[Member] = &el_children;
        match (el.name.as_str(), contract) {
            ("Text" | "Button", _) if !el.content.is_empty() => {
                let content = self.bind_value(&el.content[0].value);
                if el.name.as_str() == "Button" {
                    // A Button is a decorated box wrapping its label, and the
                    // label is where every typographic property has to land.
                    // The button's box cannot use `size`, `weight`, `font` or
                    // `color` for anything, so leaving them on it made all
                    // four accepted, type-checked and completely inert: a
                    // `Button` set in bold rendered at the theme default with
                    // nothing to say so.
                    let label_attrs = Self::text_shaping_attrs(&attrs);
                    let label_states = self.button_label_states(uid, &state_blocks);
                    let label_uid = self.inspect_made("Text", el.span);
                    RenderNode::Box {
                        name: Symbol::intern("Button"),
                        attrs,
                        state_blocks,
                        anchor_name: el.anchor_name.clone(),
                        children: vec![RenderNode::Text {
                            attrs: label_attrs,
                            state_blocks: label_states,
                            content,
                            env_snapshot: None,
                            inst,
                            uid: label_uid,
                        }],
                        action: el.action.clone(),
                        bound_sig: None,
                        env_snapshot: self.capture_env_snapshot(),
                        measure,
                        uid,
                        inst,
                        clip_path: None,
                    }
                } else {
                    let env_snapshot = self.attrs_snapshot(&attrs, &state_blocks);
                    RenderNode::Text {
                        attrs,
                        state_blocks,
                        content,
                        env_snapshot,
                        inst,
                        uid: (el.anchor_name.is_some() || self.inspect.enabled).then_some(uid),
                    }
                }
            }
            // RFC-0026: a navigation container. Its children are `route`/`tab`
            // cases, not elements, so it never takes the generic container path
            //, it compiles its route table into a pool here and lowers each
            // screen lazily, the first time navigation reaches it.
            ("NavStack" | "NavHost", _) => {
                self.lower_nav(el, uid, &attrs, state_blocks, known_views)
            }
            ("Spacer", _) => RenderNode::Spacer { attrs, inst, uid },
            // Image intrinsic → TextureSampler pipeline.
            // Syntax: Image("path.jpg") #[fit: .cover, width: 200, height: 150]
            ("Image", _) => {
                let src_expr = el.content.first().map_or_else(
                    || Expr::StrLit(vec![], crate::diagnostics::Span::new(0, 0)),
                    |c| c.value.clone(),
                );
                let src = self.bind_value(&src_expr);
                let env_snapshot = self.attrs_snapshot(&attrs, &state_blocks);
                RenderNode::Image {
                    attrs,
                    state_blocks,
                    src,
                    env_snapshot,
                    inst,
                    uid,
                }
            }
            // VectorIcon intrinsic → VectorMSDF pipeline. Content is an
            // asset handle (a `Str` path), like Image's source.
            ("VectorIcon", _) => {
                let src_expr = el.content.first().map_or_else(
                    || Expr::StrLit(vec![], crate::diagnostics::Span::new(0, 0)),
                    |c| c.value.clone(),
                );
                let src = self.bind_value(&src_expr);
                let env_snapshot = self.attrs_snapshot(&el.attrs, &[]);
                RenderNode::Vector {
                    attrs: el.attrs.clone(),
                    src,
                    env_snapshot,
                    inst,
                    uid,
                }
            }
            // RFC-0020: the `Canvas` drawing surface. Its children are shape
            // commands, validated here (never silently ignored) and carried as
            // AST elements, the render walk re-evaluates their parameter
            // expressions every tick, which is what makes them reactive.
            ("Canvas", _) => {
                self.errors.extend(super::intrinsics::validate_canvas_in(
                    el,
                    &to_validate,
                    Some(&self.theme),
                ));
                let shapes = lower_canvas_items(el_children);
                RenderNode::Canvas {
                    attrs,
                    state_blocks,
                    shapes,
                    action: el.action.clone(),
                    env_snapshot: self.capture_env_snapshot(),
                    inst,
                    uid,
                }
            }
            // RFC-0068 §2: a `Window`, a surface of its own. Its content is
            // lowered with its own `window` in scope; what it is, and when it
            // is open, is the surface level's to say (`render_surfaces`).
            (super::surfaces::WINDOW | super::surfaces::PANEL, _) => {
                self.lower_window(el, attrs, uid, el_children, known_views)
            }
            // RFC-0017: the `Overlay` escape-hatch. Its children are lowered
            // normally, but the node itself carries them out of the parent flow
            //, the render walk defers them to the overlay layer.
            ("Overlay", _) => {
                let children = self.lower_members(el_children, known_views);
                RenderNode::Overlay {
                    attrs,
                    children,
                    env_snapshot: self.capture_env_snapshot(),
                    inst,
                    uid,
                }
            }
            // RFC-0071 §3: the menu elements. They are not laid out as
            // ordinary content (a native host draws them, Linux draws them
            // itself), so they lower to their own nodes carrying their title
            // or label, their reactive attributes and, for an item, its
            // action's structural effect.
            ("MenuBar" | "Menu" | "MenuItem" | "Separator" | "ContextMenu", _) => {
                self.lower_menu_element(el, attrs, uid, el_children, known_views)
            }
            // Value widgets: resolve bound signal and keep as leaf nodes.
            // `Checkbox` (RFC-0018) joins them: a `bind: Bool` leaf that owns its
            // square-plus-checkmark visual and flips on tap/Space.
            ("Toggle" | "Slider" | "TextField" | "Checkbox", _) => {
                let bound_sig = if el.controlled(self.editions.at(el.span)) {
                    let sig = self.ctx.create_signal(Value::Bool(false));
                    self.controlled.insert(sig, Value::Bool(false));
                    Some(sig)
                } else {
                    self.resolve_bind_sig(&attrs)
                };
                RenderNode::Box {
                    name: el.name.clone(),
                    attrs,
                    state_blocks,
                    anchor_name: el.anchor_name.clone(),
                    children: Vec::new(),
                    action: el.action.clone(),
                    bound_sig,
                    env_snapshot: self.capture_env_snapshot(),
                    measure,
                    uid,
                    inst,
                    clip_path: None,
                }
            }
            // RFC-0018 `RadioButton`: like the value widgets, but its `value:` is a
            // literal identity (a `Str`), not a bound signal, only `bind:` names
            // the shared group `var`. Resolve *just* `bind` to the group signal;
            // `value` is read from the attrs at render time.
            ("RadioButton", _) => {
                let bound_sig = self.resolve_group_bind_sig(&attrs);
                RenderNode::Box {
                    name: el.name.clone(),
                    attrs,
                    state_blocks,
                    anchor_name: el.anchor_name.clone(),
                    children: Vec::new(),
                    action: el.action.clone(),
                    bound_sig,
                    env_snapshot: self.capture_env_snapshot(),
                    measure,
                    uid,
                    inst,
                    clip_path: None,
                }
            }
            // RFC-0069 §2: an OS view the app declared. The catalog resolved
            // it exactly as it resolves a native view, so this is an element
            // like any other; only its instance lives on the main thread.
            (name, Some(contract)) if contract.platform() => {
                // Views backed by external textures switch out of the
                // subsurface when rotated, scaled, or shaped-clipped, so those
                // attributes are composited accurately rather than approximated.
                #[cfg(feature = "platform-textures")]
                let texture_backed = byard_core::render::platform::uses_external_texture(name);
                #[cfg(not(feature = "platform-textures"))]
                let texture_backed = false;
                if !texture_backed {
                    // RFC-0069 §4: say what the OS view cannot follow exactly,
                    // once per attribute, naming it and the platform.
                    let mut approx = self.platform_approx.clone();
                    approx.extend(approximation_flags(&attrs, false));
                    approx.sort_unstable();
                    approx.dedup();
                    for attribute in approx {
                        self.errors.push(
                            crate::diagnostics::CompileError::PlatformViewApproximated {
                                span: el.span,
                                view: name.to_string(),
                                attribute: attribute.to_string(),
                                platform: std::env::consts::OS.to_string(),
                            },
                        );
                    }
                }
                let slot = self.mount_platform_view(
                    name,
                    el.anchor_name.as_ref(),
                    std::rc::Rc::new(contract),
                );
                RenderNode::Platform {
                    name: el.name.clone(),
                    attrs,
                    state_blocks,
                    env_snapshot: self.capture_env_snapshot(),
                    slot,
                    inst,
                    uid,
                }
            }
            // RFC-0039: a package's native view. Reached here because the
            // catalog resolved the name (`validate_element` has already checked
            // its props and events against the entry the package declared), so
            // by this point it is an element like any other, with a Rust
            // implementation behind it instead of an intrinsic.
            (name, Some(contract)) => {
                let slot = self.mount_native_view(name, el.span, std::rc::Rc::new(contract));
                // The name an action calls commands through now reaches this
                // instance (RFC-0070 §4). A `when` branch that is not shown
                // keeps the `None` slot the declaration recorded.
                if el.anchor_name.is_some() {
                    self.command_targets.insert(
                        uid,
                        super::commands::CommandTarget {
                            declaration: el.declaration.as_ref().map(std::sync::Arc::clone),
                            view: el.name.clone(),
                            slot: Some(slot),
                            generation: self.native_generation,
                        },
                    );
                }
                RenderNode::Native {
                    name: el.name.clone(),
                    attrs,
                    state_blocks,
                    action: el.action.clone(),
                    env_snapshot: self.capture_env_snapshot(),
                    slot,
                    inst,
                    uid,
                }
            }
            _ => {
                // Box / Column / Row / ScrollView and any other container.
                // RFC-0021 collapsing header: a `collapse_header` ScrollView mints
                // a `scroll_fraction` signal (0 = expanded, 1 = collapsed) scoped to
                // its *first* child (the header), the header's descendants read it
                // to interpolate their own size/opacity. The signal is carried on
                // `bound_sig` (unused by a ScrollView) so `render` can drive it.
                // Written as a value (`collapse_header: top != none`) it may be
                // on or off as the program runs, so the binding is made for
                // anything but a literal `false`; paint decides if it drives.
                let collapse = el.name.as_str() == "ScrollView"
                    && attrs.iter().any(|a| {
                        a.name.as_str() == "collapse_header"
                            && matches!(&a.kind, crate::parser::ast::AttrKind::Prop { .. })
                    })
                    && Self::enum_prop(&attrs, "collapse_header") != Some("false");
                // RFC-0037 `clip(path)`: a `Clip`'s `path { … }` child is its
                // mask, not content. Lifted out here so it never reaches the
                // child list, which is what keeps `path` a hard error
                // everywhere else: the slot is claimed by exactly one parent,
                // not by a rule relaxed for everyone.
                let (clip_path, el_children) = self.lift_clip_path(el, el_children);
                let el_children: &[Member] = &el_children;
                // What this container does that an OS view inside it cannot
                // follow exactly, inherited by everything lowered under it.
                let approx = approximation_flags(&attrs, clip_path.is_some());
                let approx_base = self.platform_approx.len();
                self.platform_approx.extend(approx);
                let lowered = if collapse && !el_children.is_empty() {
                    let frac = self.ctx.create_signal(Value::Float(0.0));
                    let snap = self.env.len();
                    self.env
                        .push(Symbol::intern("scroll_fraction"), Value::Signal(frac));
                    self.collapse_depth += 1;
                    let mut kids = self.lower_members(&el_children[..1], known_views);
                    self.collapse_depth -= 1;
                    self.env.truncate(snap);
                    // The rest are counted after the first, as one list, so
                    // each keeps its place in the path (RFC-0077 §2).
                    let first = u32::from(Self::inspect_counts(&el_children[0]));
                    kids.extend(self.lower_members_from(&el_children[1..], known_views, first));
                    (kids, Some(frac))
                } else {
                    (self.lower_members(el_children, known_views), None)
                };
                self.platform_approx.truncate(approx_base);
                let (children, bound_sig) = lowered;
                if el.name.as_str() == "ScrollView" && state_blocks.is_empty() && !collapse {
                    self.enable_row_recycling(&attrs, &children);
                }
                // Ordinary layout containers have no commands of their own.
                // Children capture their own bindings when lowered above.
                let mut env_snapshot = if matches!(el.name.as_str(), "Row" | "Column" | "Box")
                    && el.action.is_none()
                {
                    self.attrs_snapshot(&attrs, &state_blocks)
                } else {
                    self.capture_env_snapshot()
                };
                if el.name.as_str() == "ScrollView" {
                    self.own_offset(&mut attrs, &mut env_snapshot, el.span);
                }
                RenderNode::Box {
                    name: el.name.clone(),
                    attrs,
                    state_blocks,
                    anchor_name: el.anchor_name.clone(),
                    children,
                    action: el.action.clone(),
                    bound_sig,
                    env_snapshot,
                    measure,
                    uid,
                    inst,
                    clip_path,
                }
            }
        }
    }

    /// Evaluates a `Clip`'s mask and opens it as a path clip (RFC-0037
    /// `clip(path)`), returning whether a clip was opened.
    ///
    /// The commands are measured from the `Clip`'s own top-left, the way a
    /// `Canvas`'s are from its own, so a mask is written in the same
    /// coordinates as the content it cuts, and is moved, scaled and turned by
    /// `transform` as that content is. Tessellated through the same
    /// cache a filled path uses and keyed the same way, so a mask whose
    /// commands have not changed costs a lookup and not a tessellation.
    ///
    /// A mask that tessellates to nothing opens nothing, and that is not a
    /// silent failure dressed up: an outline with no area encloses no content,
    /// and the honest rendering of that is the clip's rectangle alone, which
    /// is what the enclosing entry already is.
    pub(super) fn begin_clip_path_mask(
        &mut self,
        mask: &ElementNode,
        corner: [f32; 2],
        transform: &byard_core::frame::Transform,
        frame: &mut byard_core::frame::RenderFrame,
    ) -> bool {
        let mut commands = self.eval_path_commands(&mask.children, corner);
        if commands.len() < 2 {
            return false;
        }
        for command in &mut commands {
            *command = command.map(|at| transform.apply_point(at));
        }
        let even_odd = Self::shape_token(mask, "winding").as_deref() == Some("even_odd");
        self.open_mask(&commands, even_odd, frame)
    }

    /// Opens a path clip over commands already in absolute pixels: the
    /// outline of a `Clip` under a rotated ancestor (RFC-0011).
    pub(super) fn begin_clip_commands(
        &mut self,
        commands: &[PathCommand],
        frame: &mut byard_core::frame::RenderFrame,
    ) -> bool {
        self.open_mask(commands, false, frame)
    }

    /// Tessellates `commands` through the shared mesh cache and opens the
    /// result as a path clip, returning whether anything was opened.
    fn open_mask(
        &mut self,
        commands: &[PathCommand],
        even_odd: bool,
        frame: &mut byard_core::frame::RenderFrame,
    ) -> bool {
        let tolerance = flatness(1.0);
        let key = path_fingerprint(commands, tolerance, even_odd);
        let mesh = if let Some(cached) = self.path_meshes.get_mut(&key) {
            cached.last_used = self.frame_seq;
            std::sync::Arc::clone(&cached.mesh)
        } else {
            let mesh = std::sync::Arc::new(tessellate_path(commands, tolerance, even_odd));
            self.tessellations += 1;
            self.path_meshes.insert(
                key,
                CachedMesh {
                    mesh: std::sync::Arc::clone(&mesh),
                    last_used: self.frame_seq,
                },
            );
            mesh
        };
        if mesh.indices.is_empty() {
            return false;
        }
        let [bx, by, bw, bh] = mesh.bounds;
        frame.begin_clip_path(byard_core::frame::ClipMask {
            mesh,
            bounds: byard_core::frame::Rect::new(bx, by, bw, bh),
        });
        true
    }

    /// Splits a `Clip`'s `path { … }` child off its content (RFC-0037
    /// `clip(path)`), returning the mask and the members that remain.
    ///
    /// Only a `Clip` has the slot, and only one: a second `path` is left in the
    /// children, where the ordinary validator reports it as a shape outside a
    /// `Canvas` with its existing message. Widening that rule to let a mask in
    /// would have let the next thing in by the same door. The mask's own body
    /// is checked here with the same validator a canvas path gets, so a
    /// misspelt command in a mask reads exactly as it would anywhere else.
    fn lift_clip_path(
        &mut self,
        el: &ElementNode,
        members: &[Member],
    ) -> (Option<std::rc::Rc<ElementNode>>, Vec<Member>) {
        if el.name.as_str() != "Clip" {
            return (None, members.to_vec());
        }
        let mut mask = None;
        let mut rest = Vec::with_capacity(members.len());
        for m in members {
            match m {
                Member::Element(child) if child.name.as_str() == "path" && mask.is_none() => {
                    self.errors
                        .extend(crate::interp::intrinsics::validate_path_body(child));
                    mask = Some(std::rc::Rc::new(child.clone()));
                }
                _ => rest.push(m.clone()),
            }
        }
        (mask, rest)
    }

    /// Lowers a slice of `Member`s into child `RenderNode`s, handling
    /// `Element`, `When`, and `For`.
    pub(super) fn lower_members(
        &mut self,
        members: &[Member],
        known_views: &[&str],
    ) -> Vec<RenderNode> {
        self.lower_members_from(members, known_views, 0)
    }

    /// [`lower_members`](Self::lower_members), for members that come after
    /// `first` others of the same parent: each member's place in its
    /// parent, which is a step of an element's structural path (RFC-0077
    /// §2), counts from there.
    pub(super) fn lower_members_from(
        &mut self,
        members: &[Member],
        known_views: &[&str],
        first: u32,
    ) -> Vec<RenderNode> {
        let mut nodes = Vec::new();
        let mut index = first;
        for m in members {
            let path = self.inspect_member_path(m, index);
            if Self::inspect_counts(m) {
                index += 1;
            }
            let saved = path.map(|p| std::mem::replace(&mut self.inspect.path, p));
            self.lower_member_into(m, known_views, &mut nodes);
            self.inspect_restore(saved);
        }
        nodes
    }

    fn lower_member_into(
        &mut self,
        member: &Member,
        known_views: &[&str],
        out: &mut Vec<RenderNode>,
    ) {
        match member {
            // A `content` reference inside a user-view body splices the slot the
            // current instance was called with (RFC-0007 D-A). The slot
            // nodes were pre-lowered in the caller scope.
            Member::Element(e)
                if self
                    .slot_stack
                    .last()
                    .is_some_and(|f| f.get(&e.name).is_some()) =>
            {
                let source = self
                    .slot_stack
                    .last()
                    .and_then(|f| f.get(&e.name))
                    .and_then(Clone::clone);
                if let Some(source) = source {
                    out.extend(self.lower_slot_source(&source));
                }
            }
            Member::Element(e) if self.is_user_view_call(e) => {
                // A user-view call expands into its instantiated subtree, spliced
                // as siblings here (RFC-0007 §2).
                self.lower_user_view_call(e, known_views, out);
            }
            Member::Element(e) => {
                out.push(self.lower_element(e, known_views));
            }
            // RFC-0028 §4b: a lifecycle effect. Lowered here, in the scope it
            // was written in, and emitted as a node so its position in the
            // tree is what decides when it mounts.
            Member::Lifecycle {
                kind,
                binding,
                action,
                ..
            } => {
                let effect = match kind {
                    LifecycleKind::Mount => controller::EffectKind::Mount,
                    LifecycleKind::Unmount => controller::EffectKind::Unmount,
                    LifecycleKind::Open => controller::EffectKind::Open,
                    LifecycleKind::NotificationClick => controller::EffectKind::NotificationClick,
                };
                let lowered =
                    if matches!(kind, LifecycleKind::Open | LifecycleKind::NotificationClick) {
                        self.lower_action(action, binding.clone())
                    } else {
                        self.lower_action(action, None)
                    };
                if let Ok(lowered) = lowered {
                    let index = self.register_effect(effect, lowered);
                    out.push(RenderNode::Effect { index });
                }
            }
            // RFC-0029 §5: a timer effect. Same node, same mount rule and same
            // reply path as a lifecycle effect, which is the point: a timer
            // *is* a repeating mount-scoped effect.
            Member::Timer {
                every,
                dur,
                action,
                span,
            } => {
                // A duration written as nothing never comes: said here, where
                // it is written, and not by a timer that is never armed.
                if matches!(dur, crate::parser::ast::Expr::IntLit(0, _)) {
                    let word = if *every { "every" } else { "after" };
                    self.errors.push(CompileError::InvalidAnimation {
                        span: *span,
                        message: format!(
                            "`{word} 0ms` never fires: a timer needs a duration above zero, \
                             such as `{word} 1s`"
                        ),
                    });
                }
                if let Ok(lowered) = self.lower_action(action, None) {
                    let compute = self.lower_expr(dur, None);
                    let dur = self.ctx.open_memo(compute);
                    let index = self.register_effect(
                        controller::EffectKind::Timer { every: *every, dur },
                        lowered,
                    );
                    out.push(RenderNode::Effect { index });
                }
            }
            // RFC-0071 §2: a shortcut is a structural effect too. Mounting it
            // puts its chord in the program-wide table, unmounting takes it
            // out, and a press runs the action.
            Member::Shortcut {
                chord,
                chord_span,
                attrs,
                action,
                ..
            } => {
                let lowered = self.lower_action(action, None);
                let parsed = byard_core::KeyChord::parse(chord);
                match (lowered, parsed) {
                    (Ok(lowered), Ok(chord)) => {
                        // `enabled:` is reactive: a memo, read when the chord
                        // is pressed, so a change is seen on the next press.
                        // So is `keys:`.
                        let [enabled, keys] = ["enabled", "keys"].map(|name| {
                            let value = attrs.iter().find_map(|attr| match &attr.kind {
                                crate::parser::ast::AttrKind::Prop { value }
                                    if attr.name.as_str() == name =>
                                {
                                    Some(value)
                                }
                                _ => None,
                            })?;
                            let compute = self.lower_expr(value, None);
                            Some(self.ctx.open_memo(compute))
                        });
                        let repeat = self.eval_bool_prop(attrs, "repeat").unwrap_or(false);
                        let index = self.register_effect(
                            controller::EffectKind::Shortcut {
                                chord,
                                keys,
                                enabled,
                                repeat,
                            },
                            lowered,
                        );
                        out.push(RenderNode::Effect { index });
                    }
                    (_, Err(_)) => {
                        self.errors.push(CompileError::UnknownShortcutKey {
                            span: *chord_span,
                            chord: chord.clone(),
                            word: crate::util::unknown_chord_part(chord),
                            hint: crate::util::chord_hint(chord),
                        });
                    }
                    // The action's own errors were pushed by `lower_action`.
                    (Err(_), _) => {}
                }
            }
            // `on change(a, b) => …`: one memo per watched value, read when
            // the effects settle.
            Member::Change {
                watched, action, ..
            } => {
                if let Ok(lowered) = self.lower_action(action, None) {
                    let watched = watched
                        .iter()
                        .map(|value| {
                            let compute = self.lower_expr(value, None);
                            self.ctx.open_memo(compute)
                        })
                        .collect();
                    let index =
                        self.register_effect(controller::EffectKind::Change { watched }, lowered);
                    out.push(RenderNode::Effect { index });
                }
            }
            // RFC-0072 §4: `on memory_pressure(level) => …`, mounted with its
            // enclosing scope and called in mount order on memory pressure.
            Member::MemoryPressure { param, action, .. } => {
                if let Ok(lowered) = self.lower_action(action, Some(param.clone())) {
                    let index =
                        self.register_effect(controller::EffectKind::MemoryPressure, lowered);
                    out.push(RenderNode::Effect { index });
                }
            }
            // RFC-0026: a `route`/`tab` case only means something as a direct
            // child of its container, the nav lowering consumes those without
            // ever coming through here, so anything reaching this arm is
            // misplaced. Diagnosed rather than dropped (no silent failures).
            Member::Route { kind, span, .. } => {
                self.errors.push(CompileError::MisplacedNavCase {
                    span: *span,
                    keyword: kind.as_str().to_string(),
                    container: kind.container().to_string(),
                });
            }
            // RFC-0018 reactive `when`: bind the condition and register a branch
            // cache. Branches are lowered lazily on first selection (see
            // [`WhenPool`]) so an untaken recursive branch never lowers; the
            // driver re-reads the condition each frame and expands the taken one.
            Member::When {
                cond,
                then,
                els,
                span,
                ..
            } => {
                let cond_scope = self.bind_value(cond);
                self.force_new_when(cond_scope, span.start);
                let env_snapshot = self.capture_env_snapshot();
                let known_views = self.deferred_views(known_views);
                let pool = self.alloc_when_pool(WhenPool {
                    cond: cond_scope,
                    at: Some(span.start),
                    branch_spans: (
                        members_span(then),
                        els.as_deref().map_or(Span::new(0, 0), members_span),
                    ),
                    then_ast: then.as_slice().into(),
                    els_ast: els.as_deref().unwrap_or_default().into(),
                    known_views,
                    env_snapshot,
                    inst: self.cur_inst,
                    slots: self.slot_stack.last().cloned(),
                    ctx: self.ctx_chain.clone(),
                    views: self.views.clone(),
                    then: None,
                    els: None,
                    then_scopes: Vec::new(),
                    els_scopes: Vec::new(),
                    last_take: None,
                    leaving: None,
                });
                self.inspect_when_pool(pool);
                out.push(RenderNode::When {
                    cond: cond_scope,
                    pool,
                });
            }
            // RFC-0018 reactive `for`: bind the list as a reactive projection and
            // register a body pool. Bodies are lowered lazily per slot during
            // reconciliation (never per frame); the driver renders one pooled body
            // per current element.
            Member::For {
                var,
                index,
                iter,
                key,
                body,
                span,
                ..
            } => {
                let list_scope = self.bind_value(iter);
                // RFC-0068 §4b: the key is lowered once, reading the loop
                // variable from a scratch signal the reconcile writes each
                // item into. A plain `for` has none of this.
                let keyed = key.as_ref().map(|key| {
                    let key_item = self.ctx.create_signal(Value::Unit);
                    let base = self.env.len();
                    self.env.push(var.clone(), Value::Signal(key_item));
                    self.key_depth += 1;
                    let key_fn = self.lower_expr(key, None);
                    self.key_depth -= 1;
                    self.env.truncate(base);
                    Box::new(super::layout::KeyedFor {
                        key_item,
                        key_fn: Some(key_fn),
                        key_span: key.span(),
                        index_slots: Vec::new(),
                        keys: Vec::new(),
                        spare: Vec::new(),
                    })
                });
                let env_snapshot = self.capture_env_snapshot();
                let known_views = self.deferred_views(known_views);
                let pool = self.alloc_for_pool(ForPool {
                    recycling: None,
                    list: list_scope,
                    item_var: var.clone(),
                    index_var: index.clone(),
                    body: body.as_slice().into(),
                    known_views,
                    env_snapshot,
                    inst: self.cur_inst,
                    slots: self.slot_stack.last().cloned(),
                    ctx: self.ctx_chain.clone(),
                    views: self.views.clone(),
                    item_slots: Vec::new(),
                    bodies: Vec::new(),
                    slot_scopes: Vec::new(),
                    len: 0,
                    leaving_to: 0,
                    leaving_since: 0,
                    keyed,
                });
                self.inspect_for_pool(pool, *span);
                out.push(RenderNode::For {
                    pool,
                    list: list_scope,
                });
            }
            _ => {}
        }
    }
}

/// What an element does that an OS view inside it cannot follow exactly
/// (RFC-0069 §4), as the attribute names the warning uses.
///
/// A rounded clip and a partial opacity are exact where the host can set a
/// corner radius and a layer opacity (macOS, Windows), so they are only named
/// on a platform that ignores them. A rotation or a scale is approximated
/// everywhere, and a path clip is not a rounded rectangle at all.
fn approximation_flags(attrs: &[Attr], path_clip: bool) -> Vec<&'static str> {
    let exact_extras = cfg!(any(target_os = "macos", target_os = "windows"));
    let mut out = Vec::new();
    if path_clip {
        out.push("clip(path)");
    }
    for attr in attrs {
        match attr.name.as_str() {
            "rotate" => out.push("rotate"),
            "scale" => out.push("scale"),
            "radius" | "rrect" if !exact_extras => out.push("rounded clip"),
            "opacity" if !exact_extras => out.push("opacity"),
            _ => {}
        }
    }
    out
}

//! Headless semantic validation of a resolved program (no `wgpu`/`winit`),
//! the check `byard check` runs and the editor's language server shares, so
//! the two cannot disagree about what is wrong with a project.

use crate::CompileError;
use crate::diagnostics::Span;
use crate::interp::eval::Interpreter;
use crate::interp::theme::Theme;
use crate::parser::ast::ViewDecl;
use crate::resolve::ResolvedProgram;

/// Validates `program` against `theme` (RFC-0022), the design-token set
/// `inject Theme as t` resolves to, so a custom manifest token is not flagged
/// `UnknownThemeToken`.
///
/// Resolve and parse errors short-circuit; otherwise every `View` is lowered
/// (every branch of it, shown or not) and rendered into a throwaway
/// [`RenderFrame`](byard_core::frame::RenderFrame), so attribute-contract and
/// `Len`-form validation checks, which run during lowering and render, are
/// exercised across the whole module graph.
#[must_use]
pub fn check_program(program: &ResolvedProgram, theme: Theme) -> Vec<CompileError> {
    check_views_where(program, theme, |_| true)
}

/// [`check_program`] for a project in `assets`, the directory its `Image`
/// and `VectorIcon` paths are relative to, so the pictures the check draws
/// are looked for there and not in the working directory.
#[must_use]
pub fn check_program_at(
    program: &ResolvedProgram,
    theme: Theme,
    assets: &std::path::Path,
) -> Vec<CompileError> {
    check_views(program, theme, Some(assets), |_| true)
}

/// Like [`check_program`], but lowers and renders only the views `wanted`
/// accepts. Every view is still loaded, so the ones that are checked resolve
/// the ones that are not.
///
/// What an editor needs on a keystroke: the diagnostics of the file in front
/// of the person, in a program of many, without paying for the rest.
#[must_use]
pub fn check_views_where(
    program: &ResolvedProgram,
    theme: Theme,
    wanted: impl Fn(&ViewDecl) -> bool,
) -> Vec<CompileError> {
    check_views(program, theme, None, wanted)
}

fn check_views(
    program: &ResolvedProgram,
    theme: Theme,
    assets: Option<&std::path::Path>,
    wanted: impl Fn(&ViewDecl) -> bool,
) -> Vec<CompileError> {
    // Lowering finds the attribute errors, and it is only trusted with all it
    // says in a view that has no error: elsewhere what the view would draw is
    // not known, and lowering it would pile follow-on errors onto the real
    // one. What an element's own text settles, an attribute it does not have
    // or two that do not go together, is told there too, so that one run says
    // it. A view that could not be read is left alone, and an error that
    // leaves the whole program in doubt holds back all of it. A warning is
    // only advice, and holds back nothing.
    let blocking: Vec<&CompileError> = program.errors.iter().filter(|e| !e.is_warning()).collect();
    let inside = |inner: Span, outer: Span| outer.start <= inner.start && inner.end <= outer.end;
    // What is checked one at a time: each view, and each preview (RFC-0077
    // §7), whose root spans the whole `preview` declaration.
    let units: Vec<&ViewDecl> = program
        .views
        .iter()
        .chain(program.previews.iter().map(|p| &p.root))
        .collect();
    let in_a_view = |span: Span| units.iter().any(|v| inside(span, v.span));
    if blocking
        .iter()
        .any(|e| ends_the_check(e) || (is_unread(e) && !in_a_view(e.span())))
    {
        return program.errors.clone();
    }
    // An error outside every view (a type, a function, a constant) can change
    // what any view means.
    let all_in_doubt = blocking.iter().any(|e| !in_a_view(e.span()));
    let unread = |v: &ViewDecl| {
        blocking
            .iter()
            .any(|e| is_unread(e) && inside(e.span(), v.span))
    };
    let clean: Vec<Span> = units
        .iter()
        .filter(|v| !all_in_doubt && !blocking.iter().any(|e| inside(e.span(), v.span)))
        .map(|v| v.span)
        .collect();
    let doubted: Vec<Span> = units
        .iter()
        .filter(|v| !unread(v) && !clean.contains(&v.span))
        .map(|v| v.span)
        .collect();
    let has_errors = !blocking.is_empty();
    let wanted = |v: &ViewDecl| wanted(v) && !unread(v);
    // Told beside the errors there are already: anything in a view that has
    // none, and in one that has some only what its own text settles, away
    // from what is already told.
    let to_tell = |e: &CompileError| {
        let at = e.span();
        !has_errors
            || clean.iter().any(|v| inside(at, *v))
            || (settled_by_the_element(e)
                && doubted.iter().any(|v| inside(at, *v))
                && !blocking.iter().any(|told| {
                    let told = told.span();
                    told.start < at.end && at.start < told.end
                }))
    };

    let known: Vec<&str> = program.views.iter().map(|v| v.name.as_str()).collect();
    let mut interp = Interpreter::new();
    interp.set_theme(theme);
    if let Some(dir) = assets {
        interp.set_asset_root(dir);
    }
    interp.set_checking(true);
    // RFC-0029 §7: the framework's own capability names are knowable
    // statically, so `inject Http as http` resolves here and its calls are
    // checked. App controllers are package-specific. Filter their injection
    // warnings below by the location of the declaration.
    //
    // The *provided* names, not the reserved ones: `Timer` is reserved because
    // `every`/`after` own the word and has no controller behind it, so
    // declaring it would call `inject Timer as t` checkable and let a runtime
    // failure through. Asking for the names rather than building a registry
    // also keeps the checker off the filesystem: constructing one resolves a
    // data directory and opens a store the app owns.
    let capabilities = byard_core::cap::provided_names();
    interp.declare_controllers(&capabilities);
    // Build the user-`View` registry once for the whole program so user-view
    // calls resolve and expand during lowering (RFC-0007 §1).
    interp.load_views(&program.views);
    let mut frame = byard_core::frame::RenderFrame::new();
    for view in units.iter().filter(|v| wanted(v)) {
        let tree = interp.lower_view(view, &known);
        interp.tick();
        interp.render(&tree, &mut frame, 1024.0, 768.0);
        frame.clear();
        // Lowering is lazy: a tab that is not the active one, a route the
        // initial path misses, a `when` that starts false and a `for` over a
        // list that has not loaded are not lowered by the render above, so
        // their diagnostics would wait for the first time somebody opens
        // them. Lower each once more, offline (nothing is mounted).
        interp.lower_every_branch();
    }
    let mut errors: Vec<CompileError> = program.errors.clone();
    for e in interp.errors() {
        if let CompileError::UncheckableInject { name, span } = e
            && program
                .source_map
                .controllers_at(*span)
                .is_some_and(|table| table.contains_key(name))
        {
            continue;
        }
        if !to_tell(e) {
            continue;
        }
        // The same branch of a view reached through two callers reports the
        // same error twice.
        if !errors.contains(e) {
            errors.push(e.clone());
        }
    }
    // The lints: warnings about names, which no run depends on, and which
    // wait for a program with no error.
    if !has_errors {
        let skipped = |span: Span| units.iter().any(|v| !wanted(v) && inside(span, v.span));
        errors.extend(
            program
                .lints
                .iter()
                .filter(|lint| !skipped(lint.span()))
                .cloned(),
        );
    }
    errors
}

/// Whether `error` says the source could not be read there, so what was made
/// of it is a guess.
fn is_unread(error: &CompileError) -> bool {
    matches!(
        error.kind(),
        "UnexpectedChar"
            | "UnexpectedToken"
            | "UnterminatedString"
            | "UnterminatedComment"
            | "NestingTooDeep"
            | "StringNestingTooDeep"
            | "KeywordAsName"
            | "MixedTernaryPrecedence"
            | "WrongAttributeSeparator"
    )
}

/// Whether `error` leaves nothing that can be lowered: the program was not put
/// together, or something in it refers to itself.
fn ends_the_check(error: &CompileError) -> bool {
    matches!(
        error.kind(),
        "Project"
            | "UnknownPackage"
            | "UnknownImportSymbol"
            | "ImportAfterView"
            | "NameCollision"
            | "PackageCycle"
            | "DuplicateViewName"
            | "RecursiveFunction"
            | "RecursiveView"
            | "ViewExpansionLimit"
            | "ConstantCycle"
    )
}

/// Whether what `error` says is settled by what is written on the element, so
/// that no other mistake in the view can have caused it.
fn settled_by_the_element(error: &CompileError) -> bool {
    matches!(
        error.kind(),
        "UnknownAttribute"
            | "InvalidAttributeCombination"
            | "ConflictingSpacingField"
            | "KeyNeedsFocus"
            | "AutofocusNeedsFocus"
            | "AttributeNeedsRole"
            | "UnknownStyleState"
            | "DuplicateStateBlock"
            | "LayoutInStateBlock"
            | "LayoutPropNotAnimatable"
            | "UnknownAnimation"
            | "UnknownBreakpoint"
            | "InvalidGridTemplate"
            | "UnknownShapeCommand"
            | "UnknownShapeParam"
            | "ShapeOutsideCanvas"
            | "ExclusiveNeedsEdge"
            | "SizeOnStretchedAxis"
            | "PanelTakesNoKeys"
    )
}

#[cfg(test)]
mod tests {
    use crate::resolve::{PackageProvider, SourceFile, resolve_program};

    use super::*;

    /// A view is checked with no arguments, so a field of a parameter has no value
    /// yet, which is not the same as not being a number.
    #[test]
    fn a_field_of_a_parameter_can_place_an_element() {
        let errors = |place: &str| {
            let source = format!(
                "type P = {{ x: Int, y: Float }}\n\
                 View Main() {{ One({{ x: 3, y: 4.0 }}) }}\n\
                 View One(p: P) {{\n\
                 Text(\"{{p.x}}\")\n\
                 Box #[width: 9, height: 9, {place}] {{}}\n}}"
            );
            let files = vec![SourceFile {
                name: "main.byd".to_string(),
                source,
            }];
            check_program(
                &resolve_program(files, &mut NoPackages),
                Theme::byard_base(),
            )
            .iter()
            .map(|e| e.kind().to_string())
            .collect::<Vec<_>>()
        };
        for place in [
            "translate: (p.x, p.y)",
            "translate: (x: p.x, y: p.y)",
            "translate.y: p.y",
            "scale: p.y",
            "p: p.x",
            "p: 4 + p.x * 14",
            "p: (left: 4 + p.x * 14, right: p.y)",
            "p: (p.x, 4)",
            "radius: p.x",
            "radius: (p.x, 4, 4, p.x)",
        ] {
            assert_eq!(errors(place), [] as [String; 0], "{place}");
        }
        for place in [
            "translate: (p.x, \"a\")",
            "p: (left: \"a\")",
            "radius: \"a\"",
        ] {
            let errors = errors(place);
            assert!(!errors.is_empty(), "{place}");
            assert!(
                errors.iter().all(|e| e == "AttributeTypeMismatch"),
                "{place}: {errors:?}"
            );
        }
    }

    /// The columns may be as many as a list given to the view has.
    #[test]
    fn a_grid_can_have_a_column_for_each_of_a_parameter() {
        let grid = |columns: &str| {
            kinds_of(&format!(
                "View Main() {{ Cells([\"a\", \"b\"]) }}\n\
                 View Cells(names: List<Str>) {{\n\
                 let all = names.map(n => \"1fr\").join(\" \")\n\
                 Grid #[columns: {columns}] {{ for n in names {{ Text(n) }} }}\n\
                 Text(all) }}"
            ))
        };
        assert_eq!(grid("\"repeat({names.len}, 1fr)\""), [] as [&str; 0]);
        assert_eq!(grid("all"), [] as [&str; 0]);
        assert_eq!(grid("\"repeat(2, 1fx)\""), ["InvalidGridTemplate"]);
        assert_eq!(grid("\"\""), ["InvalidGridTemplate"]);
    }

    struct NoPackages;

    impl PackageProvider for NoPackages {
        fn package_files(&mut self, _: &str, _: &str) -> Result<Vec<SourceFile>, String> {
            Err("no packages".to_string())
        }
    }

    fn kinds_of(source: &str) -> Vec<&'static str> {
        let program = resolve_program(
            vec![SourceFile {
                name: "main.byd".to_string(),
                source: source.to_string(),
            }],
            &mut NoPackages,
        );
        check_program(&program, Theme::byard_base())
            .iter()
            .map(CompileError::kind)
            .collect()
    }

    #[test]
    fn a_preview_is_lowered_as_a_view_is() {
        // RFC-0077 §7: the call names a view that is not there, which only
        // lowering, which knows the built-in elements too, can tell.
        let found =
            kinds_of("View Main() { Text(\"hi\") }\npreview \"gone\" { Bagde(label: \"x\") }\n");
        assert_eq!(found, ["UnknownView"]);
    }

    #[test]
    fn an_error_in_a_preview_holds_back_only_that_preview() {
        // The views are still lowered, so the attribute error in `Main` is
        // told beside the preview's own.
        let found = kinds_of(
            "View Main() { Text(\"hi\") #[colour: 1] }\nView Badge(label: Str) { Text(label) }\npreview \"wrong\" { Badge(label: 3) }\n",
        );
        assert_eq!(found, ["ArgumentTypeMismatch", "UnknownAttribute"]);
    }
}

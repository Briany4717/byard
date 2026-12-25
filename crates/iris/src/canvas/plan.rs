//! Which cells the canvas shows for a program: the pinned previews, the
//! file's previews in their variants, and a made-up preview for each view
//! of the file that has none.

use byard_compiler::preview::Preview;

use super::host::Show;
use super::made_up;
use super::project::{Overlay, ProjectFiles, Resolved};
use super::state::CellState;
use super::variants::{Variant, VariantSet};

/// A cell the program asks for.
pub(super) struct Planned {
    pub state: CellState,
    pub variant: Variant,
    /// The preview it runs, by its place in the program's previews, unless
    /// it is held back.
    pub preview: Option<usize>,
    /// Why the preview is not drawn: an error in it, or values that could
    /// not be made up.
    pub held: Option<String>,
}

/// The file a preview is written in, by its id.
fn file_of(project: &ProjectFiles, resolved: &Resolved, preview: &Preview) -> String {
    resolved
        .locate(project, preview.span)
        .map(|(id, _, _)| id)
        .unwrap_or_default()
}

/// The first error of the program inside `preview`, as `byard check` words
/// it: the preview is held back and the others drawn.
fn error_in(resolved: &Resolved, preview: &Preview) -> Option<String> {
    resolved
        .program
        .errors
        .iter()
        .filter(|e| !e.is_warning())
        .find(|e| {
            let span = e.span();
            span.start >= preview.span.start && span.end <= preview.span.end
        })
        .map(|e| resolved.program.source_map.render_line(e))
}

/// The cells of `show` on the program `resolved`: the pinned previews that
/// are not in the file, then the file's previews, each in its variants, and
/// a made-up preview for each view of the file that has none.
pub(super) fn plan_cells(
    project: &ProjectFiles,
    show: &Show,
    resolved: &Resolved,
    made_up: &[(String, Result<String, String>)],
) -> Vec<Planned> {
    let project_dark = resolved.theme.active_dark;
    let previews = &resolved.program.previews;
    let mut plan = Vec::new();
    let mut add = |at: usize, file: String, group: &str, variants: Vec<Variant>| {
        let preview = &previews[at];
        let made = made_up
            .iter()
            .find(|(view, _)| preview.view.as_str() == view && preview.name == made_up::NAME);
        let held = error_in(resolved, preview);
        for variant in variants {
            let mut state = CellState {
                id: format!("{}@{}", preview.address, variant.key()),
                address: preview.address.clone(),
                view: preview.view.as_str().to_string(),
                name: preview.name.clone(),
                file: file.clone(),
                group: group.to_string(),
                label: variant.label(),
                width: i64::from(variant.size.0),
                height: i64::from(variant.size.1),
                dark: variant.dark,
                ..CellState::default()
            };
            if let Some((_, Ok(source))) = made {
                state.made_up = true;
                state.made_up_source.clone_from(source);
            }
            plan.push(Planned {
                state,
                variant,
                preview: Some(at),
                held: held.clone(),
            });
        }
    };
    for address in &show.pinned {
        let Some(at) = previews.iter().position(|p| &p.address == address) else {
            continue;
        };
        let preview = &previews[at];
        let file = file_of(project, resolved, preview);
        if file == show.file {
            continue;
        }
        let own = VariantSet::parse("own", "own").map_or_else(
            |_| Vec::new(),
            |set| {
                set.expand(
                    preview.size,
                    preview
                        .scheme
                        .map_or(project_dark, byard_compiler::preview::Scheme::is_dark),
                )
            },
        );
        add(at, file, "pinned", own);
    }
    let matrix = VariantSet::matrix();
    for (at, preview) in previews.iter().enumerate() {
        let file = file_of(project, resolved, preview);
        if file != show.file {
            continue;
        }
        let set = if show.matrix.as_deref() == Some(preview.address.as_str()) {
            &matrix
        } else {
            &show.variants
        };
        let own_dark = preview
            .scheme
            .map_or(project_dark, byard_compiler::preview::Scheme::is_dark);
        let variants = set.expand(preview.size, own_dark);
        add(at, file, "file", variants);
    }
    // A view whose values could not be made up is a cell that says why.
    plan.extend(made_up.iter().filter_map(|(view, made)| {
        made.as_ref()
            .err()
            .map(|why| cannot_make(view, why, &show.file, project_dark))
    }));
    plan
}

/// The cell of `view`, in `file`, whose values could not be made up: it
/// says `why` in place of a drawing.
fn cannot_make(view: &str, why: &str, file: &str, dark: bool) -> Planned {
    let size = byard_compiler::preview::DEFAULT_SIZE;
    Planned {
        state: CellState {
            id: format!("{view}/{}@none", made_up::NAME),
            address: format!("{view}/{}", made_up::NAME),
            view: view.to_string(),
            name: made_up::NAME.to_string(),
            file: file.to_string(),
            group: "file".to_string(),
            width: i64::from(size.0),
            height: i64::from(size.1),
            made_up: true,
            ..CellState::default()
        },
        variant: Variant {
            size,
            dark,
            preset: super::variants::SizePreset::Own,
        },
        preview: None,
        held: Some(why.to_string()),
    }
}

/// The program's first error outside the previews, and its line in the
/// file in focus (0 elsewhere): while there is one, no preview is drawn
/// anew, since a program with an error is no picture of it.
pub(super) fn program_problem(
    project: &ProjectFiles,
    resolved: &Resolved,
    file: &str,
    texts: &Overlay,
) -> Option<(String, i64)> {
    let previews = &resolved.program.previews;
    let error = resolved.program.errors.iter().find(|e| {
        let span = e.span();
        !e.is_warning()
            && !previews
                .iter()
                .any(|p| span.start >= p.span.start && span.end <= p.span.end)
    })?;
    let line = match resolved.locate(project, error.span()) {
        Some((id, start, _)) if id == file => {
            let text = project.text(&id, texts).ok().flatten();
            text.map_or(0, |text| {
                let (line, _) = byard_compiler::resolve::line_col(&text, start as usize);
                i64::try_from(line).unwrap_or(0)
            })
        }
        _ => 0,
    };
    Some((resolved.program.source_map.render_line(error), line))
}

/// `errors` as the canvas shows a fault: the first one's headline.
pub(super) fn errors(resolved: &Resolved, errors: &[byard_compiler::CompileError]) -> String {
    errors
        .first()
        .map(|e| resolved.program.source_map.render_line(e))
        .unwrap_or_default()
}

//! The overflow marks (the canvas's overflow detector): text cut by its box
//! and elements past their parent are marked in every variant a preview is
//! drawn in, and a layout that fits has none.

use iris::canvas::PreviewHost;

use crate::canvas::{drawn, project, show, wait};

const PARTS: &str = "\
View Label(text: Str) {
    Column #[width: 300, p: 8, gap: 4] {
        Text(text) #[wrap: false]
        Text(\"fits\")
    }
}

View Strip() {
    Column #[width: 100, height: 40] {
        Box #[width: 160, height: 20] {}
    }
}

preview \"long\" #[size: (320, 60)] { Label(text: \"a label that is much longer than three hundred pixels can hold on one line\") }

preview \"short\" #[size: (320, 60)] { Label(text: \"short\") }

preview \"strip\" #[size: (120, 60)] { Strip() }

View Name(text: Str) {
    Row #[width: 200, p: 8] {
        Text(text) #[width: 80, wrap: false]
    }
}

preview \"fixed\" #[size: (200, 40)] { Name(text: \"a name too long for eighty pixels\") }
";

fn overflows_of<'s>(
    state: &'s iris::canvas::CanvasState,
    address: &str,
) -> Vec<&'s iris::canvas::overflow::Overflow> {
    state
        .cells
        .iter()
        .filter(|c| c.address == address)
        .flat_map(|c| c.overflows.iter())
        .collect()
}

#[test]
fn cut_text_and_an_element_past_its_parent_are_marked_and_a_fitting_one_is_not() {
    let root = project(
        "overflow",
        &[
            ("main.byd", "View Main() { Text(\"main\") }\n"),
            ("parts.byd", PARTS),
        ],
    );
    let host = PreviewHost::start().unwrap();
    host.show(show(&root, "src/parts.byd"));
    // A preview's first frame may come before its text is measured, so the
    // marks are waited for too.
    let state = wait(&host, "the previews drew and were marked", |state| {
        drawn(state)
            && state
                .cells
                .iter()
                .all(|c| c.address != "Label/long" || !c.overflows.is_empty())
            && !overflows_of(state, "Name/fixed").is_empty()
            && !overflows_of(state, "Strip/strip").is_empty()
    });
    assert_eq!(state.problem, "", "{state:#?}");

    // Every variant of the long label marks its cut text, and only it.
    let long = overflows_of(&state, "Label/long");
    let variants = state
        .cells
        .iter()
        .filter(|c| c.address == "Label/long")
        .count();
    assert!(variants >= 2, "{state:#?}");
    assert_eq!(long.len(), variants, "{long:#?}");
    assert!(
        long.iter()
            // How far depends on the system's font.
            .all(|o| o.what == "text"
                && o.note.starts_with("Text runs ")
                && o.note.ends_with(" px past Column")),
        "{long:#?}"
    );

    assert_eq!(overflows_of(&state, "Label/short").len(), 0);

    // A box of its own width that its text does not fit: the text is cut.
    let fixed = overflows_of(&state, "Name/fixed");
    assert_ne!(fixed.len(), 0);
    assert!(
        fixed.iter().all(|o| o.what == "text"
            && o.note.starts_with("Text cut")
            && o.note.ends_with("box of 80 × 17")),
        "{fixed:#?}"
    );

    let strip = overflows_of(&state, "Strip/strip");
    assert_ne!(strip.len(), 0);
    assert!(
        strip
            .iter()
            .all(|o| o.what == "box" && o.note == "Box reaches 60 px past Column"),
        "{strip:#?}"
    );
    // The part past the column: from its right edge, 60 wide.
    assert!(
        strip
            .iter()
            .all(|o| (o.x - 100.0).abs() < 0.01 && (o.w - 60.0).abs() < 0.01)
    );
}

#[test]
fn changing_another_preview_keeps_the_marks_of_an_idle_cell() {
    let root = project(
        "overflow-plan",
        &[
            ("main.byd", "View Main() { Text(\"main\") }\n"),
            ("parts.byd", PARTS),
        ],
    );
    let host = PreviewHost::start().unwrap();
    host.show(show(&root, "src/parts.byd"));
    let before = wait(&host, "the strip was marked", |state| {
        drawn(state) && !overflows_of(state, "Strip/strip").is_empty()
    });
    let mut next = show(&root, "src/parts.byd");
    next.matrix = Some("Label/short".to_owned());
    host.show(next);
    let after = wait(&host, "the matrix was published", |state| {
        state.matrix == "Label/short"
    });
    assert_eq!(
        overflows_of(&after, "Strip/strip"),
        overflows_of(&before, "Strip/strip")
    );
}

/// What a person sees first has nothing marked in it.
#[test]
fn a_program_to_begin_with_fits_in_its_previews() {
    let within = crate::common::scratch("overflow-starters");
    let path = within.to_string_lossy();
    for starter in ["screen", "list", "blank"] {
        let root = iris::projects::create(starter, &path, starter).unwrap();
        let host = PreviewHost::start().unwrap();
        host.show(show(&root, "main.byd"));
        let state = wait(&host, "the previews drew", drawn);
        assert_eq!(state.problem, "", "{state:#?}");
        let marks: Vec<_> = state.cells.iter().flat_map(|c| &c.overflows).collect();
        assert!(marks.is_empty(), "{starter}: {marks:#?}");
    }
}

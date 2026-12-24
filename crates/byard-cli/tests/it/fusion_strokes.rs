//! Shapes that melt together have one edge, so what is asked of the edge of one of
//! them is told: a stroke that would do nothing is a warning and the check passes,
//! a dash that cannot be drawn at all is an error. Both are files a reader can open.

use std::path::Path;

use crate::example::byard;

fn check(fixture: &str) -> (bool, String) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    byard(&["check".as_ref(), dir.join(fixture).as_os_str()])
}

#[test]
fn an_inert_stroke_is_a_warning_and_a_dash_an_error() {
    let (ok, said) = check("fusion_inert_stroke");
    assert!(ok, "what does nothing does not fail the build: {said}");
    assert!(said.contains("0 errors, 1 warning"), "{said}");
    assert!(said.contains("warning[StrokeInFusionGroup]"), "{said}");

    let (ok, said) = check("fusion_dashed_stroke");
    assert!(!ok, "{said}");
    assert!(said.contains("error[DashOnFusedStroke]"), "{said}");
}

//! Glowjar is written in byld, and `byard check` passes on it.

use byard_project::manifest::Manifest;

#[test]
fn byard_check_finds_no_error_in_glowjar() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = Manifest::discover(Some(dir)).expect("Glowjar's byard.toml");
    let (program, _) =
        byard_project::deps::resolve_project(&manifest).expect("Glowjar's program resolves");
    let mut diagnostics = byard_project::check::check_program(&program, manifest.theme.clone());
    diagnostics.retain(|d| !manifest.allows(d));
    let lines: Vec<String> = diagnostics
        .iter()
        .map(|d| program.source_map.render_line(d))
        .collect();
    // The one warning a static check gives: it cannot see the controller,
    // which the Rust half registers when the app starts.
    let unexpected: Vec<&String> = lines
        .iter()
        .filter(|l| !l.contains("[UncheckableInject]"))
        .collect();
    assert!(unexpected.is_empty(), "{}", lines.join("\n"));
}

/// Every view is written as `byard fmt` writes it. A file that is not is
/// formatted into the temporary folder, and the failure says where, so the
/// difference can be looked at.
#[test]
fn the_views_are_formatted_as_byard_fmt_formats_them() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut unformatted = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir(&src)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "byd"))
        .collect();
    files.sort();
    assert_ne!(files.len(), 0);
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let formatted = byard_compiler::fmt::format(&text)
            .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        if formatted != text {
            let out = std::env::temp_dir()
                .join("glowjar-fmt")
                .join(file.file_name().unwrap());
            std::fs::create_dir_all(out.parent().unwrap()).unwrap();
            std::fs::write(&out, formatted).unwrap();
            unformatted.push(format!("{} (formatted: {})", file.display(), out.display()));
        }
    }
    assert!(
        unformatted.is_empty(),
        "not formatted:\n{}",
        unformatted.join("\n")
    );
}

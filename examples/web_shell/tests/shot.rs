//! `App::shot` draws the example's own UI headless (RFC-0069 section 11).
//!
//! The platform view has no OS view in a shot: the page area is what Byard
//! draws, with the element laid out where the OS view would be. This is the
//! picture the shell's screens are reviewed from without a window.

#[test]
fn the_shell_draws_itself_without_a_window() {
    let dir = std::env::temp_dir().join(format!("web-shell-shot-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a directory for the picture");
    let out = dir.join("shell.png");
    match web_shell::app().shot(&out, &byard::Shot::after(0)) {
        Ok(()) => {
            let bytes = std::fs::metadata(&out).expect("the picture").len();
            assert!(
                bytes > 1000,
                "the picture is {bytes} bytes: nothing was drawn"
            );
        }
        Err(byard::ByardError::Platform(e)) if e.contains("no GPU adapter") => {
            eprintln!("shot: skipped, {e}");
        }
        Err(e) => panic!("the headless shot failed: {e}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

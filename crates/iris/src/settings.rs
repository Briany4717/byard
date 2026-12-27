//! The settings: every one there is, what it is for and what it is when nobody
//! says otherwise, in one table.
//!
//! The names are the ones Zed gives the same things, so a `settings.json` of
//! Zed's can be copied, and what Iris has no use for in it is let be. The user's
//! file is in Iris's data directory. A project may have its own, in
//! `.iris/settings.json`, which is read over it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use byard_core::KeyChord;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::themes::{Wardrobe, Worn};
use crate::words::{self, Language};

pub mod jsonc;

/// The name of a file of settings.
pub(crate) const FILE: &str = "settings.json";

/// What a setting takes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// Yes or no.
    Switch,
    /// One of these words, each with what a person reads for it.
    Choice(&'static [(&'static str, &'static str)]),
    /// A number from the first to the second, by steps of the third.
    Number(f64, f64, f64),
    /// A text, with what is shown while there is none.
    Text(&'static str),
    /// Texts, with an example of one.
    List(&'static str),
    /// The name of a theme.
    Theme,
    /// The name of a font of the computer.
    Font,
    /// The keys of an action, or the empty text for none.
    Keys,
}

/// A setting: where it is in the file, what it takes and what it is about.
#[derive(Debug, Clone, Copy)]
pub struct Setting {
    /// Its names from the outside in, `gutter.line_numbers`.
    pub key: &'static str,
    /// What it takes.
    pub kind: Kind,
    /// The part of the settings it is in.
    pub section: &'static str,
    /// The group of that part.
    pub group: &'static str,
    /// Its name for a person.
    pub title: &'static str,
    /// What it does, in a sentence, or the empty text when its title says it.
    pub says: &'static str,
}

impl Setting {
    fn path(&self) -> impl Iterator<Item = &'static str> {
        self.key.split('.')
    }

    fn of<'a>(&self, file: &'a Value) -> Option<&'a Value> {
        self.path().try_fold(file, |at, name| at.get(name))
    }

    /// Whether it is the person's alone. What a program runs is no project's to
    /// say, since a project comes from anybody, and neither is what a key does.
    fn is_yours(&self) -> bool {
        let runs = ["editor_command", "debugger.path"].contains(&self.key);
        runs || self.kind == Kind::Keys || self.key.starts_with("lsp.")
    }

    /// What is wrong with `value` for this setting, if anything is.
    fn refuses(&self, value: &Value) -> Option<String> {
        let wants = match self.kind {
            Kind::Switch if !value.is_boolean() => "`true` or `false`".to_string(),
            Kind::Choice(words) if !words.iter().any(|(word, _)| value == word) => {
                let words: Vec<_> = words
                    .iter()
                    .map(|(word, _)| format!("\"{word}\""))
                    .collect();
                format!("one of {}", words.join(", "))
            }
            Kind::Number(least, most, _)
                if !value.as_f64().is_some_and(|n| (least..=most).contains(&n)) =>
            {
                format!("a number from {least} to {most}")
            }
            Kind::Text(_) | Kind::Theme | Kind::Font if !value.is_string() => "a text".to_string(),
            Kind::Keys if !value.as_str().is_some_and(are_keys) => {
                "keys, as `mod+shift+f`, or the empty text".to_string()
            }
            Kind::List(_) if !value.as_array().is_some_and(|v| v.iter().all(is_word)) => {
                "a list of texts".to_string()
            }
            _ => return None,
        };
        Some(format!("`{}` is {wants}", self.key))
    }
}

/// Whether `text` is what a shortcut is written with, or nothing.
fn are_keys(text: &str) -> bool {
    text.trim().is_empty() || KeyChord::parse(text.trim()).is_ok()
}

/// Whether `value` is one of a list of texts: a number is one as it is written.
fn is_word(value: &Value) -> bool {
    value.is_string() || value.is_number()
}

/// A type a setting is read as.
trait Read: Sized {
    fn read(value: &Value) -> Option<Self>;

    /// It, when it is a text.
    fn text(&self) -> Option<&str> {
        None
    }
}

impl Read for bool {
    fn read(value: &Value) -> Option<Self> {
        value.as_bool()
    }
}

impl Read for i64 {
    #[allow(clippy::cast_possible_truncation)]
    fn read(value: &Value) -> Option<Self> {
        value.as_f64().map(|n| n.round() as Self)
    }
}

impl Read for f64 {
    fn read(value: &Value) -> Option<Self> {
        value.as_f64()
    }
}

impl Read for String {
    fn read(value: &Value) -> Option<Self> {
        value.as_str().map(ToString::to_string)
    }

    fn text(&self) -> Option<&str> {
        Some(self)
    }
}

impl Read for Vec<String> {
    fn read(value: &Value) -> Option<Self> {
        let words = value.as_array()?.iter();
        Some(
            words
                .map(|word| {
                    word.as_str()
                        .map_or_else(|| word.to_string(), ToString::to_string)
                })
                .collect(),
        )
    }
}

/// Declares the settings: the record of them all, by the name a view reads each
/// by, and the table of what they are.
macro_rules! settings {
    ($(
        $section:literal / $group:literal {
            $(
                $field:ident $view:literal $key:literal: $ty:ty = $default:tt, $kind:expr,
                $title:literal, $says:literal;
            )*
        }
    )*) => {
        /// Every setting as it is in effect.
        #[allow(clippy::struct_excessive_bools)]
        #[derive(Debug, Clone, PartialEq, byard::IntoHostValue)]
        pub struct Prefs {
            $($(
                #[doc = concat!("`", $key, "`: ", $title, ". ", $says)]
                #[host(rename = $view)]
                pub $field: $ty,
            )*)*
        }

        /// The settings, in the order they are shown.
        pub static TABLE: &[Setting] = &[$($(
            Setting {
                key: $key,
                kind: $kind,
                section: $section,
                group: $group,
                title: $title,
                says: $says,
            },
        )*)*];

        /// What each setting is when nobody says otherwise, by its key.
        fn defaults() -> Vec<(&'static str, Value)> {
            vec![$($(($key, json!($default)),)*)*]
        }

        impl Prefs {
            /// The settings `values` holds, each the default where it has none.
            fn of(values: &Values) -> Self {
                Self {
                    $($($field: values.get($key),)*)*
                }
            }

            /// The text the setting `key` is, empty for one that is no text.
            #[must_use]
            pub fn text(&self, key: &str) -> &str {
                match key {
                    $($($key => self.$field.text().unwrap_or_default(),)*)*
                    _ => "",
                }
            }
        }

        /// The name a view reads each setting by, with its type as byld writes it.
        #[cfg(test)]
        const FIELDS: &[(&str, &str, &str)] = &[$($(($key, $view, stringify!($ty)),)*)*];
    };
}

const SCHEMES: Kind = Kind::Choice(&[("system", "System"), ("light", "Light"), ("dark", "Dark")]);
const SHOWN: Kind = Kind::Choice(&[
    ("auto", "While scrolling"),
    ("always", "Always"),
    ("never", "Never"),
]);
const ON_OFF: Kind = Kind::Switch;

settings! {
    "Appearance" / "Language" {
        language "language" "language": String = "system",
            Kind::Choice(&[("system", "System"), ("en", "English"), ("es", "Español")]),
            "Language", "The language Iris speaks. System follows this computer.";
    }
    "Appearance" / "Theme" {
        theme_mode "themeMode" "theme.mode": String = "system", SCHEMES,
            "Scheme", "Which of your two themes is shown. The system's changes when the system does.";
        theme_light "themeLight" "theme.light": String = "Iris", Kind::Theme,
            "Light theme", "";
        theme_dark "themeDark" "theme.dark": String = "Iris", Kind::Theme,
            "Dark theme", "";
    }
    "Appearance" / "Window" {
        ui_density "density" "ui_density": String = "comfortable",
            Kind::Choice(&[("comfortable", "Comfortable"), ("compact", "Compact")]),
            "Density", "How much room the bar, the rows and the panels take.";
        hide_mouse "hideMouse" "hide_mouse": String = "on_typing",
            Kind::Choice(&[("on_typing", "While typing"), ("never", "Never")]),
            "Hide the pointer", "";
        window_title "windowTitle" "window_title_format": String
            = "${projectName}${separator}${appName}", Kind::Text("${projectName}"),
            "Title of the window",
            "With ${projectName}, ${fileName}, ${appName} and ${separator}, which goes between two that are there.";
        title_separator "titleSeparator" "window_title_separator": String = " - ", Kind::Text(" - "),
            "Separator in the title", "";
    }
    "Appearance" / "Font of the code" {
        font_family "codeFont" "buffer_font_family": String = "", Kind::Font,
            "Family", "A font of your system, by its name.";
        font_size "codeSize" "buffer_font_size": i64 = 14, Kind::Number(8.0, 32.0, 1.0),
            "Size", "";
        font_weight "codeWeight" "buffer_font_weight": i64 = 400, Kind::Number(100.0, 900.0, 100.0),
            "Weight", "";
        line_height "lineHeight" "buffer_line_height": f64 = 1.618, Kind::Number(1.0, 3.0, 0.1),
            "Height of a line", "In sizes of the letter.";
    }

    "Editor" / "Caret" {
        cursor_blink "cursorBlink" "cursor_blink": bool = true, ON_OFF, "Blinks", "";
        cursor_shape "cursorShape" "cursor_shape": String = "bar",
            Kind::Choice(&[("bar", "Bar"), ("block", "Block"), ("underline", "Underline"), ("hollow", "Hollow")]),
            "Shape", "";
        cursor_glides "cursorGlides" "cursor_animation.enabled": bool = false, ON_OFF,
            "Glides", "It goes from one place to the next, and does not jump.";
    }
    "Editor" / "Lines" {
        line_numbers "lineNumbers" "gutter.line_numbers": bool = true, ON_OFF, "Numbers", "";
        relative_numbers "relativeNumbers" "relative_line_numbers": String = "disabled",
            Kind::Choice(&[("disabled", "From the top"), ("enabled", "From the caret")]),
            "Count them", "";
        number_digits "numberDigits" "gutter.min_line_number_digits": i64 = 2, Kind::Number(1.0, 8.0, 1.0),
            "Room for the numbers", "In digits.";
        runnables "runnables" "gutter.runnables": bool = true, ON_OFF,
            "Previews in the margin", "A mark beside each preview, which opens it.";
        current_line "currentLine" "current_line_highlight": String = "line",
            Kind::Choice(&[("none", "No"), ("gutter", "Its number"), ("line", "The line"), ("all", "Both")]),
            "Mark the caret's line", "";
        sticky_scroll "stickyScroll" "sticky_scroll.enabled": bool = true, ON_OFF,
            "Keep the blocks in sight", "The lines that open what the first line is inside stay at the top.";
    }
    "Editor" / "Guides" {
        indent_guides "indentGuides" "indent_guides.enabled": bool = true, ON_OFF,
            "Lines of the indentation", "";
        guide_width "guideWidth" "indent_guides.line_width": i64 = 1, Kind::Number(1.0, 4.0, 1.0),
            "Their width", "";
        guide_active_width "guideActiveWidth" "indent_guides.active_line_width": i64 = 1, Kind::Number(1.0, 4.0, 1.0),
            "The width of the caret's", "";
        guide_coloring "guideColoring" "indent_guides.coloring": String = "fixed",
            Kind::Choice(&[("fixed", "One colour"), ("indent_aware", "By depth")]),
            "Their colour", "";
        show_whitespaces "whitespaces" "show_whitespaces": String = "selection",
            Kind::Choice(&[
                ("none", "Never"), ("selection", "In the selection"), ("trailing", "At the end of a line"),
                ("boundary", "But one between words"), ("all", "Always"),
            ]),
            "Show the spaces", "";
        space_mark "spaceMark" "whitespace_map.space": String = "•", Kind::Text("•"), "Mark of a space", "";
        tab_mark "tabMark" "whitespace_map.tab": String = "→", Kind::Text("→"), "Mark of a tab", "";
        show_wrap_guides "showRulers" "show_wrap_guides": bool = true, ON_OFF, "Lines at a column", "";
        wrap_guides "rulers" "wrap_guides": Vec<String> = [], Kind::List("100"), "The columns", "";
        colorize_brackets "colorizeBrackets" "colorize_brackets": bool = false, ON_OFF,
            "Colour the brackets by depth", "";
    }
    "Editor" / "Small picture of the code" {
        minimap "minimap" "minimap.show": String = "never",
            Kind::Choice(&[("never", "No"), ("always", "At the right")]), "Show it", "";
        minimap_columns "minimapColumns" "minimap.max_width_columns": i64 = 80,
            Kind::Number(20.0, 200.0, 10.0), "The columns it shows", "";
    }
    "Editor" / "Selection" {
        selection_highlight "selectionHighlight" "selection_highlight": bool = true, ON_OFF,
            "Mark what is the same", "The other places where the selected text is.";
        rounded_selection "roundedSelection" "rounded_selection": bool = true, ON_OFF, "Round corners", "";
        drag_selection "dragSelection" "drag_and_drop_selection.enabled": bool = true, ON_OFF,
            "Drag it to another place", "";
    }
    "Editor" / "Scrolling" {
        scroll_beyond "scrollBeyond" "scroll_beyond_last_line": String = "one_page",
            Kind::Choice(&[("off", "No"), ("vertical_scroll_margin", "By the margin"), ("one_page", "By a page")]),
            "Go past the last line", "";
        scroll_margin_y "scrollMarginY" "vertical_scroll_margin": i64 = 3, Kind::Number(0.0, 20.0, 1.0),
            "Lines round the caret", "How many are kept in sight over and under it.";
        scroll_margin_x "scrollMarginX" "horizontal_scroll_margin": i64 = 5, Kind::Number(0.0, 40.0, 1.0),
            "Columns round the caret", "";
        scroll_sensitivity "scrollSpeed" "scroll_sensitivity": f64 = 1.0, Kind::Number(0.1, 10.0, 0.1),
            "Speed", "";
        fast_scroll "fastScroll" "fast_scroll_sensitivity": f64 = 4.0, Kind::Number(1.0, 20.0, 0.5),
            "Speed with Alt", "";
        wheel_zoom "wheelZoom" "mouse_wheel_zoom": bool = false, ON_OFF,
            "Change the size with the wheel", "While Command or Ctrl is held.";
        scrollbar "scrollbar" "scrollbar.show": String = "auto", SHOWN, "Scroll bars", "";
        scrollbar_marks "scrollbarFound" "scrollbar.search_results": bool = true, ON_OFF,
            "What a search found, on the bar", "";
        scrollbar_problems "scrollbarProblems" "scrollbar.diagnostics": String = "all",
            Kind::Choice(&[("none", "No"), ("error", "Errors"), ("warning", "And warnings"), ("all", "All")]),
            "The problems, on the bar", "";
        scrollbar_caret "scrollbarCaret" "scrollbar.cursors": bool = true, ON_OFF, "The caret, on the bar", "";
    }
    "Editor" / "Long lines" {
        soft_wrap "softWrap" "soft_wrap": String = "none",
            Kind::Choice(&[
                ("none", "Go on"), ("editor_width", "Wrap at the edge"),
                ("preferred_line_length", "Wrap at a column"), ("bounded", "At the first of both"),
            ]),
            "A line that does not fit", "";
        soft_wrap_indent "softWrapIndent" "soft_wrap_indent": String = "same",
            Kind::Choice(&[("none", "None"), ("same", "The line's"), ("indent", "One more")]),
            "Indentation of what is wrapped", "";
        line_length "lineLength" "preferred_line_length": i64 = 100, Kind::Number(20.0, 400.0, 10.0),
            "The column", "";
    }

    "Typing" / "Indentation" {
        tab_size "tabSize" "tab_size": i64 = 4, Kind::Number(1.0, 16.0, 1.0),
            "Size", "In columns.";
        hard_tabs "hardTabs" "hard_tabs": bool = false, ON_OFF, "With tabs", "";
        detect_indentation "detectIndentation" "detect_indentation": bool = true, ON_OFF,
            "As the file has it", "A file that is written another way goes on that way.";
        auto_indent "autoIndent" "auto_indent": String = "syntax_aware",
            Kind::Choice(&[
                ("syntax_aware", "As the code asks"), ("preserve_indent", "As the line before"), ("none", "None"),
            ]),
            "Of a new line", "";
        indent_paste "indentPaste" "auto_indent_on_paste": bool = true, ON_OFF,
            "Fit what is pasted", "It goes as deep as where it is put.";
    }
    "Typing" / "Pairs" {
        autoclose "autoclose" "use_autoclose": bool = true, ON_OFF, "Close brackets and quotes", "";
        surround "surround" "use_auto_surround": bool = true, ON_OFF, "Put them round a selection", "";
        step_over "stepOver" "always_treat_brackets_as_autoclosed": bool = true, ON_OFF,
            "Step over the one that is there", "";
        extend_comment "extendComment" "extend_comment_on_newline": bool = true, ON_OFF,
            "Go on with a comment", "Enter in a comment begins the next line as one.";
    }

    "Code" / "Completion" {
        completions_on_input "completeTyping" "show_completions_on_input": bool = true, ON_OFF,
            "While you type", "";
        completion_words "completionWords" "completions.words": String = "fallback",
            Kind::Choice(&[("enabled", "Always"), ("fallback", "When there is nothing else"), ("disabled", "Never")]),
            "Words of the file", "";
        completion_words_min "completionWordsMin" "completions.words_min_length": i64 = 3, Kind::Number(0.0, 20.0, 1.0),
            "From how many letters", "";
        completion_docs "completionDocs" "show_completion_documentation": bool = true, ON_OFF,
            "What each one is", "";
    }
    "Code" / "What is said of it" {
        language_server "languageServer" "enable_language_server": bool = true, ON_OFF,
            "Use the language server", "";
        hover "hover" "hover_popover_enabled": bool = true, ON_OFF, "Under the pointer", "";
        hover_delay "hoverDelay" "hover_popover_delay": i64 = 300, Kind::Number(0.0, 3000.0, 50.0),
            "After how long", "In milliseconds.";
        signature_help "signatureHelp" "auto_signature_help": bool = true, ON_OFF,
            "The parameters of a call", "While you write them.";
        diagnostics_from "diagnosticsFrom" "diagnostics_max_severity": String = "all",
            Kind::Choice(&[("off", "None"), ("error", "Errors"), ("warning", "And warnings"), ("all", "All")]),
            "Problems underlined", "";
        diagnostics_inline "diagnosticsInline" "diagnostics.inline.enabled": bool = false, ON_OFF,
            "Problems at the end of their line", "";
        rust_check "rustCheck" "rust.check": String = "check",
            Kind::Choice(&[("off", "Nothing"), ("check", "cargo check"), ("clippy", "cargo clippy")]),
            "On saving a Rust file, run", "";
        debugger "debugger" "debugger.path": String = "", Kind::Text("lldb-dap"), "The debugger",
            "The path of `lldb-dap`, `codelldb` or `gdb`. With nothing here, the first there is.";
        debugger_panics "debuggerPanics" "debugger.stop_on_panic": bool = true, ON_OFF,
            "Stop where a program panics", "";
    }

    "Search" / "Find" {
        search_case "searchCase" "search.case_sensitive": bool = false, ON_OFF, "Match the case", "";
        search_words "searchWords" "search.whole_word": bool = false, ON_OFF, "Whole words", "";
        search_regex "searchRegex" "search.regex": bool = false, ON_OFF, "A regular expression", "";
        search_smartcase "searchSmartcase" "use_smartcase_search": bool = false, ON_OFF,
            "The case, if you write a capital", "";
        search_typing "searchTyping" "search.search_on_type": bool = true, ON_OFF, "While you type", "";
        search_wrap "searchWrap" "search_wrap": bool = true, ON_OFF, "Go round at the end", "";
        search_center "searchCenter" "search.center_on_match": bool = false, ON_OFF,
            "Put what is found in the middle", "";
        search_seed "searchSeed" "seed_search_query_from_cursor": String = "selection",
            Kind::Choice(&[("always", "The word at the caret"), ("selection", "The selection"), ("never", "Nothing")]),
            "Begin with", "";
    }

    "Files" / "Saving" {
        autosave "autosave" "autosave": String = "off",
            Kind::Choice(&[
                ("off", "When you say"), ("after_delay", "After a while"),
                ("on_focus_change", "On going to another file"), ("on_window_change", "On going to another window"),
            ]),
            "Save", "";
        autosave_delay "autosaveDelay" "autosave_delay": i64 = 1000, Kind::Number(100.0, 60_000.0, 100.0),
            "After how long", "In milliseconds.";
        format_on_save "formatOnSave" "format_on_save": String = "off",
            Kind::Choice(&[("on", "Yes"), ("off", "No")]), "Reformat on saving", "";
        trim_on_save "trimOnSave" "remove_trailing_whitespace_on_save": bool = true, ON_OFF,
            "Take the spaces off the end of a line", "";
        final_newline "finalNewline" "ensure_final_newline_on_save": bool = true, ON_OFF,
            "End with a new line", "";
        line_ending "lineEnding" "line_ending": String = "detect",
            Kind::Choice(&[
                ("detect", "As the file has it"), ("enforce_lf", "LF"), ("enforce_crlf", "CRLF"),
            ]),
            "Ends of the lines", "";
    }
    "Files" / "Opening and closing" {
        restore_on_startup "restoreOnStartup" "restore_on_startup": String = "launchpad",
            Kind::Choice(&[("launchpad", "The start window"), ("last_session", "The last project")]),
            "Iris opens with", "";
        restore_unsaved "restoreUnsaved" "session.restore_unsaved_buffers": bool = true, ON_OFF,
            "Bring back what was not saved", "The text of a file you had not saved is there the next time.";
        confirm_quit "confirmQuit" "confirm_quit": bool = false, ON_OFF, "Ask before quitting", "";
        close_deleted "closeDeleted" "close_on_file_delete": bool = false, ON_OFF,
            "Close a file that is deleted", "";
        editor_command "editorCommand" "editor_command": String = "",
            Kind::Text("code --goto {file}:{line}:{column}"),
            "Your other editor",
            "What Open in editor runs, with {file}, {line} and {column} filled in. With nothing here, the system opens the file.";
    }
    "Privacy" / "Numbers" {
        metrics "metrics" "telemetry.metrics": bool = false, ON_OFF, "Count how I use Iris",
            "How many times you run, save or search, kept on this computer and sent nowhere. Off takes away what was counted.";
    }
    "Files" / "What is listed" {
        scan_exclusions "scanExclusions" "file_scan_exclusions": Vec<String>
            = ["**/.git", "**/.svn", "**/.hg", "**/.jj", "**/.DS_Store", "**/Thumbs.db", "**/target", "**/node_modules", "**/.byard", "**/.idea"],
            Kind::List("**/dist"), "Leave out", "Files and folders that are nowhere in Iris.";
        read_only_files "readOnlyFiles" "read_only_files": Vec<String> = [], Kind::List("**/generated/**"),
            "Not to be written", "";
    }

    "Tabs" / "Tabs" {
        tab_bar "tabBar" "tab_bar.show": bool = true, ON_OFF, "Show them", "";
        tab_close_side "tabCloseSide" "tabs.close_position": String = "right",
            Kind::Choice(&[("left", "Left"), ("right", "Right")]), "Side of the close button", "";
        tab_close "tabClose" "tabs.show_close_button": String = "hover",
            Kind::Choice(&[("always", "Always"), ("hover", "Under the pointer"), ("hidden", "Never")]),
            "The close button", "";
        tab_icons "tabIcons" "tabs.file_icons": bool = false, ON_OFF, "Icons", "";
        tab_problems "tabProblems" "tabs.show_diagnostics": String = "off",
            Kind::Choice(&[("off", "No"), ("errors", "Errors"), ("all", "And warnings")]),
            "Mark a file with problems", "";
        tab_after_close "tabAfterClose" "tabs.activate_on_close": String = "history",
            Kind::Choice(&[("history", "The one before in time"), ("neighbour", "The next"), ("left_neighbour", "The one at its left")]),
            "After closing one, show", "";
        max_tabs "maxTabs" "max_tabs": i64 = 0, Kind::Number(0.0, 100.0, 1.0),
            "At most", "The one you have not seen for longest is closed. 0 is no limit.";
        preview_tabs "previewTabs" "preview_tabs.enabled": bool = false, ON_OFF,
            "One tab for what you only look at", "A file opened from the project gives its tab to the next, until you change it or press it twice.";
    }

    "Panels" / "Project" {
        project_side "projectSide" "project_panel.dock": String = "left",
            Kind::Choice(&[("left", "Left"), ("right", "Right")]), "Side", "";
        project_width "projectWidth" "project_panel.default_width": i64 = 248, Kind::Number(120.0, 900.0, 8.0),
            "Width", "The one a project has the first time.";
        project_open "projectOpen" "project_panel.starts_open": bool = true, ON_OFF, "Open the first time", "";
        project_icons "projectIcons" "project_panel.file_icons": bool = true, ON_OFF, "Icons of the files", "";
        project_indent "projectIndent" "project_panel.indent_size": i64 = 12, Kind::Number(4.0, 40.0, 1.0),
            "Indentation", "";
        project_reveal "projectReveal" "project_panel.auto_reveal_entries": bool = true, ON_OFF,
            "Follow the file you are in", "";
        project_fold "projectFold" "project_panel.auto_fold_dirs": bool = false, ON_OFF,
            "Folders with one folder in one row", "";
        project_bold "projectBold" "project_panel.bold_folder_labels": bool = false, ON_OFF,
            "Folders in bold", "";
        project_problems "projectProblems" "project_panel.show_diagnostics": String = "all",
            Kind::Choice(&[("off", "No"), ("errors", "Errors"), ("all", "And warnings")]),
            "Mark a file with problems", "";
        project_guides "projectGuides" "project_panel.indent_guides.show": String = "never",
            Kind::Choice(&[("always", "Yes"), ("never", "No")]), "Lines of the indentation", "";
        project_sort "projectSort" "project_panel.sort_mode": String = "directories_first",
            Kind::Choice(&[("directories_first", "Folders first"), ("files_first", "Files first"), ("mixed", "By name")]),
            "Order", "";
        project_hide_root "projectHideRoot" "project_panel.hide_root": bool = false, ON_OFF,
            "Hide the project's own row", "";
        project_hide_hidden "projectHideHidden" "project_panel.hide_hidden": bool = false, ON_OFF,
            "Hide the files that begin with a dot", "";
    }
    "Panels" / "Status bar" {
        status_bar "statusBar" "status_bar.show": bool = true, ON_OFF, "Show it", "";
        status_language "statusLanguage" "status_bar.active_language_button": bool = true, ON_OFF, "The language", "";
        status_position "statusPosition" "status_bar.cursor_position_button": bool = true, ON_OFF,
            "Where the caret is", "";
        status_endings "statusEndings" "status_bar.line_endings_button": bool = false, ON_OFF,
            "The ends of the lines", "";
        status_file "statusFile" "status_bar.show_active_file": bool = true, ON_OFF, "The file", "";
        line_indicator "lineIndicator" "line_indicator_format": String = "long",
            Kind::Choice(&[("long", "Line 4, column 7"), ("short", "4:7")]), "How it says where the caret is", "";
    }

    "Keys" / "Everywhere" {
        key_search "keySearch" "keymap.search": String = "mod+k", Kind::Keys, "Search everywhere", "";
        key_files "keyFiles" "keymap.files": String = "mod+shift+n", Kind::Keys, "Find a file", "";
        key_actions "keyActions" "keymap.actions": String = "mod+shift+p", Kind::Keys, "Find an action", "";
        key_recent "keyRecent" "keymap.recent": String = "mod+shift+e", Kind::Keys, "Recent locations", "";
        key_open "keyOpen" "keymap.open": String = "mod+o", Kind::Keys, "Open a project", "";
        key_settings "keySettings" "keymap.settings": String = "mod+,", Kind::Keys, "Settings", "";
        key_themes "keyThemes" "keymap.themes": String = "mod+shift+t", Kind::Keys, "Themes", "";
        key_run "keyRun" "keymap.run": String = "f5", Kind::Keys, "Run", "";
        key_stop "keyStop" "keymap.stop": String = "shift+f5", Kind::Keys, "Stop", "";
        key_check "keyCheck" "keymap.check": String = "f7", Kind::Keys, "Check the project", "";
        key_test "keyTest" "keymap.test": String = "mod+f5", Kind::Keys, "Run the tests of a Rust project", "";
        key_again "keyAgain" "keymap.again": String = "mod+shift+f5", Kind::Keys, "Run the last one again", "";
        key_debug "keyDebug" "keymap.debug": String = "alt+f5", Kind::Keys, "Debug a Rust project", "";
        key_pause "keyPause" "keymap.pause": String = "f6", Kind::Keys, "Pause what is debugged", "";
        key_over "keyOver" "keymap.step_over": String = "f10", Kind::Keys, "Step over a call", "";
        key_into "keyInto" "keymap.step_into": String = "f11", Kind::Keys, "Step into it", "";
        key_out "keyOut" "keymap.step_out": String = "shift+f11", Kind::Keys, "Step out of the one it is in", "";
        key_output "keyOutput" "keymap.output": String = "mod+5", Kind::Keys, "What was run says", "";
        key_project "keyProject" "keymap.project": String = "mod+1", Kind::Keys, "The project's side", "";
        key_problems "keyProblems" "keymap.problems": String = "mod+6", Kind::Keys, "The problems", "";
        key_reveal "keyReveal" "keymap.structure": String = "mod+7", Kind::Keys, "Show where the caret is", "";
        key_live "keyLive" "keymap.live": String = "mod+8", Kind::Keys, "The app that runs", "";
        key_attributes "keyAttributes" "keymap.attributes": String = "mod+9", Kind::Keys, "The attributes", "";
        key_design "keyDesign" "keymap.design": String = "alt+1", Kind::Keys, "The previews alone", "";
        key_split "keySplit" "keymap.split": String = "alt+2", Kind::Keys, "The previews and the code", "";
        key_code "keyCode" "keymap.code": String = "alt+3", Kind::Keys, "The code alone", "";
    }
    "Keys" / "Files" {
        key_save "keySave" "keymap.save": String = "mod+s", Kind::Keys, "Save", "";
        key_save_all "keySaveAll" "keymap.save_all": String = "mod+shift+s", Kind::Keys, "Save all", "";
        key_close "keyClose" "keymap.close_tab": String = "mod+w", Kind::Keys, "Close the file", "";
        key_reopen "keyReopen" "keymap.reopen_tab": String = "mod+alt+t", Kind::Keys, "Open the one closed last", "";
        key_next_tab "keyNextTab" "keymap.next_tab": String = "mod+shift+]", Kind::Keys, "The next file", "";
        key_previous_tab "keyPreviousTab" "keymap.previous_tab": String = "mod+shift+[", Kind::Keys,
            "The file before", "";
        key_back "keyBack" "keymap.back": String = "mod+alt+Left", Kind::Keys, "Back", "";
        key_forward "keyForward" "keymap.forward": String = "mod+alt+Right", Kind::Keys, "Forward", "";
        key_editor "keyEditor" "keymap.editor": String = "f4", Kind::Keys, "Open in your other editor", "";
    }
    "Keys" / "The code" {
        key_find "keyFind" "keymap.find": String = "mod+f", Kind::Keys, "Find", "";
        key_replace "keyReplace" "keymap.replace": String = "mod+r", Kind::Keys, "Replace", "";
        key_next "keyNext" "keymap.next_match": String = "f3", Kind::Keys, "The next match", "";
        key_previous "keyPrevious" "keymap.previous_match": String = "shift+f3", Kind::Keys, "The match before", "";
        key_line "keyLine" "keymap.go_to_line": String = "ctrl+g", Kind::Keys, "Go to a line", "";
        key_complete "keyComplete" "keymap.complete": String = "ctrl+space", Kind::Keys, "Complete", "";
        key_definition "keyDefinition" "keymap.definition": String = "mod+b", Kind::Keys, "Go to where it is declared", "";
        key_type "keyType" "keymap.type_definition": String = "mod+shift+b", Kind::Keys, "Go to its type", "";
        key_made "keyMade" "keymap.implementation": String = "mod+alt+b", Kind::Keys,
            "Go to where a trait is implemented", "";
        key_uses "keyUses" "keymap.uses": String = "alt+f7", Kind::Keys, "Where a name is used", "";
        key_rename "keyRename" "keymap.rename": String = "f2", Kind::Keys, "Change a name everywhere", "";
        key_stop_here "keyStopHere" "keymap.toggle_breakpoint": String = "f9", Kind::Keys,
            "Stop the program at this line", "";
        key_fixes "keyFixes" "keymap.fixes": String = "mod+.", Kind::Keys, "What can be changed here", "";
        key_parameters "keyParameters" "keymap.parameters": String = "mod+p", Kind::Keys, "The parameters of the call", "";
        key_next_problem "keyNextProblem" "keymap.next_problem": String = "f8", Kind::Keys, "The next problem", "";
        key_previous_problem "keyPreviousProblem" "keymap.previous_problem": String = "shift+f8", Kind::Keys,
            "The problem before", "";
        key_reformat "keyReformat" "keymap.reformat": String = "mod+shift+i", Kind::Keys, "Reformat", "";
        key_larger "keyLarger" "keymap.larger": String = "mod+=", Kind::Keys, "Larger letters", "";
        key_smaller "keySmaller" "keymap.smaller": String = "mod+-", Kind::Keys, "Smaller letters", "";
    }
    "Keys" / "The previews" {
        key_duplicate "keyDuplicate" "keymap.duplicate": String = "mod+d", Kind::Keys, "Duplicate what is chosen", "";
    }
}

// ── the files ────────────────────────────────────────────────────────────

/// Where a setting's value is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum From {
    Default,
    User,
    Project,
}

/// What every setting is, and which file says so.
struct Values(BTreeMap<&'static str, (Value, From)>);

impl Values {
    /// The defaults with what each of `files` says over them, in order. What
    /// does not fit is left as it was, and told in `problems`.
    fn new(files: &[(&Value, From)], problems: &mut Vec<String>) -> Self {
        let mut all: BTreeMap<_, _> = defaults()
            .into_iter()
            .map(|(key, value)| (key, (value, From::Default)))
            .collect();
        for (file, from) in files {
            for setting in TABLE {
                let Some(value) = setting.of(file).filter(|v| !v.is_null()) else {
                    continue;
                };
                let why = if *from == From::Project && setting.is_yours() {
                    Some(format!(
                        "`{}` is read from your own file alone",
                        setting.key
                    ))
                } else {
                    setting.refuses(value)
                };
                if let Some(why) = why {
                    // Said once, though a file is read again for each language.
                    if !problems.contains(&why) {
                        problems.push(why);
                    }
                } else if let Some(slot) = all.get_mut(setting.key) {
                    *slot = (value.to_owned(), *from);
                }
            }
        }
        Self(all)
    }

    /// Those of each language that `user` or `project` says something of, in
    /// `"languages": { "Rust": { "tab_size": 2 } }`: what the project says goes
    /// over what the user says, of the language or not.
    fn of_languages(
        user: &Value,
        project: &Value,
        problems: &mut Vec<String>,
    ) -> BTreeMap<String, Self> {
        let said = |file: &Value| -> BTreeMap<String, Value> {
            let languages = file.get("languages").and_then(Value::as_object);
            let languages = languages.into_iter().flatten();
            languages
                .map(|(name, of)| (name.to_lowercase(), of.to_owned()))
                .collect()
        };
        let (users, projects) = (said(user), said(project));
        let names: BTreeSet<&String> = users.keys().chain(projects.keys()).collect();
        let mut of = |name: &String| {
            let files = [
                (user, From::User),
                (users.get(name).unwrap_or(&Value::Null), From::User),
                (project, From::Project),
                (projects.get(name).unwrap_or(&Value::Null), From::Project),
            ];
            (name.as_str().to_string(), Self::new(&files, problems))
        };
        names.into_iter().map(&mut of).collect()
    }

    /// The chord the keys `setting` are, if they are some.
    fn chord(&self, setting: &Setting) -> Option<KeyChord> {
        let (value, _) = self.0.get(setting.key)?;
        KeyChord::parse(value.as_str()?.trim()).ok()
    }

    fn get<T: Read + Default>(&self, key: &str) -> T {
        let value = self.0.get(key).and_then(|(value, _)| T::read(value));
        value.unwrap_or_default()
    }
}

/// What Zed writes another way, and what Iris wrote before it had a table, as
/// the table has it.
fn eased(mut file: Value) -> Value {
    let Some(all) = file.as_object_mut() else {
        return json!({});
    };
    // `"theme": "Nord"` is both themes.
    if let Some(name) = all.get("theme").and_then(Value::as_str) {
        let theme = json!({ "light": name, "dark": name });
        all.insert("theme".to_string(), theme);
    }
    if let Some(delay) = all
        .get("autosave")
        .and_then(|v| v.pointer("/after_delay/milliseconds"))
    {
        let delay = delay.to_owned();
        all.insert("autosave".to_string(), json!("after_delay"));
        all.insert("autosave_delay".to_string(), delay);
    }
    let height = all
        .get("buffer_line_height")
        .and_then(|height| match height.as_str() {
            Some("comfortable") => Some(json!(1.618)),
            Some("standard") => Some(json!(1.3)),
            Some(_) => None,
            None => height.get("custom").map(ToOwned::to_owned),
        });
    if let Some(height) = height {
        all.insert("buffer_line_height".to_string(), height);
    }
    if let Some(relative) = all.get("relative_line_numbers").and_then(Value::as_bool) {
        let word = if relative { "enabled" } else { "disabled" };
        all.insert("relative_line_numbers".to_string(), json!(word));
    }
    if let Some(languages) = all.get_mut("languages").and_then(Value::as_object_mut) {
        for of in languages.values_mut() {
            *of = eased(of.take());
        }
    }
    file
}

/// The names Iris had for what it kept before the table, and the ones it has.
const BEFORE: [(&str, &str); 6] = [
    ("scheme", "theme.mode"),
    ("theme_light", "theme.light"),
    ("theme_dark", "theme.dark"),
    ("density", "ui_density"),
    ("code_size", "buffer_font_size"),
    ("editor_command", "editor_command"),
];

/// A setting as the panel shows it.
#[derive(Debug, Clone, PartialEq, byard::IntoHostValue)]
pub struct SettingRow {
    /// Its key.
    pub key: String,
    /// `switch`, `choice`, `number`, `text`, `list`, `theme`, `font` or `keys`.
    pub kind: String,
    /// The canonical English id of the section, never translated.
    #[host(rename = "sectionId")]
    pub section_id: &'static str,
    /// The part of the settings it is in.
    pub section: String,
    /// The group of that part.
    pub group: String,
    /// Its name.
    pub title: String,
    /// What it does, or the empty text.
    pub says: String,
    /// What it is now, as text: a list has a comma between two.
    pub value: String,
    /// What it is when nobody says otherwise, as text.
    pub usual: String,
    /// The words it may be, and what is read for each.
    pub words: Vec<String>,
    /// What a person reads for each word.
    pub names: Vec<String>,
    /// For a number, the least, the most and the step.
    pub least: f64,
    /// The most a number may be.
    pub most: f64,
    /// By how much a number goes up and down.
    pub step: f64,
    /// What a field shows while it is empty.
    pub example: String,
    /// `default`, `user` or `project`: which file says so.
    pub from: String,
    /// For keys, the other action that has them, or the empty text.
    pub clash: String,
    /// Accent-folded searchable text in the active language, English, and the key.
    #[host(rename = "search")]
    pub search: String,
}

/// The settings kept in a file of the user's, with those of the open project
/// over them.
#[derive(Debug)]
pub struct Settings {
    file: PathBuf,
    state: Mutex<State>,
    /// Told each time they are another.
    changed: watch::Sender<()>,
}

#[derive(Debug, Default)]
struct State {
    /// The settings of the open project, where they are.
    project: Option<PathBuf>,
    prefs: Arc<Prefs>,
    /// Those of each language that has some of its own, by its name in small
    /// letters.
    languages: BTreeMap<String, Arc<Prefs>>,
    problems: Vec<String>,
    /// What the user's file says of each language server. A project's is not
    /// read: it would say what runs.
    servers: Value,
}

impl Default for Prefs {
    fn default() -> Self {
        Self::of(&Values::new(&[], &mut Vec::new()))
    }
}

impl Prefs {
    /// Each of the keys as this computer writes it: `⌘K` for `mod+k`.
    fn key_labels(&self) -> BTreeMap<String, String> {
        let keys = TABLE.iter().filter(|s| s.kind == Kind::Keys);
        keys.filter_map(|setting| {
            let chosen = self.text(setting.key);
            Some((chosen.to_string(), shown(&KeyChord::parse(chosen).ok()?)))
        })
        .collect()
    }
}

/// `chord` as this computer writes it, with a Mac's signs on a Mac: `⇧⌘K`.
#[must_use]
pub fn shown(chord: &KeyChord) -> String {
    let mut label = chord.label();
    if cfg!(target_os = "macos") {
        for (name, sign) in [
            ("Ctrl+", "⌃"),
            ("Option+", "⌥"),
            ("Shift+", "⇧"),
            ("Cmd+", "⌘"),
        ] {
            label = label.replacen(name, sign, 1);
        }
    }
    for (name, sign) in [
        ("ArrowLeft", "←"),
        ("ArrowRight", "→"),
        ("ArrowUp", "↑"),
        ("ArrowDown", "↓"),
    ] {
        label = label.replace(name, sign);
    }
    label
}

/// What a person chose a setting to be.
#[derive(Debug, Clone, PartialEq, Eq, byard::FromHostValue)]
pub struct Choice {
    /// The setting's key.
    pub key: String,
    /// What it is to be, as the panel writes it.
    pub value: String,
}

/// The settings in effect and what comes of them, for the views.
#[derive(Debug, Clone, PartialEq, byard::IntoHostValue)]
pub struct SettingsNow {
    /// The settings.
    pub prefs: Prefs,
    /// Those of the files of each language that has some of its own, by its
    /// name in small letters.
    pub languages: BTreeMap<String, Prefs>,
    /// The colours of the themes they name.
    pub worn: Worn,
    /// Each of the keys chosen as this computer writes it.
    pub keys: BTreeMap<String, String>,
    /// What is wrong in their files, a line for each.
    pub problems: Vec<String>,
}

impl SettingsNow {
    /// What `settings` are now, with the themes of `wardrobe`.
    #[must_use]
    pub fn of(settings: &Settings, wardrobe: &Wardrobe) -> Self {
        let prefs = Prefs::clone(&settings.prefs());
        Self {
            languages: settings.languages(),
            worn: wardrobe.worn(&prefs.theme_light, &prefs.theme_dark),
            keys: prefs.key_labels(),
            problems: settings.problems(),
            prefs,
        }
    }
}

/// Writes `file` with nothing in it but where to look, when it is not there.
///
/// # Errors
///
/// What the system says of a file that cannot be written.
pub fn write_first(file: &Path) -> io::Result<()> {
    if file.exists() {
        return Ok(());
    }
    keep(
        file,
        "// Settings lists every name there is, and what it takes.\n{\n}\n",
    )
}

/// Where a project keeps its own settings.
#[must_use]
pub fn of_project(root: &Path) -> PathBuf {
    root.join(".iris").join("settings.json")
}

impl Settings {
    /// Those in the data directory `dir`.
    #[must_use]
    pub fn at(dir: &Path) -> Self {
        let settings = Self {
            file: dir.join(FILE),
            state: Mutex::new(State::default()),
            changed: watch::Sender::new(()),
        };
        settings.bring_over();
        settings.read();
        settings
    }

    /// What they are when nobody says otherwise, kept nowhere.
    #[must_use]
    pub fn usual() -> Self {
        Self {
            file: PathBuf::new(),
            state: Mutex::new(State::default()),
            changed: watch::Sender::new(()),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The user's file.
    #[must_use]
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// The settings in effect.
    #[must_use]
    pub fn prefs(&self) -> Arc<Prefs> {
        Arc::clone(&self.state().prefs)
    }

    /// The settings in effect for a file of `language`.
    #[must_use]
    pub fn prefs_of(&self, language: &str) -> Arc<Prefs> {
        let state = self.state();
        let own = state.languages.get(&language.to_lowercase());
        Arc::clone(own.unwrap_or(&state.prefs))
    }

    /// What the user's file says of the language server `name`, under `lsp`:
    /// its `binary` and its `initialization_options`, as in Zed's.
    #[must_use]
    pub fn of_server(&self, name: &str) -> Value {
        let state = self.state();
        let own = state.servers.get(name);
        own.map(ToOwned::to_owned).unwrap_or_default()
    }

    /// Those of each language that has some of its own.
    fn languages(&self) -> BTreeMap<String, Prefs> {
        let state = self.state();
        let each = state.languages.iter();
        each.map(|(name, prefs)| (name.as_str().to_string(), Prefs::clone(prefs)))
            .collect()
    }

    /// Each time the settings are another, or the files they are in.
    #[must_use]
    pub fn changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    /// The folder of the open project's settings, which may not be there.
    #[must_use]
    pub fn project_folder(&self) -> Option<PathBuf> {
        let state = self.state();
        Some(state.project.as_ref()?.parent()?.to_path_buf())
    }

    /// What is wrong in the files, a line for each.
    #[must_use]
    pub fn problems(&self) -> Vec<String> {
        Vec::clone(&self.state().problems)
    }

    /// Reads the settings of the project at `root` over the user's, or only the
    /// user's when there is none open.
    pub fn open_project(&self, root: Option<&Path>) {
        self.state().project = root.map(of_project);
        self.look_again();
    }

    /// Reads the files again when they may be others, and says so whatever is
    /// in them.
    pub(crate) fn look_again(&self) {
        if !self.read() {
            self.changed.send_replace(());
        }
    }

    /// Reads the files again. Says whether anything is another.
    pub fn read(&self) -> bool {
        let project = self.state().project.as_ref().map(PathBuf::from);
        let mut problems = Vec::new();
        let user = read(&self.file, &mut problems);
        let over = project.map(|file| read(&file, &mut problems));
        let over = over.unwrap_or(Value::Null);
        let files = [(&user, From::User), (&over, From::Project)];
        let prefs = Prefs::of(&Values::new(&files, &mut problems));
        let languages: BTreeMap<_, _> = Values::of_languages(&user, &over, &mut problems)
            .into_iter()
            .map(|(name, values)| (name, Arc::new(Prefs::of(&values))))
            .collect();
        let servers = user.get("lsp").map(ToOwned::to_owned).unwrap_or_default();
        let mut state = self.state();
        let same = *state.prefs == prefs
            && state.languages == languages
            && state.problems == problems
            && state.servers == servers;
        if !same {
            state.servers = servers;
            state.prefs = Arc::new(prefs);
            (state.languages, state.problems) = (languages, problems);
        }
        drop(state);
        if !same {
            self.changed.send_replace(());
        }
        !same
    }

    /// Writes each text of `chosen` as what its key is, or takes the key out of
    /// the user's file when there is none, so it is what it is when nobody says
    /// otherwise.
    ///
    /// # Errors
    ///
    /// A line to read, when there is no such setting, it does not take that, or
    /// the file cannot be written.
    pub fn set<'a>(
        &self,
        chosen: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Result<(), String> {
        let mut file = std::fs::read_to_string(&self.file).unwrap_or_default();
        // One that is not JSON is the user's to mend, and nothing is written
        // over it.
        jsonc::read(&file).map_err(|why| format!("settings.json, {why}"))?;
        for (key, text) in chosen {
            let setting = TABLE.iter().find(|s| s.key == key);
            let setting = setting.ok_or_else(|| format!("there is no setting `{key}`"))?;
            let value = text.map(|text| meant(setting.kind, text));
            if let Some(why) = value.as_ref().and_then(|value| setting.refuses(value)) {
                return Err(why);
            }
            let path: Vec<&str> = setting.path().collect();
            file = jsonc::with(&file, &path, value.as_ref())
                .ok_or("settings.json does not hold an object")?;
        }
        keep(&self.file, &file).map_err(|e| format!("cannot keep the settings: {e}"))?;
        self.read();
        Ok(())
    }

    /// Every setting as the panel shows it in English.
    #[must_use]
    pub fn rows(&self) -> Vec<SettingRow> {
        self.rows_in(Language::En)
    }

    /// Every setting as the panel shows it in `lang`.
    #[must_use]
    pub fn rows_in(&self, lang: Language) -> Vec<SettingRow> {
        let project = self.state().project.as_ref().map(PathBuf::from);
        let nothing = &mut Vec::new();
        let user = read(&self.file, nothing);
        let over = project.map_or(Value::Null, |file| read(&file, nothing));
        let values = Values::new(&[(&user, From::User), (&over, From::Project)], nothing);
        let usual: BTreeMap<_, _> = defaults().into_iter().collect();
        // What each chord does, for the ones that are to do two things.
        let mut taken: HashMap<KeyChord, Vec<&Setting>> = HashMap::new();
        for setting in TABLE.iter().filter(|s| s.kind == Kind::Keys) {
            if let Some(chord) = values.chord(setting) {
                taken.entry(chord).or_default().push(setting);
            }
        }
        let row = |setting: &Setting| {
            let (value, from) = values.0.get(setting.key)?;
            let mut row = row(setting, value, usual.get(setting.key)?, *from, lang);
            if setting.kind == Kind::Keys {
                let others = values.chord(setting).and_then(|chord| taken.get(&chord));
                let mut others = others.into_iter().flatten();
                let other = others.find(|other| other.key != setting.key);
                row.clash = other.map_or(String::new(), |other| {
                    String::from(words::tr(lang, other.title))
                });
            }
            Some(row)
        };
        TABLE.iter().filter_map(row).collect()
    }

    /// Takes over what Iris kept before it had a table.
    fn bring_over(&self) {
        let Ok(text) = std::fs::read_to_string(&self.file) else {
            return;
        };
        let Ok(old) = jsonc::read(&text) else {
            return;
        };
        if old.get("recent").is_none()
            && BEFORE
                .iter()
                .all(|(was, now)| was == now || old.get(was).is_none())
        {
            return;
        }
        let mut new = String::new();
        for (was, now) in BEFORE {
            let value = match (was, old.get(was)) {
                (_, None) => continue,
                ("density", Some(density)) if density == "default" => json!("comfortable"),
                ("editor_command", Some(command)) if command == "" => continue,
                (_, Some(value)) => value.to_owned(),
            };
            let path: Vec<&str> = now.split('.').collect();
            new = jsonc::with(&new, &path, Some(&value)).unwrap_or(new);
        }
        // The projects opened are no setting, and have a file of their own.
        if let Some(recent) = old.get("recent") {
            let file = self.file.with_file_name("recent.json");
            if keep(&file, &format!("{recent:#}\n")).is_err() {
                return;
            }
        }
        let _ = keep(&self.file, &new);
    }
}

/// `text`, as a person wrote it in the panel, as a value of `kind`.
fn meant(kind: Kind, text: &str) -> Value {
    match kind {
        Kind::Switch => json!(text == "true"),
        Kind::Number(..) => match text.trim().parse::<f64>() {
            #[allow(clippy::cast_possible_truncation)]
            Ok(n) if n.fract() == 0.0 => json!(n as i64),
            Ok(n) => json!((n * 1000.0).round() / 1000.0),
            Err(_) => json!(text),
        },
        Kind::List(_) => {
            let words = text.split(',').map(str::trim).filter(|w| !w.is_empty());
            words.collect()
        }
        Kind::Choice(_) | Kind::Text(_) | Kind::Theme | Kind::Font => json!(text),
        Kind::Keys => json!(text.trim()),
    }
}

/// `value` as text, as [`meant`] reads it.
fn told(value: &Value) -> String {
    match value {
        Value::String(text) => text.to_owned(),
        Value::Array(words) => words.iter().map(told).collect::<Vec<_>>().join(", "),
        value => value.to_string(),
    }
}

fn choice_name(lang: Language, name: &'static str) -> &'static str {
    // Keep endonyms untranslated so users can always find their language.
    match name {
        "English" | "Español" => name,
        _ => words::tr(lang, name),
    }
}

fn search_text(
    setting: &Setting,
    lang: Language,
    section: &str,
    group: &str,
    title: &str,
    says: &str,
    names: &[String],
) -> String {
    let mut raw = String::new();
    let mut push = |part: &str| {
        if !part.is_empty() {
            if !raw.is_empty() {
                raw.push(' ');
            }
            raw.push_str(part);
        }
    };
    push(section);
    push(group);
    push(title);
    push(says);
    for name in names {
        push(name);
    }
    if lang.is_spanish() {
        push(setting.section);
        push(setting.group);
        push(setting.title);
        push(setting.says);
        if let Kind::Choice(words) = setting.kind {
            for (_, name) in words {
                push(name);
            }
        }
    }
    push(setting.key);
    raw.push(' ');
    for ch in setting.key.chars() {
        raw.push(if ch == '_' || ch == '.' { ' ' } else { ch });
    }
    words::fold_str(&raw)
}

/// Stable identifier for a settings section, kept out of translation catalogs.
#[must_use]
pub fn section_id(section: &str) -> &'static str {
    match section {
        "Appearance" => "sec:appearance",
        "Editor" => "sec:editor",
        "Typing" => "sec:typing",
        "Code" => "sec:code",
        "Search" => "sec:search",
        "Files" => "sec:files",
        "Privacy" => "sec:privacy",
        "Tabs" => "sec:tabs",
        "Panels" => "sec:panels",
        "Keys" => "sec:keys",
        _ => "sec:other",
    }
}

fn row(setting: &Setting, value: &Value, usual: &Value, from: From, lang: Language) -> SettingRow {
    let (kind, example) = match setting.kind {
        Kind::Switch => ("switch", ""),
        Kind::Choice(_) => ("choice", ""),
        Kind::Number(..) => ("number", ""),
        Kind::Text(example) => ("text", example),
        Kind::List(example) => ("list", example),
        Kind::Theme => ("theme", ""),
        Kind::Font => ("font", words::tr(lang, "Iris's own")),
        Kind::Keys => ("keys", words::tr(lang, "None")),
    };
    let (words, names) = match setting.kind {
        Kind::Choice(words) => words
            .iter()
            .map(|(w, n)| (String::from(*w), String::from(choice_name(lang, n))))
            .unzip(),
        Kind::Font => (byard_core::text::installed_families(true), Vec::new()),
        _ => (Vec::new(), Vec::new()),
    };
    let (least, most, step) = match setting.kind {
        Kind::Number(least, most, step) => (least, most, step),
        _ => (0.0, 0.0, 0.0),
    };
    let section = words::tr(lang, setting.section);
    let group = words::tr(lang, setting.group);
    let title = words::tr(lang, setting.title);
    let says = words::tr(lang, setting.says);
    let search = search_text(setting, lang, section, group, title, says, &names);
    SettingRow {
        key: String::from(setting.key),
        kind: String::from(kind),
        section_id: section_id(setting.section),
        section: String::from(section),
        group: String::from(group),
        title: String::from(title),
        says: String::from(says),
        value: told(value),
        usual: told(usual),
        words,
        names,
        least,
        most,
        step,
        example: String::from(example),
        from: String::from(match from {
            From::Default => "default",
            From::User => "user",
            From::Project => "project",
        }),
        clash: String::new(),
        search,
    }
}

/// The settings `file` holds, none when it is not there.
fn read(file: &Path, problems: &mut Vec<String>) -> Value {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    match std::fs::read_to_string(file) {
        Ok(text) => jsonc::read(&text).map_or_else(
            |why| {
                problems.push(format!("{name}, {why}"));
                Value::Null
            },
            eased,
        ),
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                problems.push(format!("{name} cannot be read: {e}"));
            }
            Value::Null
        }
    }
}

/// Writes `text` over `file` whole, through a name of its own.
fn keep(file: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = file.with_extension(format!("{}.part", std::process::id()));
    std::fs::write(&part, text)?;
    std::fs::rename(&part, file).inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })
}

#[cfg(test)]
mod tests;

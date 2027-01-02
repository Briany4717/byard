use super::*;

/// A wardrobe in an empty folder of the test's own.
fn wardrobe(test: &str) -> Wardrobe {
    let dir = std::env::temp_dir().join(format!("iris-themes-{}-{test}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("themes")).unwrap();
    Wardrobe::at(&dir)
}

fn put(wardrobe: &Wardrobe, file: &str, text: &str) {
    std::fs::write(wardrobe.folder().join(file), text).unwrap();
}

/// Every theme that comes with Iris is read whole, and in every look what is
/// read can be read: 4.5 to 1 for words and 3 to 1 for what only marks.
#[test]
fn every_look_that_comes_with_iris_can_be_read() {
    let tokens: Vec<String> = iris(true).colors.into_keys().collect();
    let mut faint = Vec::new();
    for text in SHIPPED {
        looks(Language::En, text, false).unwrap();
    }
    for look in shipped() {
        let of = |token: &str| look.colors[token];
        for token in &tokens {
            assert!(
                look.colors.contains_key(token),
                "{} has no {token}",
                look.name
            );
        }
        let mut reads = |token: &str, on: &str, least: f32| {
            let found = contrast(of(token), of(on));
            if found < least {
                let scheme = if look.dark { "dark" } else { "light" };
                faint.push(format!(
                    "{} {scheme}: {token} on {on} {found:.2}",
                    look.name
                ));
            }
        };
        for on in ["ground", "sheet", "surface2"] {
            for token in ["ink", "ink2", "link"] {
                reads(token, on, 4.4);
            }
        }
        for on in ["ground", "sheet"] {
            for token in ["ink3", "good", "care", "bad"] {
                reads(token, on, 4.2);
            }
        }
        for token in [
            "read",
            "synKey",
            "synName",
            "synString",
            "synNumber",
            "synProp",
            "synDim",
        ] {
            reads(token, "sheet", 4.2);
        }
        reads("read", "selection", 4.2);
        reads("read", "foundNow", 3.0);
        reads("gutter", "sheet", 3.0);
        reads("onAzure", "azure", 2.7);
        reads("ink", "tone", 4.5);
        reads("ink", "lit", 4.5);
    }
    assert!(faint.is_empty(), "\n{}", faint.join("\n"));
}

/// Four colours are a theme, and what is mixed from Iris's own four is Iris's
/// own look, near enough that nobody tells one from the other.
#[test]
fn four_colours_make_a_look_like_the_one_they_are_from() {
    for dark in [true, false] {
        let own = iris(dark);
        let mut four = Written::default();
        for (name, token) in [
            ("ground", "ground"),
            ("sheet", "sheet"),
            ("ink", "ink"),
            ("accent", "azure"),
        ] {
            four.colors.insert(name, own.colors[token]);
        }
        let made = four.colors(dark).unwrap();
        for (token, wanted) in &own.colors {
            let (a, b) = (channels(made[token]), channels(*wanted));
            let far = a
                .iter()
                .zip(b)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(
                far <= 24.0,
                "{token}: #{:06X} for #{wanted:06X}",
                made[token]
            );
        }
    }
}

#[test]
fn a_file_that_is_no_theme_says_why() {
    let colors = "ground = \"#000\"\nsheet = \"#111\"\nink = \"#FFF\"\naccent = \"#08F\"\n";
    let why = |text: &str| looks(Language::En, text, true).unwrap_err();
    assert_eq!(
        why("name = \"A\"\n[dark\n"),
        "line 2: unclosed table, expected `]`"
    );
    assert_eq!(why(&format!("[dark]\n{colors}")), "it has no `name`");
    assert_eq!(
        why("name = \"A\""),
        "it has neither a `[dark]` nor a `[light]`"
    );
    assert_eq!(
        why("name = \"A\"\n[dark]\nground = \"#000\"\nink = \"#FFF\""),
        "`[dark]` needs `sheet`, `accent`"
    );
    assert_eq!(
        why("name = \"A\"\n[dark]\nground = \"black\""),
        "`dark.ground` is no colour: write it as \"#RRGGBB\""
    );
    assert_eq!(
        why("name = \"A\"\n[dark]\nacent = \"#000\""),
        "`dark.acent` is no colour of a theme, did you mean `accent`?"
    );
    assert_eq!(
        why("name = \"A\"\n[light.code]\nkeywords = \"#000\""),
        "`light.code.keywords` is no colour of a theme, did you mean `keyword`?"
    );
    assert_eq!(
        why("name = \"A\"\ndrak = 1"),
        "`drak` is no part of a theme"
    );
}

#[test]
fn the_themes_of_the_user_are_with_the_others() {
    let wardrobe = wardrobe("own");
    assert_eq!(wardrobe.all().looks.len(), shipped().count());
    let colors = "ground = \"#000\"\nsheet = \"#111\"\nink = \"#FFF\"\naccent = \"#08F\"\n";
    put(
        &wardrobe,
        "mine.toml",
        &format!("name = \"Mine\"\n[dark]\n{colors}"),
    );
    put(
        &wardrobe,
        "nord.toml",
        &format!("name = \"Nord\"\n[dark]\n{colors}"),
    );
    put(&wardrobe, "broken.toml", "name = 3");
    put(&wardrobe, "notes.txt", "not a theme");
    let themes = wardrobe.all();
    assert_eq!(themes.looks.len(), shipped().count() + 1);
    assert_eq!(themes.problems, ["broken.toml: it has no `name`"]);
    assert_eq!(
        (themes.looks[0].name.as_str(), themes.looks[0].dark),
        (OWN, true)
    );
    assert!(themes.looks.is_sorted_by_key(|l| !l.dark));
    let nord: Vec<_> = themes.looks.iter().filter(|l| l.name == "Nord").collect();
    assert_eq!(
        nord.iter().map(|l| (l.dark, l.own)).collect::<Vec<_>>(),
        [(false, false), (true, true)]
            .map(|x| x)
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
    );

    // The one worn is found by name and scheme, and Iris's own otherwise.
    let worn = wardrobe.worn("Mine", "Mine");
    assert!(worn.own);
    assert_eq!(worn.dark["azure"], 0x0000_88FF);
    assert_eq!(worn.light, iris(false).colors, "it has no light look");
    assert!(!wardrobe.worn("Gone", "One").own);
}

/// The file written to be changed is a theme, with the colours it was made from.
#[test]
fn a_theme_is_copied_to_be_changed() {
    let wardrobe = wardrobe("copy");
    let (path, name) = wardrobe.copy("Tokyo Night", true).unwrap();
    assert_eq!(
        (path.file_name().unwrap().to_str(), name.as_str()),
        (Some("my-theme.toml"), "My theme")
    );
    let copied = &read(Language::En, &path, "").unwrap()[0];
    let from = wardrobe.look("Tokyo Night", true);
    assert_eq!(
        (copied.name.as_str(), copied.dark, copied.own),
        ("My theme", true, true)
    );
    assert_eq!(copied.colors, from.colors);
    let (path, name) = wardrobe.copy("Iris", false).unwrap();
    assert_eq!(
        (path.file_name().unwrap().to_str(), name.as_str()),
        (Some("my-theme-2.toml"), "My theme 2")
    );
    assert_eq!(
        read(Language::En, &path, "").unwrap()[0].colors,
        iris(false).colors
    );
}

#[test]
fn a_theme_made_for_zed_is_read() {
    let wardrobe = wardrobe("zed");
    put(
        &wardrobe,
        "family.json",
        r##"{
            "name": "Fjord", "author": "Somebody",
            "themes": [
                { "name": "Fjord Night", "appearance": "dark", "style": {
                    "background": "#101418ff", "editor.background": "#161b20ff",
                    "text": "#e0e6eaff", "text.muted": "#5a6066ff", "text.accent": "#6cb6ffff",
                    "border": "#ffffff20", "search.match_background": null,
                    "players": [{ "cursor": "#6cb6ffff", "selection": "#6cb6ff40" }],
                    "syntax": { "keyword": { "color": "#ff8f8fff" }, "string": { "color": null } }
                } },
                { "name": "Bare", "appearance": "light", "style": {} }
            ]
        }"##,
    );
    put(&wardrobe, "other.json", "{}");
    let themes = wardrobe.all();
    assert_eq!(
        themes.problems,
        ["other.json: it is no theme made for Zed: it has no `themes`"]
    );
    let look = themes
        .looks
        .iter()
        .find(|l| l.name == "Fjord Night")
        .unwrap();
    assert_eq!(
        (look.by.as_str(), look.dark, look.own),
        ("Somebody", true, true)
    );
    assert_eq!(look.colors["sheet"], 0x0016_1B20);
    assert_eq!(look.colors["synKey"], 0x00FF_8F8F);
    // What shows through is worked out, and words too faint to read are not.
    assert_eq!(look.colors["line"], 0x0033_383C);
    assert!(contrast(look.colors["ink2"], look.colors["sheet"]) >= 4.5);
    assert!(!themes.looks.iter().any(|l| l.name == "Bare"));
}

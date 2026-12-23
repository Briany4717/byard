//! Only watch a theme after an image worker has actually used it. No service
//! retains the index on behalf of an old generation.
use super::theme::Theme;
use crate::files::watch::{Watch, Watcher};
use std::path::Path;
use std::sync::{Arc, LazyLock, Weak};
use tokio::sync::watch;

static INDEX: LazyLock<watch::Sender<Weak<Theme>>> =
    LazyLock::new(|| watch::Sender::new(Weak::new()));

pub(super) fn index(theme: &Arc<Theme>) {
    INDEX.send_replace(Arc::downgrade(theme));
}

fn directories(theme: &Theme) -> Watch {
    let mut watch = Watcher::watch();
    for dir in theme.directories() {
        let _ = watch.inside(dir);
    }
    watch
}

fn settings(config: Option<&Path>) -> [Watch; 3] {
    ["kdeglobals", "gtk-3.0/settings.ini", "gtk-4.0/settings.ini"].map(|name| {
        let mut watch = Watcher::watch();
        if let Some(config) = config {
            let path = config.join(name);
            let _ = watch.settle(|| {
                crate::paths::resolve(&path)
                    .map_err(|e| crate::ServiceError::refused(e.to_string()))
            });
        }
        watch
    })
}

pub(crate) async fn follow(refresh: impl Fn()) {
    let mut current = INDEX.subscribe();
    loop {
        let theme = current.borrow_and_update().upgrade();
        if let Some(theme) = theme {
            let Ok((watch, [kde, gtk3, gtk4])) = tokio::task::spawn_blocking(move || {
                let config = crate::paths::expand("$XDG_CONFIG_HOME", Path::new("")).ok();
                (directories(&theme), settings(config.as_deref()))
            })
            .await
            else {
                return;
            };
            tokio::select! {
                () = watch.changed() => {}
                () = kde.changed() => {}
                () = gtk3.changed() => {}
                () = gtk4.changed() => {}
                result = current.changed() => {
                    if result.is_err() { return }
                    continue
                }
            }
            super::clear_icons();
            refresh();
        }
        if current.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn installing_an_icon_invalidates_a_miss() {
        let scratch = crate::paths::tests::Scratch::new("icon-install");
        let theme = Theme::new(vec![scratch.0.join(".")], "test");
        let watch = directories(&theme);
        assert!(theme.lookup("note", 24, 1).is_none());
        scratch.file("note.svg", "svg");
        crate::testing::soon("an icon install", watch.changed()).await;
    }

    #[tokio::test]
    async fn a_new_settings_file_and_a_replaced_index_invalidate_the_theme() {
        let scratch = crate::paths::tests::Scratch::new("theme-settings");
        let index = scratch.file("icons/test/index.theme", "[Icon Theme]\nDirectories=apps");
        let theme = Theme::new(vec![scratch.0.join("icons")], "test");
        let watch = directories(&theme);
        let [_, _, gtk4] = settings(Some(&scratch.0));
        scratch.file(
            "gtk-4.0/settings.ini",
            "[Settings]\ngtk-icon-theme-name=test",
        );
        crate::testing::soon("new GTK settings", gtk4.changed()).await;
        let replacement = scratch.file("replacement", "[Icon Theme]\nInherits=other");
        std::fs::rename(replacement, index).unwrap();
        crate::testing::soon("an index replacement", watch.changed()).await;
    }
}

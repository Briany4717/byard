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

pub(crate) async fn follow(refresh: impl Fn()) {
    let mut current = INDEX.subscribe();
    loop {
        let theme = current.borrow_and_update().upgrade();
        if let Some(theme) = theme {
            let Ok(watch) = tokio::task::spawn_blocking(move || {
                let mut watch = directories(&theme);
                if let Ok(config) = crate::paths::expand("$XDG_CONFIG_HOME", Path::new("")) {
                    for name in ["kdeglobals", "gtk-3.0/settings.ini", "gtk-4.0/settings.ini"] {
                        let _ = watch.inside(&config.join(name));
                    }
                }
                watch
            })
            .await
            else {
                return;
            };
            tokio::select! {
                ()=watch.changed()=>{
                    super::clear_icons();
                    refresh();
                }
                result=current.changed()=>{if result.is_err(){return}continue}
            }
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
}

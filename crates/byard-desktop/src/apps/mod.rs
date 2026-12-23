//! The installed applications of a desktop.
use crate::{ServiceError, ServiceState, ServiceStatus};
use byard_core::bridge::{Stream, feed};
use byard_macro::{IntoHostValue, byard_controller};
#[cfg(target_os = "linux")]
use std::sync::Arc;

#[cfg(target_os = "linux")]
mod entry;
#[cfg(target_os = "linux")]
mod index;
#[cfg(target_os = "linux")]
mod launch;
#[cfg(all(test, target_os = "linux"))]
mod tests;

/// A launcher row. Its id includes the .desktop suffix.
#[derive(Clone, Debug, PartialEq, Eq, IntoHostValue)]
pub struct App {
    /// Desktop file id.
    pub id: String,
    /// Localised name.
    pub name: String,
    /// What kind of application it is.
    pub generic: String,
    /// A short description.
    pub comment: String,
    /// Source for Image.
    pub icon: String,
    /// Categories from the desktop entry.
    pub categories: Vec<String>,
    /// Other ways to start it.
    pub actions: Vec<AppAction>,
}

/// One action of an installed application.
#[derive(Clone, Debug, PartialEq, Eq, IntoHostValue)]
pub struct AppAction {
    /// Action key for launch.
    pub id: String,
    /// Localised label.
    pub name: String,
    /// Source for Image.
    pub icon: String,
}

/// Installed applications, shared by the launcher and the windows it finds.
#[byard_controller]
#[derive(Clone)]
pub struct Apps {
    #[cfg(target_os = "linux")]
    shared: Arc<index::Index>,
}

impl Apps {
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn private(roots: Vec<std::path::PathBuf>) -> Self {
        Self {
            shared: Arc::new(index::Index::new("test", roots)),
        }
    }
    /// Uses the shell's identity to keep its launch history separate.
    #[must_use]
    pub fn new(app_id: &str) -> Self {
        #[cfg(not(target_os = "linux"))]
        let _ = app_id;
        Self {
            #[cfg(target_os = "linux")]
            shared: Arc::new(index::Index::new(app_id, crate::xdg::data())),
        }
    }
}

#[cfg_attr(
    not(target_os = "linux"),
    allow(
        clippy::unused_async,
        clippy::unused_self,
        reason = "where there is no catalogue the calls have nothing to wait for"
    )
)]
#[byard_controller(needs("files", "processes"))]
impl Apps {
    /// Whether the desktop has an application catalogue.
    #[byard(state)]
    #[allow(
        clippy::unused_self,
        reason = "the controller dispatches status on an instance"
    )]
    fn status(&self) -> impl Stream<Item = ServiceStatus> {
        feed(|tx| async move {
            let state = if cfg!(target_os = "linux") {
                ServiceState::Ready
            } else {
                ServiceState::Unsupported
            };
            let _ = tx.send(ServiceStatus::plain(state)).await;
            std::future::pending::<()>().await;
        })
    }

    /// All visible applications by name, following installs and removals.
    #[byard(state)]
    fn list(&self) -> impl Stream<Item = Vec<App>> {
        #[cfg(target_os = "linux")]
        return self
            .shared
            .follow()
            .each(|rows| rows.iter().map(|e| &e.app).cloned().collect());
        #[cfg(not(target_os = "linux"))]
        feed(|_| std::future::pending())
    }

    /// Best matches first, limited to the requested number.
    #[byard(read, deadline = "2s")]
    async fn search(&self, query: String, limit: Option<i64>) -> Result<Vec<App>, ServiceError> {
        #[cfg(target_os = "linux")]
        return self.shared.search(&query, limit).await;
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (query, limit);
            Err(ServiceError::unsupported("Apps"))
        }
    }

    /// Find an application by desktop id, window app id or startup class.
    #[byard(read, deadline = "2s")]
    async fn find(&self, app_id: String) -> Result<Option<App>, ServiceError> {
        #[cfg(target_os = "linux")]
        {
            let rows = self.shared.follow().current().await?;
            let found = rows
                .iter()
                .find(|e| e.app.id == app_id || e.app.id.strip_suffix(".desktop") == Some(&app_id))
                .or_else(|| {
                    rows.iter()
                        .find(|e| !app_id.is_empty() && e.wm_class.eq_ignore_ascii_case(&app_id))
                });
            Ok(found.map(|e| &e.app).cloned())
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = app_id;
            Err(ServiceError::unsupported("Apps"))
        }
    }

    /// Start an installed application or one of its listed actions.
    #[byard(deadline = "2s")]
    async fn launch(&self, id: String, action: Option<String>) -> Result<(), ServiceError> {
        #[cfg(target_os = "linux")]
        return self.shared.launch(id, action).await;
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (id, action);
            Err(ServiceError::unsupported("Apps"))
        }
    }
}

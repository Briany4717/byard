//! Values an app hands its native views when they mount (RFC-0077 §7).
//!
//! A native view is made by the registry from `Default`, so it cannot be
//! given anything by its constructor. Most views need nothing more: their
//! props arrive from byld and their I/O goes through a controller. A view
//! that draws what another part of the same app computes (Iris's preview
//! canvas draws the frames its preview thread renders) needs a handle to
//! that part. [`Shared`] is where the app puts such handles, one per type,
//! and [`AttachCtx::shared`](super::AttachCtx::shared) is where a view takes
//! one when it mounts.
//!
//! The set belongs to one app (one interpreter), not to the process: two
//! apps in one process, as two tests are, each share their own.

use std::any::{Any, TypeId};
use std::sync::Arc;

/// The values an app shares with its native views, at most one per type.
///
/// Cloning it shares the same values: the set is built once, before the app
/// runs, and read when a view mounts.
#[derive(Clone, Default)]
pub struct Shared {
    values: Vec<(TypeId, Arc<dyn Any + Send + Sync>)>,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("values", &self.values.len())
            .finish()
    }
}

impl Shared {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Shares `value`, replacing any value of the same type shared before,
    /// and says whether one was replaced.
    pub fn insert<T: Any + Send + Sync>(&mut self, value: Arc<T>) -> bool {
        let id = TypeId::of::<T>();
        let value: Arc<dyn Any + Send + Sync> = value;
        if let Some(slot) = self.values.iter_mut().find(|(t, _)| *t == id) {
            slot.1 = value;
            return true;
        }
        self.values.push((id, value));
        false
    }

    /// Shares what `other` does too, but for a type that is shared already:
    /// what an app shares itself wins over what it is lent.
    pub fn join(&mut self, other: Self) {
        for (id, value) in other.values {
            if self.values.iter().all(|(t, _)| *t != id) {
                self.values.push((id, value));
            }
        }
    }

    /// The value of type `T`, if one was shared.
    #[must_use]
    pub fn get<T: Any + Send + Sync>(&self) -> Option<Arc<T>> {
        let id = TypeId::of::<T>();
        let (_, value) = self.values.iter().find(|(t, _)| *t == id)?;
        Arc::clone(value).downcast::<T>().ok()
    }

    /// Whether nothing is shared.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct Host(u32);

    #[test]
    fn a_value_is_found_by_its_type_and_shared_not_copied() {
        let mut shared = Shared::new();
        assert!(shared.get::<Host>().is_none());
        let host = Arc::new(Host(7));
        assert!(!shared.insert(Arc::clone(&host)));
        let found = shared.get::<Host>().unwrap();
        assert!(Arc::ptr_eq(&found, &host));
        assert!(shared.get::<String>().is_none());
    }

    #[test]
    fn sharing_a_type_again_replaces_it() {
        let mut shared = Shared::new();
        shared.insert(Arc::new(Host(1)));
        assert!(shared.insert(Arc::new(Host(2))));
        assert_eq!(*shared.get::<Host>().unwrap(), Host(2));
    }
}

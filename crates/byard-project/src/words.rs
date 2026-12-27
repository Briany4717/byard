//! The language a program is read in.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use byard_compiler::words::Catalog;

/// The language a program is in: the one it is written in, or that of a [`Catalog`].
///
/// What says which one keeps it and gives it to the program, and may change it while that
/// runs: the program is read again in the new one, and its state stays.
#[derive(Default)]
pub struct Words {
    now: Mutex<Spoken>,
}

#[derive(Default)]
struct Spoken {
    catalog: Option<Arc<Catalog>>,
    /// Reads the program that runs again.
    read_again: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Words {
    /// The words of `catalog`, or those the program is written in for `None`.
    #[must_use]
    pub fn new(catalog: Option<Arc<Catalog>>) -> Self {
        Self {
            now: Mutex::new(Spoken {
                catalog,
                read_again: None,
            }),
        }
    }

    /// The catalog the program is read with now.
    #[must_use]
    pub fn catalog(&self) -> Option<Arc<Catalog>> {
        self.lock().catalog.as_ref().map(Arc::clone)
    }

    /// From now on the program has the words of `catalog`, or its own for `None`. One that
    /// runs is read again before this returns, and shows them on its next frame.
    pub fn speak(&self, catalog: Option<Arc<Catalog>>) {
        let read_again = {
            let mut now = self.lock();
            let same = match (&now.catalog, &catalog) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
                (None, None) => true,
                _ => false,
            };
            if same {
                return;
            }
            now.catalog = catalog;
            now.read_again.as_ref().map(Arc::clone)
        };
        if let Some(read_again) = read_again {
            read_again();
        }
    }

    /// Calls `read_again` after each change from now on.
    pub fn on_change(&self, read_again: impl Fn() + Send + Sync + 'static) {
        self.lock().read_again = Some(Arc::new(read_again));
    }

    fn lock(&self) -> MutexGuard<'_, Spoken> {
        // Every change is one assignment of whole values.
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn a_change_reads_the_program_again_and_the_same_words_do_not() {
        let words = Words::default();
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&reads);
        words.on_change(move || {
            counted.fetch_add(1, Ordering::Relaxed);
        });
        let spanish = Arc::new(Catalog::from_iter([("Yes", "Sí")]));
        words.speak(Some(Arc::clone(&spanish)));
        words.speak(Some(Arc::clone(&spanish)));
        words.speak(Some(Arc::new(Catalog::from_iter([("Yes", "Sí")]))));
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        assert_eq!(words.catalog().unwrap().get("Yes"), Some("Sí"));
        words.speak(None);
        assert_eq!(reads.load(Ordering::Relaxed), 2);
        assert!(words.catalog().is_none());
    }
}

//! One source, however many readers (RFC-0083 §4).
//!
//! Ten rows that ask for the same thing read one value that one task keeps up
//! to date. The first reader starts the task, and it stops a while after the
//! last one goes, so a popup that is opened twice does not start it twice.

use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use byard_core::bridge::{Stream, feed};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// How long a source goes on after its last reader.
pub(crate) const LINGER: Duration = Duration::from_secs(5);

/// Runs `work` on the pool. In a box, because a program carries all that a task
/// is made of again for each kind of task it starts, and each source is a kind.
pub(crate) fn spawn(work: impl Future<Output = ()> + Send + 'static) -> JoinHandle<()> {
    let work: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(work);
    tokio::spawn(work)
}

/// The sources that run, by what they tell of.
type Live<K, T> = Mutex<HashMap<Arc<K>, Arc<watch::Sender<Option<T>>>>>;

/// The sources of one method of a service.
pub(crate) struct Sources<K, T> {
    live: Arc<Live<K, T>>,
}

/// Where a source says its value.
pub(crate) struct Say<T>(Arc<watch::Sender<Option<T>>>);

/// One reader of a source.
pub(crate) struct Reader<T>(watch::Receiver<Option<T>>);

impl<K, T> Default for Sources<K, T> {
    fn default() -> Self {
        Self {
            live: Arc::default(),
        }
    }
}

impl<K, T> Sources<K, T>
where
    K: Eq + Hash + Send + Sync + 'static,
    T: Send + Sync + 'static,
{
    /// A reader of the source of `key`, which `work` starts when nobody reads
    /// it yet. Called on the pool, where the source runs.
    pub fn follow<W, F>(&self, key: K, work: W) -> Reader<T>
    where
        W: FnOnce(Say<T>) -> F,
        F: Future<Output = ()> + Send + 'static,
    {
        let mut live = lock(&self.live);
        if let Some(said) = live.get(&key) {
            return Reader(said.subscribe());
        }
        let key = Arc::new(key);
        let said = Arc::new(watch::Sender::new(None));
        let reader = Reader(said.subscribe());
        live.insert(Arc::clone(&key), Arc::clone(&said));
        let work = work(Say(Arc::clone(&said)));
        let all = Arc::clone(&self.live);
        spawn(async move {
            let unread = unread(&all, &key, &said);
            let mut unread = std::pin::pin!(unread);
            tokio::select! {
                () = work => unread.await,
                () = &mut unread => {}
            }
        });
        reader
    }

    /// How many sources run.
    #[cfg(test)]
    pub fn running(&self) -> usize {
        lock(&self.live).len()
    }
}

/// Returns once nobody has read `said` for a while, having forgotten it.
async fn unread<K: Eq + Hash, T>(live: &Live<K, T>, key: &K, said: &watch::Sender<Option<T>>) {
    loop {
        said.closed().await;
        tokio::time::sleep(LINGER).await;
        // Under the lock that a new reader takes, so none comes in between.
        let mut live = lock(live);
        if said.receiver_count() == 0 {
            live.remove(key);
            return;
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<T: PartialEq> Say<T> {
    /// The picture sources in this value have changed underneath it.
    #[cfg(all(feature = "apps", target_os = "linux"))]
    pub fn refresh(&self) {
        self.0.send_modify(|_| {});
    }

    /// Says `value`, unless it is what was said last.
    pub fn tell(&self, value: T) {
        self.0.send_if_modified(|said| {
            let new = said.as_ref() != Some(&value);
            if new {
                *said = Some(value);
            }
            new
        });
    }
}

impl<T: Send + Sync + 'static> Reader<T> {
    #[cfg(all(feature = "apps", target_os = "linux"))]
    pub async fn current(mut self) -> Result<T, crate::ServiceError>
    where
        T: Clone,
    {
        self.0
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|v| v.as_ref().cloned())
            .ok_or_else(|| crate::ServiceError::refused("the source ended"))
    }
    /// Waits for a value of which `found` finds what it looks for.
    #[cfg(feature = "mail")]
    pub async fn until<U>(&mut self, found: impl Fn(&T) -> Option<U>) -> Option<U> {
        loop {
            let now = self.0.borrow_and_update().as_ref().and_then(&found);
            if now.is_some() || self.0.changed().await.is_err() {
                return now;
            }
        }
    }

    /// The value now, as `show` gives it, and again whenever it changes.
    pub fn each<U: Send + 'static>(
        self,
        show: impl Fn(&T) -> U + Send + 'static,
    ) -> impl Stream<Item = U> + Send {
        feed(move |tx| async move {
            let mut said = self.0;
            loop {
                let item = said.borrow_and_update().as_ref().map(&show);
                if let Some(item) = item
                    && tx.send(item).await.is_err()
                {
                    return;
                }
                if said.changed().await.is_err() {
                    // Its source ends only when there are no readers.
                    return;
                }
            }
        })
    }

    /// As [`each`](Self::each), for one part of a value that has many: what
    /// `part` picks, from when there is any, and again only when it is another.
    pub fn part<P, U>(
        self,
        part: impl Fn(&T) -> Option<&Arc<P>> + Send + 'static,
        show: impl Fn(&P) -> U + Send + 'static,
    ) -> impl Stream<Item = U> + Send
    where
        P: PartialEq + Send + Sync + ?Sized + 'static,
        U: Send + 'static,
    {
        feed(move |tx| async move {
            let mut said = self.0;
            let mut last: Option<Arc<P>> = None;
            loop {
                let next = said.borrow_and_update().as_ref().and_then(|value| {
                    let next = part(value)?;
                    let told = last
                        .as_ref()
                        .is_some_and(|last| Arc::ptr_eq(last, next) || last == next);
                    (!told).then(|| Arc::clone(next))
                });
                if let Some(next) = next {
                    if tx.send(show(&next)).await.is_err() {
                        return;
                    }
                    last = Some(next);
                }
                if said.changed().await.is_err() {
                    return;
                }
            }
        })
    }
}

#[cfg(all(
    unix,
    not(target_os = "macos"),
    any(feature = "bluetooth", feature = "network")
))]
impl<T: Send + Sync + 'static> Reader<Arc<T>> {
    /// The value now, as `show` gives it, and again whenever `same` reports a
    /// change from the last emitted snapshot.
    pub fn each_distinct<U: Send + 'static>(
        self,
        same: impl Fn(&T, &T) -> bool + Send + 'static,
        show: impl Fn(&T) -> U + Send + 'static,
    ) -> impl Stream<Item = U> + Send {
        feed(move |tx| async move {
            let mut said = self.0;
            let mut prev: Option<Arc<T>> = None;
            loop {
                let item = {
                    let current = said.borrow_and_update();
                    if let Some(snapshot) = current.as_ref() {
                        let unchanged = prev.as_deref().is_some_and(|old| same(old, snapshot));
                        if unchanged {
                            None
                        } else {
                            let next = Arc::clone(snapshot);
                            let shown = show(snapshot);
                            prev = Some(next);
                            Some(shown)
                        }
                    } else {
                        None
                    }
                };
                if let Some(item) = item
                    && tx.send(item).await.is_err()
                {
                    return;
                }
                if said.changed().await.is_err() {
                    return;
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use byard_core::bridge::next_item;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn ten_readers_are_one_source_and_the_last_one_to_go_stops_it() {
        let sources = Sources::<u8, u32>::default();
        let started = Arc::new(AtomicUsize::new(0));
        let mut readers = Vec::new();
        for _ in 0..10 {
            let started = Arc::clone(&started);
            readers.push(Box::pin(
                sources
                    .follow(1, |say| async move {
                        started.fetch_add(1, Ordering::SeqCst);
                        say.tell(7);
                        std::future::pending::<()>().await;
                    })
                    .each(|n| *n),
            ));
        }
        for reader in &mut readers {
            assert_eq!(next_item(reader).await, Some(7));
        }
        assert_eq!(started.load(Ordering::SeqCst), 1);

        drop(readers);
        tokio::time::sleep(LINGER / 2).await;
        assert_eq!(sources.running(), 1, "a popup may be opened again");
        let mut again = Box::pin(sources.follow(1, |_| async {}).each(|n| *n));
        assert_eq!(next_item(&mut again).await, Some(7));
        drop(again);
        tokio::time::sleep(LINGER * 2).await;
        assert_eq!(sources.running(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_part_is_said_when_it_is_another_and_not_when_the_rest_is() {
        type Pair = (Option<Arc<u32>>, u32);
        let sources = Sources::<u8, Pair>::default();
        let mut reader = Box::pin(
            sources
                .follow(1, |say| async move {
                    for (part, rest) in [(None, 1), (Some(5), 1), (Some(5), 2), (Some(6), 2)] {
                        say.tell((part.map(Arc::new), rest));
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    std::future::pending::<()>().await;
                })
                .part(|pair: &Pair| pair.0.as_ref(), |n| *n),
        );
        assert_eq!(next_item(&mut reader).await, Some(5));
        assert_eq!(next_item(&mut reader).await, Some(6));
    }

    #[tokio::test(start_paused = true)]
    async fn the_same_value_is_said_once() {
        let sources = Sources::<u8, u32>::default();
        let mut reader = Box::pin(
            sources
                .follow(1, |say| async move {
                    for value in [1, 1, 1, 2] {
                        say.tell(value);
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    std::future::pending::<()>().await;
                })
                .each(|n| *n),
        );
        assert_eq!(next_item(&mut reader).await, Some(1));
        assert_eq!(next_item(&mut reader).await, Some(2));
    }
}

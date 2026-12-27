//! How Iris is used, for who wants to say it: how many times each thing was
//! done, kept in a file on this computer and sent nowhere. Nothing is counted
//! until the person says yes (`telemetry.metrics`), and saying no takes away
//! what was.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// What is kept.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Counted {
    starts: u64,
    days: u64,
    /// The last day of those, from 1970.
    day: u64,
    /// The longest a project took to open, in milliseconds.
    opening: u64,
    done: BTreeMap<String, u64>,
}

/// The counts, and where they are kept.
#[derive(Debug)]
pub struct Usage {
    file: PathBuf,
    /// Read the first time something is counted.
    counted: Mutex<Option<Counted>>,
    began: Instant,
}

impl Usage {
    /// Those of the user whose data is in `data`.
    #[must_use]
    pub fn at(data: &Path) -> Self {
        Self {
            file: data.join("usage.json"),
            counted: Mutex::new(None),
            began: Instant::now(),
        }
    }

    fn read(&self) -> Counted {
        let text = std::fs::read_to_string(&self.file).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    fn change(&self, change: impl FnOnce(&mut Counted)) {
        let mut held = self.counted.lock().unwrap_or_else(PoisonError::into_inner);
        let counted = held.get_or_insert_with(|| {
            let mut counted = self.read();
            counted.starts += 1;
            let now = SystemTime::now().duration_since(UNIX_EPOCH);
            let day = now.unwrap_or_default().as_secs() / 86_400;
            if day != counted.day {
                counted.day = day;
                counted.days += 1;
            }
            counted
        });
        change(counted);
        // One that cannot be kept is counted from here the next time.
        if let Ok(value) = serde_json::to_value(counted) {
            let _ = crate::layout::write_json(&self.file, &value);
        }
    }

    /// Counts that `what` was done once more.
    pub fn did(&self, what: &str) {
        self.change(|counted| match counted.done.get_mut(what) {
            Some(times) => *times += 1,
            None => {
                counted.done.insert(what.to_owned(), 1);
            }
        });
    }

    /// Counts that a project was opened, and that it took `time`.
    pub fn opened(&self, time: Duration) {
        self.did("open");
        let time = u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        self.change(|counted| counted.opening = counted.opening.max(time));
    }

    /// Forgets everything, on the disk too.
    pub fn forget(&self) {
        *self.counted.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let _ = std::fs::remove_file(&self.file);
    }

    /// The numbers as a person reads them, a line each: this Iris and its
    /// computer, and what was counted when `counts` says it is.
    #[must_use]
    pub fn said(&self, counts: bool) -> String {
        let mut said = format!(
            "Iris {} on {} ({})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        let minutes = self.began.elapsed().as_secs() / 60;
        let _ = write!(said, "\nOpen for {minutes} min");
        if let Some(memory) = memory() {
            let _ = write!(said, ", with {memory} MB of memory");
        }
        let trouble = self.file.with_file_name(TROUBLE);
        for line in std::fs::read_to_string(trouble).unwrap_or_default().lines() {
            let _ = write!(said, "\nWent wrong: {line}");
        }
        if !counts {
            return said;
        }
        let held = self.counted.lock().unwrap_or_else(PoisonError::into_inner);
        let read;
        let counted = if let Some(counted) = &*held {
            counted
        } else {
            read = self.read();
            &read
        };
        let _ = write!(
            said,
            "\nUsed on {} days, {} times",
            counted.days, counted.starts
        );
        if counted.opening > 0 {
            let _ = write!(
                said,
                "\nThe slowest project opened in {} ms",
                counted.opening
            );
        }
        for (at, (what, times)) in counted.done.iter().enumerate() {
            let _ = write!(
                said,
                "{}{what} {times}",
                if at == 0 { "\nDone: " } else { ", " }
            );
        }
        said
    }
}

/// The file of what went wrong inside, beside the counts, and how many of them
/// it keeps.
const TROUBLE: &str = "trouble.txt";
const KEPT: usize = 5;

/// Writes in `data` each new thing that goes wrong inside Iris, a line each, for
/// who wants to tell it.
pub fn note_trouble(data: &Path) {
    let file = data.join(TROUBLE);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let says = info.payload();
        let says = says.downcast_ref::<&str>().copied();
        let says = says.or_else(|| Some(info.payload().downcast_ref::<String>()?.as_str()));
        let at = info
            .location()
            .map_or_else(String::new, ToString::to_string);
        note(
            &file,
            &format!("{} ({at})", says.unwrap_or("it did not say why")),
        );
        before(info);
    }));
}

/// Writes in `data` that Iris could not open, and why: there is no window to
/// say it in and, on Windows, no console.
pub fn note_not_opened(data: &Path, why: &dyn std::fmt::Display) {
    note(&data.join(TROUBLE), &format!("Iris did not open: {why}"));
}

/// Adds `what` to `file`, once however often it goes wrong.
fn note(file: &Path, what: &str) {
    let what = what.lines().next().unwrap_or_default();
    let held = std::fs::read_to_string(file).unwrap_or_default();
    if held.lines().any(|line| line == what) {
        return;
    }
    let mut lines: Vec<&str> = held.lines().chain([what]).collect();
    lines.drain(..lines.len().saturating_sub(KEPT));
    // The first time Iris is started its folder is not there yet.
    let _ = file.parent().map(std::fs::create_dir_all);
    let _ = std::fs::write(file, lines.join("\n"));
}

/// The memory this program has, in megabytes, where the system says it.
fn memory() -> Option<u64> {
    #[cfg(unix)]
    {
        let own = std::process::id().to_string();
        let ran = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &own])
            .output();
        let said = String::from_utf8(ran.ok()?.stdout).ok()?;
        said.trim()
            .parse::<u64>()
            .ok()
            .map(|kilobytes| kilobytes / 1024)
    }
    #[cfg(not(unix))]
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn why_it_did_not_open_is_told_the_first_time_too() {
        let data = std::env::temp_dir().join(format!("iris-not-opened-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        note_not_opened(&data, &"there is nothing to draw with\nat all");
        let said = Usage::at(&data).said(false);
        assert!(
            said.contains("Iris did not open: there is nothing to draw with"),
            "{said}"
        );
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn what_was_done_is_counted_from_one_run_to_the_next_and_forgotten() {
        let data = std::env::temp_dir().join(format!("iris-usage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        for _ in 0..2 {
            let usage = Usage::at(&data);
            usage.did("save");
            usage.did("run");
            usage.did("save");
            usage.opened(Duration::from_millis(40));
        }
        let usage = Usage::at(&data);
        let said = usage.said(true);
        assert!(said.contains("\nUsed on 1 days, 2 times"), "{said}");
        assert!(
            said.contains("\nThe slowest project opened in 40 ms"),
            "{said}"
        );
        assert!(said.ends_with("\nDone: open 2, run 2, save 4"), "{said}");
        assert!(!usage.said(false).contains("Done"));
        for n in 0..7 {
            note(&data.join(TROUBLE), &format!("it broke {n}\nand more"));
            note(&data.join(TROUBLE), &format!("it broke {n}"));
        }
        let said = usage.said(false);
        assert_eq!(
            said.matches("\nWent wrong: it broke").count(),
            KEPT,
            "{said}"
        );
        assert!(said.ends_with("it broke 6"), "{said}");
        usage.forget();
        assert!(!data.join("usage.json").exists());
        assert!(!usage.said(true).contains("Done"));
        let _ = std::fs::remove_dir_all(&data);
    }
}

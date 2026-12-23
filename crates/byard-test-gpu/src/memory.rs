//! What a memory test takes out of a process's resident bytes before it holds
//! the program to them.
//!
//! On Linux two things move that number and are not the program's doing:
//!
//! - **Huge pages.** Where they are always on, the kernel goes over a process
//!   every ten seconds and gathers 4 KiB pages into 2 MiB ones, filling in the
//!   pages that were never touched. A table a graphics driver allocated and
//!   hardly used goes from 40 KiB resident to 2 MiB in one step, whenever the
//!   kernel gets to it. [`keep_small_pages`] turns that off.
//! - **The driver's device files.** What a driver maps of them is counted as
//!   shared memory when it lands in the system's and not at all when it lands
//!   in the card's. NVIDIA's 64 MiB upload heap goes to one or the other
//!   depending on what the other programs are doing with the card.
//!   [`device_bytes`] says how much there is, to subtract.
//!
//! Elsewhere both do nothing.

/// Keeps this process's memory in small pages from now on, so that what is
/// resident is what was touched. Called first thing in the child process of a
/// memory test, since its children inherit it.
pub fn keep_small_pages() {
    #[cfg(target_os = "linux")]
    {
        /// From `<linux/prctl.h>`.
        const PR_SET_THP_DISABLE: core::ffi::c_int = 41;
        #[allow(unsafe_code)]
        unsafe extern "C" {
            fn prctl(option: core::ffi::c_int, ...) -> core::ffi::c_int;
        }
        let (on, unused): (core::ffi::c_ulong, core::ffi::c_ulong) = (1, 0);
        // SAFETY: this option reads its four integers, all given, and touches
        // no memory of ours.
        #[allow(unsafe_code)]
        let refused = unsafe { prctl(PR_SET_THP_DISABLE, on, unused, unused, unused) } != 0;
        if refused {
            eprintln!("huge pages stay on: resident memory may jump by 2 MiB at a time");
        }
    }
}

/// How much of this process's resident memory is a graphics driver's device
/// file, mapped. Zero where the system does not say.
#[must_use]
pub fn device_bytes() -> u64 {
    if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/self/smaps").map_or(0, |smaps| device_rss(&smaps))
    } else {
        0
    }
}

/// The `Rss` of the graphics device files in the text of an `smaps`, in bytes.
fn device_rss(smaps: &str) -> u64 {
    let mut in_device = false;
    let mut kib = 0;
    for line in smaps.lines() {
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("Rss:") if in_device => {
                kib += words.next().and_then(|n| n.parse().ok()).unwrap_or(0);
            }
            // A field of the mapping above.
            Some(word) if word.ends_with(':') => {}
            // The first line of a mapping: addresses, permissions, offset,
            // device, inode and, for a file, its path.
            Some(_) => {
                in_device = words.nth(4).is_some_and(|path| {
                    path.starts_with("/dev/nvidia") || path.starts_with("/dev/dri/")
                });
            }
            None => {}
        }
    }
    kib * 1024
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_graphics_device_counts_as_the_drivers() {
        let smaps = "\
7f244e209000-7f2452209000 rw-s 00000000 00:05 1034                       /dev/nvidiactl
Size:              65536 kB
Rss:               65536 kB
VmFlags: rd wr sh mr mw me ms pf io de dd
7f2455000000-7f2455080000 rw-s 00000000 00:05 700                        /dev/dri/renderD128
Rss:                 512 kB
7f2456000000-7f2456001000 rw-s 00000000 00:01 9                          /dev/zero (deleted)
Rss:                   4 kB
7f2457000000-7f2457001000 rw-s 00000000 00:1a 3                          /dev/shm/pool
Rss:                   4 kB
7f249c000000-7f249cef4000 rw-p 00000000 00:00 0 
Rss:               14680 kB
Pss:               14680 kB
";
        assert_eq!(device_rss(smaps), (65_536 + 512) * 1024);
        assert_eq!(device_rss(""), 0);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn small_pages_can_be_asked_for() {
        keep_small_pages();
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        // Told by kernels since 5.0; an older one has no such line.
        if let Some(line) = status.lines().find(|l| l.starts_with("THP_enabled:")) {
            assert_eq!(line.split_whitespace().nth(1), Some("0"));
        }
    }
}

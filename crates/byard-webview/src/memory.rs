//! Proportional set size measurement across a process tree.

#[cfg(target_os = "linux")]
use std::collections::HashSet;
#[cfg(target_os = "linux")]
use std::path::Path;

/// Sums the proportional set size (`Pss` in bytes from `/proc/<pid>/smaps_rollup`)
/// over `pid` and all of its descendant processes on Linux.
///
/// Descendants are discovered by walking `/proc/<pid>/task/*/children`.
/// Returns `None` on non-Linux platforms or if `/proc/<pid>/smaps_rollup`
/// cannot be read or parsed for `pid`.
#[must_use]
pub fn pss_of_tree(pid: u32) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        pss_of_tree_in(Path::new("/proc"), pid)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_smaps_rollup_pss(text: &str) -> Option<u64> {
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("Pss:") else {
            continue;
        };
        let mut tokens = rest.split_whitespace();
        let value: u64 = tokens.next()?.parse().ok()?;
        let scale = match tokens.next() {
            None | Some("kB") => 1024,
            Some("B") => 1,
            Some("mB") => 1024 * 1024,
            Some(_) => return None,
        };
        return Some(value.saturating_mul(scale));
    }
    None
}

#[cfg(target_os = "linux")]
fn read_pss(proc_root: &Path, pid: u32) -> Option<u64> {
    let text =
        std::fs::read_to_string(proc_root.join(pid.to_string()).join("smaps_rollup")).ok()?;
    parse_smaps_rollup_pss(&text)
}

#[cfg(target_os = "linux")]
fn collect_children(proc_root: &Path, pid: u32, visited: &mut HashSet<u32>, stack: &mut Vec<u32>) {
    let task_dir = proc_root.join(pid.to_string()).join("task");
    let Ok(entries) = std::fs::read_dir(task_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(children) = std::fs::read_to_string(entry.path().join("children")) else {
            continue;
        };
        for token in children.split_whitespace() {
            if let Ok(child) = token.parse::<u32>()
                && visited.insert(child)
            {
                stack.push(child);
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn pss_of_tree_in(proc_root: &Path, root_pid: u32) -> Option<u64> {
    let mut total = read_pss(proc_root, root_pid)?;
    let mut visited = HashSet::from([root_pid]);
    let mut stack = Vec::new();
    collect_children(proc_root, root_pid, &mut visited, &mut stack);
    while let Some(pid) = stack.pop() {
        if let Some(pss) = read_pss(proc_root, pid) {
            total = total.saturating_add(pss);
        }
        collect_children(proc_root, pid, &mut visited, &mut stack);
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_smaps_rollup_pss_reads_exact_pss_line_in_bytes() {
        let sample = "\
55fd1379f000-7ffe79c3d000 ---p 00000000 00:00 0                          [rollup]
Rss:                4260 kB
Pss_Dirty:           320 kB
Pss_Anon:            320 kB
Pss:                 711 kB
Pss_File:            391 kB
SwapPss:              12 kB
";
        assert_eq!(parse_smaps_rollup_pss(sample), Some(711 * 1024));
        assert_eq!(
            parse_smaps_rollup_pss("Pss_Dirty: 320 kB\nSwapPss: 10 kB\n"),
            None
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pss_of_tree_in_sums_root_multi_thread_children_and_grandchildren() {
        let dir = std::env::temp_dir().join(format!(
            "byard-webview-pss-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let write_proc = |pid: u32, pss_kb: Option<u64>, tasks: &[(u32, &str)]| {
            let pid_dir = dir.join(pid.to_string());
            std::fs::create_dir_all(pid_dir.join("task")).expect("create pid dir");
            if let Some(kb) = pss_kb {
                std::fs::write(pid_dir.join("smaps_rollup"), format!("Pss: {kb} kB\n"))
                    .expect("write smaps_rollup");
            }
            for (tid, children) in tasks {
                let tid_dir = pid_dir.join("task").join(tid.to_string());
                std::fs::create_dir_all(&tid_dir).expect("create tid dir");
                std::fs::write(tid_dir.join("children"), children).expect("write children");
            }
        };

        // Root PID 100 has two threads: tid 100 spawns 200 and vanished 999; tid 101 spawns 201.
        // 200 spawns grandchild 300, and 300 references 100 (cycle must be ignored).
        write_proc(100, Some(1000), &[(100, "200 999\n"), (101, "201\n")]);
        write_proc(200, Some(2500), &[(200, "300\n")]);
        write_proc(201, Some(500), &[(201, "")]);
        write_proc(300, Some(750), &[(300, "100 200\n")]);

        assert_eq!(
            pss_of_tree_in(&dir, 100),
            Some((1000 + 2500 + 500 + 750) * 1024)
        );
        assert_eq!(pss_of_tree_in(&dir, 999), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pss_of_tree_counts_live_child_process() {
        use std::io::{BufRead, BufReader, Read};
        use std::process::{Command, Stdio};

        if std::env::var_os("BYARD_WEBVIEW_PSS_CHILD").is_some() {
            let mut block = vec![1_u8; 16 * 1024 * 1024];
            for chunk in block.chunks_mut(4096) {
                chunk[0] = 42;
            }
            std::hint::black_box(&block);
            println!("BYARD_PSS_CHILD_READY");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            let mut buf = [0_u8; 1];
            let _ = std::io::stdin().read(&mut buf);
            std::hint::black_box(&block);
            return;
        }

        let self_pid = std::process::id();
        let self_pss = read_pss(Path::new("/proc"), self_pid).expect("self smaps_rollup");
        assert!(self_pss > 0);
        let tree_only_self = pss_of_tree(self_pid).expect("pss_of_tree(self)");
        assert!(tree_only_self >= self_pss);

        // Spawn from a worker thread so non-main tid /proc/<pid>/task/*/children is exercised.
        let exe = std::env::current_exe().expect("test executable");
        let mut child = std::thread::spawn(move || {
            Command::new(exe)
                .args([
                    "--exact",
                    "memory::tests::pss_of_tree_counts_live_child_process",
                    "--nocapture",
                ])
                .env("BYARD_WEBVIEW_PSS_CHILD", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("spawn child")
        })
        .join()
        .expect("join spawn thread");

        let mut stdout = BufReader::new(child.stdout.take().expect("child stdout"));
        let mut line = String::new();
        let mut ready = false;
        while stdout.read_line(&mut line).expect("read child stdout") > 0 {
            if line.trim() == "BYARD_PSS_CHILD_READY" {
                ready = true;
                break;
            }
            line.clear();
        }
        assert!(ready, "child did not signal readiness");

        let self_before = read_pss(Path::new("/proc"), self_pid).expect("self smaps_rollup");
        let tree_with_child = pss_of_tree(self_pid).expect("pss_of_tree with child");
        drop(child.stdin.take());
        let status = child.wait().expect("wait child");
        assert!(status.success());

        assert!(
            tree_with_child >= self_before + 8 * 1024 * 1024,
            "expected tree PSS ({tree_with_child}) to include child's 16 MiB allocation over parent PSS ({self_before})"
        );
    }
}

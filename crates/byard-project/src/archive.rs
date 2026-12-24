//! The package archive `byard publish` writes and `byard get` unpacks
//! (RFC-0008 D-H): a POSIX `ustar` stream of regular files, gzip-compressed.
//!
//! **Deterministic by construction.** Entries are sorted by path; every
//! header carries mode 0644, uid/gid 0, empty owner names and mtime 0; the
//! gzip header carries no name and mtime 0. The same package therefore
//! produces the same bytes on every machine, which is what lets a registry
//! name an archive by its hash and a lockfile pin it.
//!
//! Only what a package is made of is supported: regular files with relative
//! paths. Links, directories and devices are not written, and are refused on
//! read, as is any path that would land outside the destination.

use std::io::{Read, Write};
use std::path::{Component, Path};

use crate::error::ProjectError;

const BLOCK: usize = 512;

/// Packs `files` (relative path, contents) into a gzip-compressed ustar
/// archive. Paths use `/` and must fit ustar's 255-byte name.
pub fn pack(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, ProjectError> {
    write(files, |_| 0o644, flate2::Compression::best())
}

/// Packs a tree to be unpacked into a prefix (`byard bundle --archive`): as
/// [`pack`], except that the entries `executable` accepts carry mode 0755,
/// and the compression is the default level, because the tree holds a
/// program rather than a package of sources and `best` costs seconds on it
/// for a few percent. Still sorted and without times, so the same tree is the
/// same bytes.
pub fn pack_tree(
    files: &[(String, Vec<u8>)],
    executable: impl Fn(&str) -> bool,
) -> Result<Vec<u8>, ProjectError> {
    write(
        files,
        |path| if executable(path) { 0o755 } else { 0o644 },
        flate2::Compression::default(),
    )
}

fn write(
    files: &[(String, Vec<u8>)],
    mode: impl Fn(&str) -> u32,
    level: flate2::Compression,
) -> Result<Vec<u8>, ProjectError> {
    let mut sorted: Vec<&(String, Vec<u8>)> = files.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));

    let mut tar = Vec::new();
    for (path, bytes) in sorted {
        tar.extend_from_slice(&header(path, bytes.len(), mode(path))?);
        tar.extend_from_slice(bytes);
        tar.resize(tar.len().div_ceil(BLOCK) * BLOCK, 0);
    }
    // End of archive: two zero blocks.
    tar.resize(tar.len() + 2 * BLOCK, 0);

    let mut gz = flate2::GzBuilder::new().mtime(0).write(Vec::new(), level);
    gz.write_all(&tar)
        .map_err(|e| ProjectError::archive("", e.to_string()))?;
    gz.finish()
        .map_err(|e| ProjectError::archive("", e.to_string()))
}

/// Unpacks an archive written by [`pack`] into `dest`, returning the paths
/// it wrote.
pub fn unpack(archive: &[u8], dest: &Path) -> Result<Vec<String>, ProjectError> {
    let mut written = Vec::new();
    each_file(archive, |path, bytes| {
        let out = dest.join(&path);
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ProjectError::io(parent, e))?;
        }
        std::fs::write(&out, bytes).map_err(|e| ProjectError::io(&out, e))?;
        written.push(path);
        Ok(())
    })?;
    Ok(written)
}

/// The files of an archive, each with its path, without writing any.
///
/// # Errors
///
/// As [`unpack`], for bytes that are no archive or hold what one may not.
pub fn files(archive: &[u8]) -> Result<Vec<(String, Vec<u8>)>, ProjectError> {
    let mut files = Vec::new();
    each_file(archive, |path, bytes| {
        files.push((path, bytes.to_vec()));
        Ok(())
    })?;
    Ok(files)
}

fn each_file(
    archive: &[u8],
    mut found: impl FnMut(String, &[u8]) -> Result<(), ProjectError>,
) -> Result<(), ProjectError> {
    let mut tar = Vec::new();
    flate2::read::GzDecoder::new(archive)
        .read_to_end(&mut tar)
        .map_err(|e| ProjectError::archive("", format!("not a package archive: {e}")))?;

    let mut at = 0;
    while at + BLOCK <= tar.len() {
        let h = &tar[at..at + BLOCK];
        if h.iter().all(|&b| b == 0) {
            break;
        }
        let name = field_str(&h[0..100]);
        let prefix = field_str(&h[345..500]);
        let path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let size = octal(&h[124..136])
            .ok_or_else(|| ProjectError::archive(&path, format!("`{path}`: bad size")))?;
        let kind = h[156];
        if kind != b'0' && kind != 0 {
            return Err(ProjectError::archive(
                &path,
                format!("`{path}`: only regular files belong in a package"),
            ));
        }
        if !safe_relative(&path) {
            return Err(ProjectError::archive(
                &path,
                format!("`{path}`: a path outside the package"),
            ));
        }
        let start = at + BLOCK;
        let end = start + size;
        let bytes = tar.get(start..end).ok_or_else(|| {
            ProjectError::archive(&path, format!("`{path}`: archive is truncated"))
        })?;
        found(path, bytes)?;
        at = start + size.div_ceil(BLOCK) * BLOCK;
    }
    Ok(())
}

/// One ustar header for a regular file.
fn header(path: &str, size: usize, mode: u32) -> Result<[u8; BLOCK], ProjectError> {
    if !safe_relative(path) {
        return Err(ProjectError::archive(
            path,
            format!("`{path}`: a package path must be relative and inside it"),
        ));
    }
    let mut h = [0u8; BLOCK];
    // Split long paths at a `/` into ustar's 155-byte prefix and 100-byte name.
    let (prefix, name) = if path.len() <= 100 {
        ("", path)
    } else {
        let cut = path[..path.len().min(156)]
            .rfind('/')
            .filter(|&i| path.len() - i - 1 <= 100)
            .ok_or_else(|| {
                ProjectError::archive(path, format!("`{path}`: too long for a package archive"))
            })?;
        (&path[..cut], &path[cut + 1..])
    };
    h[..name.len()].copy_from_slice(name.as_bytes());
    put(&mut h[100..108], &format!("{mode:07o}"));
    put(&mut h[108..116], "0000000");
    put(&mut h[116..124], "0000000");
    put(&mut h[124..136], &format!("{size:011o}"));
    put(&mut h[136..148], "00000000000");
    h[156] = b'0';
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    // The checksum is taken with its own field read as spaces.
    h[148..156].fill(b' ');
    let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
    put(&mut h[148..156], &format!("{sum:06o}\0 "));
    Ok(h)
}

fn put(field: &mut [u8], text: &str) {
    field[..text.len()].copy_from_slice(text.as_bytes());
}

fn field_str(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

fn octal(field: &[u8]) -> Option<usize> {
    let text = field_str(field);
    usize::from_str_radix(text.trim(), 8).ok()
}

/// Relative, `/`-separated, and never climbing out of the destination.
fn safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("byard-archive-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_archive_is_read_without_writing_it() {
        let held = vec![("a/b.js".to_string(), b"b".to_vec()), ("c".into(), vec![])];
        assert_eq!(files(&pack(&held).unwrap()).unwrap(), held);
        assert!(files(b"no archive").is_err());
    }

    #[test]
    fn a_package_round_trips_byte_for_byte() {
        let long = format!("src/{}/deep.byd", "d".repeat(120));
        let files = vec![
            (
                "byard.toml".to_string(),
                b"[package]\nname = \"kit\"\n".to_vec(),
            ),
            ("src/a.byd".to_string(), b"View A() { Box {} }\n".to_vec()),
            (
                "fonts/x.ttf".to_string(),
                (0..=255u8).cycle().take(1500).collect(),
            ),
            (long.clone(), b"View D() {}".to_vec()),
            ("empty.txt".to_string(), Vec::new()),
        ];
        let archive = pack(&files).unwrap();
        let dir = scratch("roundtrip");
        let mut written = unpack(&archive, &dir).unwrap();
        written.sort();
        let mut names: Vec<String> = files.iter().map(|f| f.0.clone()).collect();
        names.sort();
        assert_eq!(written, names);
        for (path, bytes) in &files {
            assert_eq!(&std::fs::read(dir.join(path)).unwrap(), bytes, "{path}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The same files in any order are the same bytes: the property a
    /// content-addressed registry depends on.
    #[test]
    fn packing_is_deterministic() {
        let a = vec![
            ("b.byd".to_string(), b"B".to_vec()),
            ("a.byd".to_string(), b"A".to_vec()),
        ];
        let mut b = a.clone();
        b.reverse();
        assert_eq!(pack(&a).unwrap(), pack(&b).unwrap());
    }

    /// A tree for a prefix keeps its programs runnable, and is the same bytes
    /// however the files are ordered.
    #[test]
    fn a_tree_marks_its_programs_executable() {
        let files = vec![
            ("share/app/byard.toml".to_string(), b"x".to_vec()),
            ("bin/app".to_string(), b"#!/bin/sh\n".to_vec()),
        ];
        let archive = pack_tree(&files, |p| p.starts_with("bin/")).unwrap();
        let mut tar = Vec::new();
        flate2::read::GzDecoder::new(&archive[..])
            .read_to_end(&mut tar)
            .unwrap();
        // Sorted: `bin/app` first, then the data, each header's mode field.
        assert_eq!(field_str(&tar[0..100]), "bin/app");
        assert_eq!(field_str(&tar[100..108]), "0000755");
        let second = 2 * BLOCK;
        assert_eq!(
            field_str(&tar[second..second + 100]),
            "share/app/byard.toml"
        );
        assert_eq!(field_str(&tar[second + 100..second + 108]), "0000644");
        let mut reversed = files.clone();
        reversed.reverse();
        assert_eq!(
            archive,
            pack_tree(&reversed, |p| p.starts_with("bin/")).unwrap()
        );
        // Unpacking reads it as it reads a package.
        let dir = scratch("tree");
        let mut written = unpack(&archive, &dir).unwrap();
        written.sort();
        assert_eq!(written, ["bin/app", "share/app/byard.toml"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_path_outside_the_package_is_refused_both_ways() {
        assert!(pack(&[("../evil".to_string(), vec![1])]).is_err());
        assert!(pack(&[("/etc/evil".to_string(), vec![1])]).is_err());
        // A hand-made archive carrying `../evil` does not escape on unpack.
        let mut h = header("okay", 1, 0o644).unwrap();
        h[..100].fill(0);
        h[..7].copy_from_slice(b"../evil");
        h[148..156].fill(b' ');
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        put(&mut h[148..156], &format!("{sum:06o}\0 "));
        let mut tar = h.to_vec();
        tar.push(b'x');
        tar.resize(4 * BLOCK, 0);
        let mut gz = flate2::GzBuilder::new().write(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar).unwrap();
        let archive = gz.finish().unwrap();
        let dir = scratch("escape");
        let err = unpack(&archive, &dir.join("inner")).unwrap_err();
        assert!(matches!(err, ProjectError::Archive { .. }), "{err:?}");
        assert!(err.to_string().contains("outside"), "{err}");
        assert!(!dir.join("evil").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

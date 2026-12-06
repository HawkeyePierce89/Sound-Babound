//! The manifest of the signed Sound-Babound Mic driver bundle (format v1),
//! pure but for [`verify_tree`]'s reads.
//!
//! `write_driver_manifest` in `scripts/driver-common.sh` generates it from
//! the built bundle; `build.rs` (which includes this file through `#[path]`
//! to parse it, see `driver_embed.rs`) builds it into the executable, and
//! the app checks the bundled driver against it with [`verify_tree`]. The
//! root transaction enforces the same grammar.
//!
//! The text is ASCII lines, each ending in `\n`:
//!
//! - the header `sound-babound-mic-manifest 1`;
//! - one `arch <arm64|x86_64>` line per slice of the driver executable (at
//!   least one, none repeated);
//! - every entry below the bundle root (the root itself is implicit), in
//!   `LC_ALL=C` byte order of its relative path, as `dir <path>` or
//!   `file <path> <length> <sha256 hex>` (decimal length without leading
//!   zeros, 64 lowercase hex digits).
//!
//! A path is components joined by `/`, each matching
//! `[A-Za-z0-9_][A-Za-z0-9._+-]*` (so no `.`, `..`, leading dot or dash),
//! and every entry's parent directory is listed before it. At most
//! [`MAX_ENTRIES`] entries, and at most [`MAX_FILE_BYTES`] per file.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

/// The manifest's first line.
pub const HEADER: &str = "sound-babound-mic-manifest 1";

/// The most entries a manifest lists (the root not counted).
pub const MAX_ENTRIES: usize = 64;

/// The largest file a manifest lists, in bytes (32 MiB).
pub const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;

/// An architecture of the driver executable's slices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    Arm64,
    X86_64,
}

impl Arch {
    /// The name `lipo -archs` gives and the manifest uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Arch::Arm64 => "arm64",
            Arch::X86_64 => "x86_64",
        }
    }

    fn parse(text: &str) -> Option<Arch> {
        match text {
            "arm64" => Some(Arch::Arm64),
            "x86_64" => Some(Arch::X86_64),
            _ => None,
        }
    }
}

/// One entry below the bundle root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Dir(String),
    File {
        path: String,
        len: u64,
        sha256: [u8; 32],
    },
}

impl Entry {
    /// The entry's path relative to the bundle root.
    pub fn path(&self) -> &str {
        match self {
            Entry::Dir(path) | Entry::File { path, .. } => path,
        }
    }
}

/// A parsed manifest: the executable's slices and the bundle's entries in
/// order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub archs: Vec<Arch>,
    pub entries: Vec<Entry>,
}

/// Why a text is not a v1 manifest, naming the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError(pub String);

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ManifestError {}

impl Manifest {
    /// Parses a v1 manifest, enforcing the grammar, the order, the listed
    /// parents and the limits.
    pub fn parse(text: &str) -> Result<Manifest, ManifestError> {
        let body = text
            .strip_suffix('\n')
            .ok_or_else(|| ManifestError("the manifest does not end with a newline".to_owned()))?;
        let mut lines = body.split('\n').enumerate().map(|(i, line)| (i + 1, line));
        match lines.next() {
            Some((_, HEADER)) => {}
            _ => return Err(ManifestError(format!("line 1 is not `{HEADER}`"))),
        }

        let mut archs = Vec::new();
        let mut entries: Vec<Entry> = Vec::new();
        let mut dirs: Vec<&str> = Vec::new();
        for (number, line) in lines {
            let fail = |what: &str| ManifestError(format!("line {number}: {what}: {line:?}"));
            let words: Vec<&str> = line.split(' ').collect();
            match words.as_slice() {
                ["arch", name] => {
                    if !entries.is_empty() {
                        return Err(fail("an `arch` line after the entries"));
                    }
                    let arch = Arch::parse(name).ok_or_else(|| fail("an unknown architecture"))?;
                    if archs.contains(&arch) {
                        return Err(fail("a repeated architecture"));
                    }
                    archs.push(arch);
                }
                ["dir", path] | ["file", path, _, _] => {
                    if archs.is_empty() {
                        return Err(fail("an entry before any `arch` line"));
                    }
                    if !path_ok(path) {
                        return Err(fail("an unsafe path"));
                    }
                    if let Some(last) = entries.last()
                        && last.path().as_bytes() >= path.as_bytes()
                    {
                        return Err(fail("an entry out of byte order (or repeated)"));
                    }
                    if let Some((parent, _)) = path.rsplit_once('/')
                        && !dirs.contains(&parent)
                    {
                        return Err(fail("an entry whose parent directory is not listed"));
                    }
                    if entries.len() == MAX_ENTRIES {
                        return Err(fail(&format!("more than {MAX_ENTRIES} entries")));
                    }
                    let entry = match words.as_slice() {
                        ["file", _, len, sha256] => {
                            let len = parse_len(len).ok_or_else(|| fail("a malformed length"))?;
                            if len > MAX_FILE_BYTES {
                                return Err(fail(&format!(
                                    "a file larger than {MAX_FILE_BYTES} bytes"
                                )));
                            }
                            let sha256 =
                                parse_sha256(sha256).ok_or_else(|| fail("a malformed SHA-256"))?;
                            Entry::File {
                                path: (*path).to_owned(),
                                len,
                                sha256,
                            }
                        }
                        _ => {
                            dirs.push(path);
                            Entry::Dir((*path).to_owned())
                        }
                    };
                    entries.push(entry);
                }
                _ => return Err(fail("not a manifest line")),
            }
        }
        if archs.is_empty() {
            return Err(ManifestError("the manifest has no `arch` line".to_owned()));
        }
        Ok(Manifest { archs, entries })
    }

    /// The v1 text, which [`Manifest::parse`] reads back unchanged (the
    /// generator is `write_driver_manifest`; the tests check the round
    /// trip).
    #[cfg(test)]
    pub fn format(&self) -> String {
        let mut text = format!("{HEADER}\n");
        for arch in &self.archs {
            text.push_str(&format!("arch {}\n", arch.as_str()));
        }
        for entry in &self.entries {
            match entry {
                Entry::Dir(path) => text.push_str(&format!("dir {path}\n")),
                Entry::File { path, len, sha256 } => {
                    text.push_str(&format!("file {path} {len} {}\n", hex(sha256)));
                }
            }
        }
        text
    }
}

/// Whether the manifest's driver has a slice the machine runs natively.
pub fn qualifies(manifest: &Manifest, native: Arch) -> bool {
    manifest.archs.contains(&native)
}

/// Whether `path` is components matching `[A-Za-z0-9_][A-Za-z0-9._+-]*`
/// joined by `/`.
pub fn path_ok(path: &str) -> bool {
    path.split('/').all(|component| {
        let mut bytes = component.bytes();
        bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric() || first == b'_')
            && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
    })
}

fn parse_len(text: &str) -> Option<u64> {
    let canonical = text == "0" || (!text.starts_with('0') && !text.is_empty());
    if !canonical || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn parse_sha256(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (byte, pair) in out.iter_mut().zip(bytes.chunks(2)) {
        let high = lower_hex_digit(*pair.first()?)?;
        let low = lower_hex_digit(*pair.get(1)?)?;
        *byte = (high << 4) | low;
    }
    Some(out)
}

fn lower_hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// How a tree on disk differs from its manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MismatchKind {
    /// The manifest lists it, the tree lacks it.
    Missing,
    /// The tree has it, the manifest does not list it.
    Extra,
    /// A directory where the manifest lists a file, or the other way round.
    TypeChanged,
    /// A symbolic link (never followed).
    Link,
    /// Neither a regular file nor a directory (a FIFO, a socket, a device).
    Special,
    /// The file's length differs from the manifest's (checked before
    /// reading).
    Length { expected: u64, actual: u64 },
    /// The file had more bytes than its length when read (it grew).
    Oversized,
    /// The file's SHA-256 differs.
    Digest,
    /// The entry could not be read.
    Io(String),
}

/// The first difference found, naming the entry (`""` is the bundle root).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub path: String,
    pub kind: MismatchKind,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            f.write_str("the bundle root: ")?;
        } else {
            write!(f, "{}: ", self.path)?;
        }
        match &self.kind {
            MismatchKind::Missing => f.write_str("missing"),
            MismatchKind::Extra => f.write_str("not in the manifest"),
            MismatchKind::TypeChanged => f.write_str("of another type than the manifest's"),
            MismatchKind::Link => f.write_str("a symbolic link"),
            MismatchKind::Special => f.write_str("not a regular file or directory"),
            MismatchKind::Length { expected, actual } => {
                write!(f, "{actual} bytes, the manifest says {expected}")
            }
            MismatchKind::Oversized => f.write_str("longer than the manifest's length"),
            MismatchKind::Digest => f.write_str("its SHA-256 differs from the manifest's"),
            MismatchKind::Io(error) => write!(f, "cannot be read: {error}"),
        }
    }
}

impl std::error::Error for Mismatch {}

fn mismatch(path: &str, kind: MismatchKind) -> Mismatch {
    Mismatch {
        path: path.to_owned(),
        kind,
    }
}

/// Checks the tree at `root` against `manifest`: the same entries, types,
/// lengths and SHA-256 digests, and nothing else. It never follows a link:
/// every entry is looked at through `symlink_metadata`, and a link or a
/// special file anywhere fails. A file's length is checked before it is
/// read, and the read is bounded to its length + 1.
pub fn verify_tree(root: &Path, manifest: &Manifest) -> Result<(), Mismatch> {
    let metadata =
        fs::symlink_metadata(root).map_err(|e| mismatch("", io_kind(&e, MismatchKind::Missing)))?;
    if metadata.file_type().is_symlink() {
        return Err(mismatch("", MismatchKind::Link));
    }
    if !metadata.is_dir() {
        return Err(mismatch("", MismatchKind::TypeChanged));
    }
    let wanted: BTreeMap<&str, &Entry> = manifest
        .entries
        .iter()
        .map(|entry| (entry.path(), entry))
        .collect();
    let mut seen = 0;
    walk(root, "", &wanted, &mut seen)?;
    if seen != wanted.len() {
        // Every entry seen was in the manifest, so one it lists is missing:
        // the first in order that does not exist.
        for path in wanted.keys() {
            if fs::symlink_metadata(root.join(path)).is_err() {
                return Err(mismatch(path, MismatchKind::Missing));
            }
        }
        return Err(mismatch("", MismatchKind::Missing));
    }
    Ok(())
}

fn io_kind(error: &io::Error, not_found: MismatchKind) -> MismatchKind {
    if error.kind() == io::ErrorKind::NotFound {
        not_found
    } else {
        MismatchKind::Io(error.to_string())
    }
}

/// Checks the directory `dir` (at `rel` below the root) and below, in
/// name order, counting the manifest entries met in `seen`.
fn walk(
    dir: &Path,
    rel: &str,
    wanted: &BTreeMap<&str, &Entry>,
    seen: &mut usize,
) -> Result<(), Mismatch> {
    let read = fs::read_dir(dir).map_err(|e| mismatch(rel, MismatchKind::Io(e.to_string())))?;
    let mut names = Vec::new();
    for item in read {
        let item = item.map_err(|e| mismatch(rel, MismatchKind::Io(e.to_string())))?;
        names.push(item.file_name());
    }
    names.sort();
    for name in names {
        let shown = name.to_string_lossy();
        let path = if rel.is_empty() {
            shown.into_owned()
        } else {
            format!("{rel}/{shown}")
        };
        let full = dir.join(&name);
        let metadata = fs::symlink_metadata(&full)
            .map_err(|e| mismatch(&path, io_kind(&e, MismatchKind::Missing)))?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            return Err(mismatch(&path, MismatchKind::Link));
        }
        if !file_type.is_dir() && !file_type.is_file() {
            return Err(mismatch(&path, MismatchKind::Special));
        }
        // A name that is not UTF-8 is never in the manifest.
        let entry = name
            .to_str()
            .and_then(|_| wanted.get(path.as_str()))
            .ok_or_else(|| mismatch(&path, MismatchKind::Extra))?;
        *seen += 1;
        match entry {
            Entry::Dir(_) if file_type.is_dir() => walk(&full, &path, wanted, seen)?,
            Entry::File { len, sha256, .. } if file_type.is_file() => {
                if metadata.len() != *len {
                    return Err(mismatch(
                        &path,
                        MismatchKind::Length {
                            expected: *len,
                            actual: metadata.len(),
                        },
                    ));
                }
                let file = fs::File::open(&full)
                    .map_err(|e| mismatch(&path, io_kind(&e, MismatchKind::Missing)))?;
                let digest = bounded_digest(file, *len).map_err(|kind| mismatch(&path, kind))?;
                if digest != *sha256 {
                    return Err(mismatch(&path, MismatchKind::Digest));
                }
            }
            _ => return Err(mismatch(&path, MismatchKind::TypeChanged)),
        }
    }
    Ok(())
}

/// The SHA-256 of exactly `len` bytes from `reader`, reading at most
/// `len + 1`: more is [`MismatchKind::Oversized`], fewer a length
/// mismatch.
fn bounded_digest(reader: impl Read, len: u64) -> Result<[u8; 32], MismatchKind> {
    let mut limited = reader.take(len.saturating_add(1));
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = match limited.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(MismatchKind::Io(e.to_string())),
        };
        total = total.saturating_add(n as u64);
        if total > len {
            return Err(MismatchKind::Oversized);
        }
        hasher.update(buf.get(..n).unwrap_or_default());
    }
    if total != len {
        return Err(MismatchKind::Length {
            expected: len,
            actual: total,
        });
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(hasher.finalize().as_slice());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::path::PathBuf;

    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/driver-fixture")
    }

    fn fixture_manifest() -> Manifest {
        let text = fs::read_to_string(fixture_dir().join("manifest.txt")).unwrap();
        Manifest::parse(&text).unwrap()
    }

    fn copy_tree(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for item in fs::read_dir(from).unwrap() {
            let item = item.unwrap();
            let target = to.join(item.file_name());
            if item.file_type().unwrap().is_dir() {
                copy_tree(&item.path(), &target);
            } else {
                fs::copy(item.path(), &target).unwrap();
            }
        }
    }

    /// A copy of the fixture bundle in a temp dir.
    fn fixture_copy(tag: &str) -> (TempDir, PathBuf) {
        let dir = TempDir::new(tag);
        let bundle = dir.path().join("Fixture.driver");
        copy_tree(&fixture_dir().join("Fixture.driver"), &bundle);
        (dir, bundle)
    }

    const DIGEST: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

    fn text(lines: &[&str]) -> String {
        let mut text = String::new();
        for line in lines {
            text.push_str(line);
            text.push('\n');
        }
        text
    }

    fn sample() -> String {
        text(&[
            HEADER,
            "arch arm64",
            "arch x86_64",
            "dir Contents",
            &format!("file Contents/Info.plist 4 {DIGEST}"),
            "dir Contents/MacOS",
            &format!("file Contents/MacOS/A_b-c+d.1 0 {DIGEST}"),
            "dir Contents/Resources",
        ])
    }

    #[test]
    fn a_manifest_round_trips() {
        let text = sample();
        let manifest = Manifest::parse(&text).unwrap();
        assert_eq!(manifest.archs, vec![Arch::Arm64, Arch::X86_64]);
        assert_eq!(manifest.entries.len(), 5);
        assert_eq!(
            manifest.entries[1],
            Entry::File {
                path: "Contents/Info.plist".to_owned(),
                len: 4,
                sha256: parse_sha256(DIGEST).unwrap(),
            }
        );
        assert_eq!(manifest.format(), text);
        assert_eq!(Manifest::parse(&manifest.format()).unwrap(), manifest);
    }

    #[test]
    fn byte_order_puts_a_dot_before_a_slash() {
        // `.` (0x2e) sorts before `/` (0x2f), as `LC_ALL=C sort` does.
        let text = text(&[
            HEADER,
            "arch arm64",
            "dir a",
            "dir a.b",
            "dir a/b",
            "dir a0",
        ]);
        assert!(Manifest::parse(&text).is_ok());
    }

    #[test]
    fn every_grammar_refusal() {
        let file = |path: &str| format!("file {path} 4 {DIGEST}");
        let cases: Vec<(String, &str)> = vec![
            ("".to_owned(), "newline"),
            (format!("{HEADER}\narch arm64"), "newline"),
            (
                text(&["sound-babound-mic-manifest 2", "arch arm64"]),
                "line 1",
            ),
            (text(&["arch arm64"]), "line 1"),
            (text(&[HEADER]), "no `arch`"),
            (text(&[HEADER, "arch ppc"]), "unknown architecture"),
            (
                text(&[HEADER, "arch arm64", "arch arm64"]),
                "repeated architecture",
            ),
            (text(&[HEADER, "dir a"]), "before any `arch`"),
            (
                text(&[HEADER, "arch arm64", "dir a", "arch x86_64"]),
                "after the entries",
            ),
            (text(&[HEADER, "arch arm64", ""]), "not a manifest line"),
            (
                text(&[HEADER, "arch arm64", "dir  a"]),
                "not a manifest line",
            ),
            (
                text(&[HEADER, "arch arm64", "dir a "]),
                "not a manifest line",
            ),
            (
                text(&[HEADER, "arch arm64", "link a b"]),
                "not a manifest line",
            ),
            (
                text(&[HEADER, "arch arm64", "file a 4"]),
                "not a manifest line",
            ),
            (format!("{HEADER}\r\narch arm64\n"), "line 1"),
            (text(&[HEADER, "arch arm64\r"]), "unknown architecture"),
            (text(&[HEADER, "arch arm64", "dir ."]), "unsafe path"),
            (text(&[HEADER, "arch arm64", "dir .."]), "unsafe path"),
            (text(&[HEADER, "arch arm64", "dir .hidden"]), "unsafe path"),
            (text(&[HEADER, "arch arm64", "dir -flag"]), "unsafe path"),
            (text(&[HEADER, "arch arm64", "dir /abs"]), "unsafe path"),
            (text(&[HEADER, "arch arm64", "dir a/"]), "unsafe path"),
            (
                text(&[HEADER, "arch arm64", "dir a", "dir a//b"]),
                "unsafe path",
            ),
            (
                text(&[HEADER, "arch arm64", "dir a", "dir a/../b"]),
                "unsafe path",
            ),
            (text(&[HEADER, "arch arm64", "dir a\tb"]), "unsafe path"),
            (
                text(&[HEADER, "arch arm64", "dir caf\u{e9}"]),
                "unsafe path",
            ),
            (text(&[HEADER, "arch arm64", "dir a:b"]), "unsafe path"),
            (text(&[HEADER, "arch arm64", "dir a\\b"]), "unsafe path"),
            (
                text(&[HEADER, "arch arm64", &format!("file a 04 {DIGEST}")]),
                "malformed length",
            ),
            (
                text(&[HEADER, "arch arm64", &format!("file a -4 {DIGEST}")]),
                "malformed length",
            ),
            (
                text(&[HEADER, "arch arm64", &format!("file a +4 {DIGEST}")]),
                "malformed length",
            ),
            (
                text(&[
                    HEADER,
                    "arch arm64",
                    &format!("file a 99999999999999999999 {DIGEST}"),
                ]),
                "malformed length",
            ),
            (
                text(&[
                    HEADER,
                    "arch arm64",
                    &format!("file a 4 {}", DIGEST.to_uppercase()),
                ]),
                "malformed SHA-256",
            ),
            (
                text(&[HEADER, "arch arm64", &format!("file a 4 {}", &DIGEST[1..])]),
                "malformed SHA-256",
            ),
            (
                text(&[HEADER, "arch arm64", &format!("file a 4 {DIGEST}0")]),
                "malformed SHA-256",
            ),
            (
                text(&[HEADER, "arch arm64", &format!("file a 4 {}g", &DIGEST[1..])]),
                "malformed SHA-256",
            ),
        ];
        for (text, want) in cases {
            let error = Manifest::parse(&text).unwrap_err();
            assert!(error.0.contains(want), "{text:?}: {error}");
        }
        // The text names the line.
        let error = Manifest::parse(&text(&[HEADER, "arch arm64", &file("..")])).unwrap_err();
        assert!(error.0.starts_with("line 3:"), "{error}");
    }

    #[test]
    fn entries_must_be_in_byte_order_without_repeats() {
        for lines in [
            vec![HEADER, "arch arm64", "dir b", "dir a"],
            vec![HEADER, "arch arm64", "dir a", "dir a"],
            vec![HEADER, "arch arm64", "dir a", "dir a/b", "dir a"],
            vec![HEADER, "arch arm64", "dir a0", "dir a.b"],
            // Upper case sorts before lower case in byte order.
            vec![HEADER, "arch arm64", "dir a", "dir B"],
        ] {
            let error = Manifest::parse(&text(&lines)).unwrap_err();
            assert!(error.0.contains("byte order"), "{lines:?}: {error}");
        }
        let file_twice = text(&[HEADER, "arch arm64", &format!("file a 4 {DIGEST}"), "dir a"]);
        assert!(
            Manifest::parse(&file_twice)
                .unwrap_err()
                .0
                .contains("byte order")
        );
    }

    #[test]
    fn every_entry_needs_its_parent_listed_as_a_directory() {
        let missing = text(&[HEADER, "arch arm64", "dir a", "dir a/b/c"]);
        assert!(
            Manifest::parse(&missing)
                .unwrap_err()
                .0
                .contains("parent directory")
        );
        let file_parent = text(&[
            HEADER,
            "arch arm64",
            &format!("file a 4 {DIGEST}"),
            &format!("file a/b 4 {DIGEST}"),
        ]);
        assert!(
            Manifest::parse(&file_parent)
                .unwrap_err()
                .0
                .contains("parent directory")
        );
        let orphan_file = text(&[HEADER, "arch arm64", &format!("file x/y 4 {DIGEST}")]);
        assert!(
            Manifest::parse(&orphan_file)
                .unwrap_err()
                .0
                .contains("parent directory")
        );
    }

    #[test]
    fn the_limits_hold() {
        let names: Vec<String> = (0..=MAX_ENTRIES).map(|i| format!("d{i:03}")).collect();
        let mut lines = vec![HEADER.to_owned(), "arch arm64".to_owned()];
        lines.extend(
            names
                .iter()
                .take(MAX_ENTRIES)
                .map(|name| format!("dir {name}")),
        );
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        assert_eq!(
            Manifest::parse(&text(&refs)).unwrap().entries.len(),
            MAX_ENTRIES
        );
        lines.push(format!("dir {}", names[MAX_ENTRIES]));
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        assert!(
            Manifest::parse(&text(&refs))
                .unwrap_err()
                .0
                .contains("more than 64 entries")
        );

        let at_limit = text(&[
            HEADER,
            "arch arm64",
            &format!("file a {MAX_FILE_BYTES} {DIGEST}"),
        ]);
        assert!(Manifest::parse(&at_limit).is_ok());
        let over = text(&[
            HEADER,
            "arch arm64",
            &format!("file a {} {DIGEST}", MAX_FILE_BYTES + 1),
        ]);
        assert!(
            Manifest::parse(&over)
                .unwrap_err()
                .0
                .contains("larger than")
        );
    }

    #[test]
    fn qualifies_needs_the_native_slice() {
        let both = Manifest::parse(&sample()).unwrap();
        assert!(qualifies(&both, Arch::Arm64));
        assert!(qualifies(&both, Arch::X86_64));
        let intel = Manifest::parse(&text(&[HEADER, "arch x86_64"])).unwrap();
        assert!(!qualifies(&intel, Arch::Arm64));
        assert!(qualifies(&intel, Arch::X86_64));
    }

    #[test]
    fn the_checked_in_fixture_verifies() {
        let manifest = fixture_manifest();
        assert_eq!(manifest.entries.len(), 4);
        verify_tree(&fixture_dir().join("Fixture.driver"), &manifest).unwrap();
        let (_dir, bundle) = fixture_copy("manifest-copy");
        verify_tree(&bundle, &manifest).unwrap();
    }

    #[test]
    fn a_changed_byte_is_a_digest_mismatch() {
        let (_dir, bundle) = fixture_copy("manifest-byte");
        let path = bundle.join("Contents/MacOS/Fixture");
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] ^= 1;
        fs::write(&path, bytes).unwrap();
        assert_eq!(
            verify_tree(&bundle, &fixture_manifest()).unwrap_err(),
            mismatch("Contents/MacOS/Fixture", MismatchKind::Digest)
        );
    }

    #[test]
    fn an_extra_entry_is_refused() {
        let (_dir, bundle) = fixture_copy("manifest-extra");
        fs::write(bundle.join("Contents/Resources"), "x").unwrap();
        assert_eq!(
            verify_tree(&bundle, &fixture_manifest()).unwrap_err(),
            mismatch("Contents/Resources", MismatchKind::Extra)
        );
        let (_dir, bundle) = fixture_copy("manifest-hidden");
        fs::write(bundle.join(".DS_Store"), "x").unwrap();
        assert_eq!(
            verify_tree(&bundle, &fixture_manifest()).unwrap_err(),
            mismatch(".DS_Store", MismatchKind::Extra)
        );
        let (_dir, bundle) = fixture_copy("manifest-extra-dir");
        fs::create_dir(bundle.join("Contents/MacOS/sub")).unwrap();
        assert_eq!(
            verify_tree(&bundle, &fixture_manifest()).unwrap_err(),
            mismatch("Contents/MacOS/sub", MismatchKind::Extra)
        );
    }

    #[test]
    fn a_missing_entry_is_refused() {
        let (_dir, bundle) = fixture_copy("manifest-missing");
        fs::remove_file(bundle.join("Contents/Info.plist")).unwrap();
        assert_eq!(
            verify_tree(&bundle, &fixture_manifest()).unwrap_err(),
            mismatch("Contents/Info.plist", MismatchKind::Missing)
        );
        let (dir, bundle) = fixture_copy("manifest-no-root");
        assert_eq!(
            verify_tree(&dir.path().join("Other.driver"), &fixture_manifest()).unwrap_err(),
            mismatch("", MismatchKind::Missing)
        );
        fs::remove_dir_all(&bundle).unwrap();
        fs::write(&bundle, "x").unwrap();
        assert_eq!(
            verify_tree(&bundle, &fixture_manifest()).unwrap_err(),
            mismatch("", MismatchKind::TypeChanged)
        );
    }

    #[test]
    fn a_directory_turned_into_a_file_is_a_type_change() {
        let (_dir, bundle) = fixture_copy("manifest-type");
        fs::remove_dir_all(bundle.join("Contents/MacOS")).unwrap();
        fs::write(bundle.join("Contents/MacOS"), "x").unwrap();
        assert_eq!(
            verify_tree(&bundle, &fixture_manifest()).unwrap_err(),
            mismatch("Contents/MacOS", MismatchKind::TypeChanged)
        );
        let (_dir, bundle) = fixture_copy("manifest-type-file");
        fs::remove_file(bundle.join("Contents/Info.plist")).unwrap();
        fs::create_dir(bundle.join("Contents/Info.plist")).unwrap();
        assert_eq!(
            verify_tree(&bundle, &fixture_manifest()).unwrap_err(),
            mismatch("Contents/Info.plist", MismatchKind::TypeChanged)
        );
    }

    #[test]
    fn a_longer_or_shorter_file_fails_before_it_is_read() {
        let (_dir, bundle) = fixture_copy("manifest-length");
        let path = bundle.join("Contents/MacOS/Fixture");
        let mut bytes = fs::read(&path).unwrap();
        let len = bytes.len() as u64;
        bytes.extend_from_slice(b"more");
        fs::write(&path, &bytes).unwrap();
        assert_eq!(
            verify_tree(&bundle, &fixture_manifest()).unwrap_err(),
            mismatch(
                "Contents/MacOS/Fixture",
                MismatchKind::Length {
                    expected: len,
                    actual: len + 4
                }
            )
        );
        fs::write(&path, &bytes[..1]).unwrap();
        assert_eq!(
            verify_tree(&bundle, &fixture_manifest()).unwrap_err(),
            mismatch(
                "Contents/MacOS/Fixture",
                MismatchKind::Length {
                    expected: len,
                    actual: 1
                }
            )
        );
    }

    #[test]
    fn reads_are_bounded_to_the_length_plus_one() {
        // A reader that never ends stands in for a file that grew after its
        // length was checked (or a FIFO swapped in).
        assert_eq!(
            bounded_digest(io::repeat(7), 10).unwrap_err(),
            MismatchKind::Oversized
        );
        assert_eq!(
            bounded_digest(&b"abc"[..], 4).unwrap_err(),
            MismatchKind::Length {
                expected: 4,
                actual: 3
            }
        );
        let digest = bounded_digest(&b"test"[..], 4).unwrap();
        assert_eq!(hex(&digest), DIGEST);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_refused_and_never_followed() {
        use std::os::unix::fs::symlink;
        let (_dir, bundle) = fixture_copy("manifest-link");
        let path = bundle.join("Contents/Info.plist");
        let real = bundle.join("../Info.plist");
        fs::rename(&path, &real).unwrap();
        symlink(&real, &path).unwrap();
        assert_eq!(
            verify_tree(&bundle, &fixture_manifest()).unwrap_err(),
            mismatch("Contents/Info.plist", MismatchKind::Link)
        );
        let (dir, bundle) = fixture_copy("manifest-root-link");
        let link = dir.path().join("Link.driver");
        symlink(&bundle, &link).unwrap();
        assert_eq!(
            verify_tree(&link, &fixture_manifest()).unwrap_err(),
            mismatch("", MismatchKind::Link)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_being_opened() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let (_dir, bundle) = fixture_copy("manifest-fifo");
        let path = bundle.join("Contents/MacOS/Fixture");
        fs::remove_file(&path).unwrap();
        let c_path = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        assert_eq!(
            verify_tree(&bundle, &fixture_manifest()).unwrap_err(),
            mismatch("Contents/MacOS/Fixture", MismatchKind::Special)
        );
    }

    #[test]
    fn a_mismatch_names_the_entry() {
        assert_eq!(
            mismatch("Contents/MacOS", MismatchKind::Extra).to_string(),
            "Contents/MacOS: not in the manifest"
        );
        assert_eq!(
            mismatch("", MismatchKind::Link).to_string(),
            "the bundle root: a symbolic link"
        );
    }
}

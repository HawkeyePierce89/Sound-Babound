//! The driver pack's extraction and verification, over [`InstallerOs`].
//!
//! [`extract`] writes every entry of the pack into the attempt directory,
//! refusing any name that could land outside it or mean something else on
//! Windows, link entries, names that collide once case is ignored, and packs
//! with too many entries or too many expanded bytes. [`lock_and_verify`]
//! then locks the directories and opens every extracted file through a
//! locked handle, and compares each one, through that handle, byte for byte
//! with its pack entry. What it returns keeps every handle, so the verified
//! files cannot change until the install is over.

use std::collections::HashMap;
use std::fmt;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use zip::ZipArchive;

use super::os_error::OsError;
use super::{InstallerOs, LockedFile};
use crate::lang::Lang;
use crate::text::Text;

/// The most entries a pack may have (pack 46 has 31 files).
pub const MAX_ENTRIES: usize = 128;

/// The most bytes a pack may expand to in all, counted as they are read,
/// never from the declared sizes (pack 46 expands to 3 475 230 bytes, so
/// about 4.8× headroom).
pub const MAX_EXPANDED: u64 = 16 * 1024 * 1024;

/// The extraction limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_entries: usize,
    pub max_expanded: u64,
}

impl Limits {
    /// The limits for the driver pack.
    pub const PACK: Limits = Limits {
        max_entries: MAX_ENTRIES,
        max_expanded: MAX_EXPANDED,
    };
}

/// What an extracted entry is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryKind {
    /// A file, the pack's entry `index`.
    File { index: usize },
    /// A directory, named by an entry or implied by a file's path.
    Dir,
}

/// One extracted file or directory, in creation order (a directory always
/// comes before what it holds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The name inside the pack, with `/` separators.
    pub name: String,
    /// Where it was written.
    pub path: PathBuf,
    pub kind: EntryKind,
}

/// Why a name is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameProblem {
    NotUtf8,
    Empty,
    Absolute,
    DrivePrefix,
    ParentDir,
    CurrentDir,
    EmptyComponent,
    /// A `:`, which names an alternate data stream on NTFS.
    Colon,
    TrailingDotOrSpace,
    ForbiddenChar(char),
    /// A DOS device name such as `CON` or `NUL`.
    ReservedName,
}

impl NameProblem {
    /// The problem as a UI text.
    pub fn text(&self) -> Text {
        match self {
            NameProblem::NotUtf8 => Text::NameNotUtf8,
            NameProblem::Empty => Text::NameEmpty,
            NameProblem::Absolute => Text::NameAbsolute,
            NameProblem::DrivePrefix => Text::NameDrivePrefix,
            NameProblem::ParentDir => Text::NameParentDir,
            NameProblem::CurrentDir => Text::NameCurrentDir,
            NameProblem::EmptyComponent => Text::NameEmptyComponent,
            NameProblem::Colon => Text::NameColon,
            NameProblem::TrailingDotOrSpace => Text::NameTrailingDotOrSpace,
            NameProblem::ForbiddenChar(ch) => Text::NameForbiddenChar { ch: *ch },
            NameProblem::ReservedName => Text::NameReserved,
        }
    }
}

impl fmt::Display for NameProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

/// Why a pack was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackError {
    NotAnArchive(String),
    TooManyEntries {
        count: usize,
        max: usize,
    },
    TooLarge {
        max: u64,
    },
    UnsafeName {
        name: String,
        problem: NameProblem,
    },
    Link(String),
    Collision {
        name: String,
        other: String,
    },
    Unreadable {
        name: String,
        error: String,
    },
    /// An extracted file no longer matches its pack entry.
    Modified(String),
    /// The pack has no setup program of that name.
    MissingSetup(String),
}

impl PackError {
    /// The error as a UI text: the entry names and the zip or io detail as
    /// they are.
    pub fn text(&self) -> Text {
        match self {
            PackError::NotAnArchive(detail) => Text::PackNotAnArchive {
                detail: detail.clone(),
            },
            PackError::TooManyEntries { count, max } => Text::PackTooManyEntries {
                count: *count,
                max: *max,
            },
            PackError::TooLarge { max } => Text::PackTooLarge { max: *max },
            PackError::UnsafeName { name, problem } => Text::PackUnsafeName {
                name: name.clone(),
                problem: Box::new(problem.text()),
            },
            PackError::Link(name) => Text::PackLink { name: name.clone() },
            PackError::Collision { name, other } => Text::PackCollision {
                other: other.clone(),
                name: name.clone(),
            },
            PackError::Unreadable { name, error } => Text::PackUnreadable {
                name: name.clone(),
                error: error.clone(),
            },
            PackError::Modified(name) => Text::PackModified { name: name.clone() },
            PackError::MissingSetup(name) => Text::PackMissingSetup { name: name.clone() },
        }
    }
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

impl std::error::Error for PackError {}

/// Why [`extract`] or [`lock_and_verify`] failed: the pack was refused, or
/// an OS call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractError {
    Pack(PackError),
    Os(OsError),
}

impl From<PackError> for ExtractError {
    fn from(error: PackError) -> ExtractError {
        ExtractError::Pack(error)
    }
}

impl From<OsError> for ExtractError {
    fn from(error: OsError) -> ExtractError {
        ExtractError::Os(error)
    }
}

impl fmt::Display for ExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExtractError::Pack(error) => error.fmt(f),
            ExtractError::Os(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ExtractError {}

/// The verified extraction: holds the directory locks and every file's
/// locked handle until it drops.
pub struct Verified {
    _dir_locks: Vec<Box<dyn Send>>,
    _files: Vec<Box<dyn LockedFile>>,
    /// The extracted setup program.
    pub setup: PathBuf,
}

impl fmt::Debug for Verified {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Verified")
            .field("dir_locks", &self._dir_locks.len())
            .field("files", &self._files.len())
            .field("setup", &self.setup)
            .finish()
    }
}

/// Extracts the whole pack into `dir`, which must exist and be empty.
/// Directories are created with [`InstallerOs::create_private_dir`], files
/// with [`InstallerOs::write_new`]. On an error, what was written stays: the
/// caller removes `dir`.
pub fn extract(
    os: &dyn InstallerOs,
    pack: &[u8],
    dir: &Path,
    limits: Limits,
) -> Result<Vec<Entry>, ExtractError> {
    let mut archive = open(pack)?;
    if archive.len() > limits.max_entries {
        return Err(PackError::TooManyEntries {
            count: archive.len(),
            max: limits.max_entries,
        }
        .into());
    }
    let mut names = Names::default();
    let mut entries = Vec::new();
    let mut budget = limits.max_expanded;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(|e| PackError::Unreadable {
            name: format!("#{index}"),
            error: e.to_string(),
        })?;
        let decoded = file.name().ok().map(|n| n.into_owned());
        let name = entry_name(file.name_raw(), decoded.as_deref()).map_err(|problem| {
            PackError::UnsafeName {
                name: String::from_utf8_lossy(file.name_raw()).into_owned(),
                problem,
            }
        })?;
        let (components, is_dir) = split_name(&name).map_err(|problem| PackError::UnsafeName {
            name: name.clone(),
            problem,
        })?;
        if is_link(
            file.unix_mode(),
            file.is_symlink(),
            file.external_attributes(),
        ) {
            return Err(PackError::Link(name).into());
        }

        let mut relative = String::new();
        let mut path = dir.to_path_buf();
        for (i, component) in components.iter().enumerate() {
            if i > 0 {
                relative.push('/');
            }
            relative.push_str(component);
            path.push(component);
            let last = i + 1 == components.len();
            if last && !is_dir {
                names.add_file(&relative)?;
            } else if names.add_dir(&relative)? {
                os.create_private_dir(&path)?;
                entries.push(Entry {
                    name: relative.clone(),
                    path: path.clone(),
                    kind: EntryKind::Dir,
                });
            }
        }
        if !is_dir {
            let bytes = read_bounded(&mut file, &mut budget, limits.max_expanded, &relative)?;
            os.write_new(&path, &bytes)?;
            entries.push(Entry {
                name: relative,
                path,
                kind: EntryKind::File { index },
            });
        }
    }
    Ok(entries)
}

/// Locks `dir` and every extracted directory, opens every extracted file
/// with [`InstallerOs::open_locked`], and checks through those handles that
/// each file is byte-identical to its pack entry and that the pack's setup
/// program `setup_name` (a file at the top of the pack) is there. The
/// returned [`Verified`] keeps every lock and handle: a file swapped before
/// the locks is refused here, and none can be swapped after them.
pub fn lock_and_verify(
    os: &dyn InstallerOs,
    pack: &[u8],
    dir: &Path,
    entries: &[Entry],
    setup_name: &str,
) -> Result<Verified, ExtractError> {
    let setup = entries
        .iter()
        .find(|e| matches!(e.kind, EntryKind::File { .. }) && e.name == setup_name)
        .map(|e| e.path.clone())
        .ok_or_else(|| PackError::MissingSetup(setup_name.to_owned()))?;

    let mut dir_locks = vec![os.lock_dir(dir)?];
    for entry in entries {
        if entry.kind == EntryKind::Dir {
            dir_locks.push(os.lock_dir(&entry.path)?);
        }
    }

    let mut archive = open(pack)?;
    let mut files = Vec::new();
    for entry in entries {
        let EntryKind::File { index } = entry.kind else {
            continue;
        };
        let mut handle = os.open_locked(&entry.path)?;
        handle
            .seek(SeekFrom::Start(0))
            .map_err(|e| PackError::Unreadable {
                name: entry.name.clone(),
                error: e.to_string(),
            })?;
        let mut packed = archive.by_index(index).map_err(|e| PackError::Unreadable {
            name: entry.name.clone(),
            error: e.to_string(),
        })?;
        let same = same_content(&mut handle, &mut packed).map_err(|e| PackError::Unreadable {
            name: entry.name.clone(),
            error: e.to_string(),
        })?;
        if !same {
            return Err(PackError::Modified(entry.name.clone()).into());
        }
        files.push(handle);
    }
    Ok(Verified {
        _dir_locks: dir_locks,
        _files: files,
        setup,
    })
}

fn open(pack: &[u8]) -> Result<ZipArchive<Cursor<&[u8]>>, PackError> {
    ZipArchive::new(Cursor::new(pack)).map_err(|e| PackError::NotAnArchive(e.to_string()))
}

/// The entry's name, which must be UTF-8 and read the same as the archive
/// decodes it (a name without the UTF-8 flag is CP437, so only ASCII
/// passes).
fn entry_name(raw: &[u8], decoded: Option<&str>) -> Result<String, NameProblem> {
    match (std::str::from_utf8(raw), decoded) {
        (Ok(text), Some(decoded)) if text == decoded => Ok(text.to_owned()),
        _ => Err(NameProblem::NotUtf8),
    }
}

/// Splits a name into its components (`\` counts as a separator) and says
/// whether it names a directory (a trailing separator), refusing anything
/// that is not a plain relative path on Windows.
fn split_name(name: &str) -> Result<(Vec<String>, bool), NameProblem> {
    let normalized = name.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(NameProblem::Absolute);
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(NameProblem::DrivePrefix);
    }
    let (body, is_dir) = match normalized.strip_suffix('/') {
        Some(body) => (body, true),
        None => (normalized.as_str(), false),
    };
    if body.is_empty() {
        return Err(NameProblem::Empty);
    }
    let mut components = Vec::new();
    for component in body.split('/') {
        check_component(component)?;
        components.push(component.to_owned());
    }
    Ok((components, is_dir))
}

fn check_component(component: &str) -> Result<(), NameProblem> {
    match component {
        "" => return Err(NameProblem::EmptyComponent),
        "." => return Err(NameProblem::CurrentDir),
        ".." => return Err(NameProblem::ParentDir),
        _ => {}
    }
    if component.contains(':') {
        return Err(NameProblem::Colon);
    }
    if let Some(c) = component
        .chars()
        .find(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Err(NameProblem::ForbiddenChar(c));
    }
    if component.ends_with('.') || component.ends_with(' ') {
        return Err(NameProblem::TrailingDotOrSpace);
    }
    let stem = component.split('.').next().unwrap_or(component).trim_end();
    if is_reserved(stem) {
        return Err(NameProblem::ReservedName);
    }
    Ok(())
}

fn is_reserved(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    match upper.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => {
            let (Some(prefix), Some(digit)) = (upper.get(..3), upper.get(3..)) else {
                return false;
            };
            matches!(prefix, "COM" | "LPT") && matches!(digit.as_bytes(), [b'1'..=b'9'])
        }
    }
}

/// Whether the entry is a link: a Unix symlink mode, or the DOS reparse
/// point attribute in the low external attribute bits.
fn is_link(unix_mode: Option<u32>, symlink: bool, external_attributes: u32) -> bool {
    const S_IFMT: u32 = 0o170_000;
    const S_IFLNK: u32 = 0o120_000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    symlink
        || unix_mode.is_some_and(|mode| mode & S_IFMT == S_IFLNK)
        || external_attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// The names seen so far, keyed case-insensitively.
#[derive(Default)]
struct Names {
    seen: HashMap<String, (String, bool)>,
}

impl Names {
    fn add_file(&mut self, name: &str) -> Result<(), PackError> {
        match self.seen.get(&fold(name)) {
            Some((other, _)) => Err(PackError::Collision {
                name: name.to_owned(),
                other: other.clone(),
            }),
            None => {
                self.seen.insert(fold(name), (name.to_owned(), false));
                Ok(())
            }
        }
    }

    /// Records a directory; true if it is new. The same directory, spelled
    /// the same, may be named again (explicitly after a file implied it).
    fn add_dir(&mut self, name: &str) -> Result<bool, PackError> {
        match self.seen.get(&fold(name)) {
            Some((other, true)) if other == name => Ok(false),
            Some((other, _)) => Err(PackError::Collision {
                name: name.to_owned(),
                other: other.clone(),
            }),
            None => {
                self.seen.insert(fold(name), (name.to_owned(), true));
                Ok(true)
            }
        }
    }
}

fn fold(name: &str) -> String {
    name.to_lowercase()
}

/// Reads the whole entry, failing once the bytes read pass what is left of
/// the budget (never trusting the declared size).
fn read_bounded(
    file: &mut impl Read,
    budget: &mut u64,
    max: u64,
    name: &str,
) -> Result<Vec<u8>, PackError> {
    let mut bytes = Vec::new();
    let read = file
        .take(budget.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| PackError::Unreadable {
            name: name.to_owned(),
            error: e.to_string(),
        })?;
    let read = read as u64;
    if read > *budget {
        return Err(PackError::TooLarge { max });
    }
    *budget -= read;
    Ok(bytes)
}

/// Whether `file` holds exactly the bytes `packed` gives. The packed entry
/// was bounded by the extraction; `file` is read at most one byte past it,
/// so a file something grew is never read whole.
fn same_content(file: &mut impl Read, packed: &mut impl Read) -> std::io::Result<bool> {
    let mut expected = Vec::new();
    packed.read_to_end(&mut expected)?;
    let mut actual = Vec::new();
    file.take(expected.len() as u64 + 1)
        .read_to_end(&mut actual)?;
    Ok(actual == expected)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::CompressionMethod;
    use zip::write::{SimpleFileOptions, ZipWriter};

    use super::*;
    use crate::install::fake::FakeOs;
    use crate::test_support::TempDir;

    const SETUP: &str = "VBCABLE_Setup_x64.exe";

    enum Item<'a> {
        File(&'a str, &'a [u8]),
        Deflated(&'a str, &'a [u8]),
        Dir(&'a str),
        Link(&'a str, &'a str),
    }

    fn pack(items: &[Item<'_>]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for item in items {
            match item {
                Item::File(name, bytes) => {
                    zip.start_file(*name, stored).unwrap();
                    zip.write_all(bytes).unwrap();
                }
                Item::Deflated(name, bytes) => {
                    zip.start_file(*name, deflated).unwrap();
                    zip.write_all(bytes).unwrap();
                }
                Item::Dir(name) => zip.add_directory(*name, stored).unwrap(),
                Item::Link(name, target) => zip.add_symlink(*name, *target, stored).unwrap(),
            }
        }
        zip.finish().unwrap().into_inner()
    }

    fn clean_pack() -> Vec<u8> {
        pack(&[
            Item::Deflated(SETUP, &b"MZ setup program".repeat(50)),
            Item::File("VBCABLE_Setup.exe", b"MZ x86 setup"),
            Item::Deflated("vbMmeCable64_win10.inf", &b"[Version]\r\n".repeat(20)),
            Item::Dir("x64/"),
            Item::File("x64/vbaudio_cable64_win10.sys", b"driver bytes"),
            Item::File("docs/readme.txt", b"reboot to finish"),
        ])
    }

    struct Setup {
        _tmp: TempDir,
        os: FakeOs,
        dir: PathBuf,
    }

    fn setup(tag: &str) -> Setup {
        let tmp = TempDir::new(tag);
        let os = FakeOs::new(tmp.path());
        let dir = os.work_root().unwrap().join("attempt");
        os.create_private_dir(&dir).unwrap();
        Setup { _tmp: tmp, os, dir }
    }

    fn pack_error(error: ExtractError) -> PackError {
        match error {
            ExtractError::Pack(e) => e,
            ExtractError::Os(e) => panic!("not a PackError: {e}"),
        }
    }

    fn extract_err(items: &[Item<'_>]) -> PackError {
        let s = setup("archive-reject");
        let error = extract(&s.os, &pack(items), &s.dir, Limits::PACK).unwrap_err();
        pack_error(error)
    }

    #[test]
    fn the_comparison_sees_every_byte_and_the_exact_length() {
        use std::io::Cursor;
        let same = |file: &[u8], packed: &[u8]| {
            same_content(&mut Cursor::new(file), &mut Cursor::new(packed)).unwrap()
        };
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        assert!(same(&[], &[]));
        assert!(same(&big, &big));
        let mut changed = big.clone();
        changed[70_000] ^= 1;
        assert!(!same(&changed, &big), "a difference past the start");
        assert!(!same(&big[..big.len() - 1], &big), "a shorter file");
        let mut longer = big.clone();
        longer.extend_from_slice(&big[..65_536]);
        assert!(!same(&longer, &big), "a longer file");
        assert!(!same(&[0], &[]));
    }

    #[test]
    fn a_clean_pack_extracts_and_verifies() {
        let s = setup("archive-clean");
        let bytes = clean_pack();
        let entries = extract(&s.os, &bytes, &s.dir, Limits::PACK).unwrap();
        let names: Vec<(&str, bool)> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.kind == EntryKind::Dir))
            .collect();
        assert_eq!(
            names,
            [
                (SETUP, false),
                ("VBCABLE_Setup.exe", false),
                ("vbMmeCable64_win10.inf", false),
                ("x64", true),
                ("x64/vbaudio_cable64_win10.sys", false),
                ("docs", true),
                ("docs/readme.txt", false),
            ]
        );
        assert_eq!(
            std::fs::read(s.dir.join(SETUP)).unwrap(),
            b"MZ setup program".repeat(50)
        );
        assert_eq!(
            std::fs::read(s.dir.join("x64").join("vbaudio_cable64_win10.sys")).unwrap(),
            b"driver bytes"
        );

        let verified = lock_and_verify(&s.os, &bytes, &s.dir, &entries, SETUP).unwrap();
        assert_eq!(verified.setup, s.dir.join(SETUP));
        // Every directory is locked (the attempt directory first) and every
        // file is held open.
        assert_eq!(
            s.os.locked_dirs(),
            [s.dir.clone(), s.dir.join("x64"), s.dir.join("docs")]
        );
        assert_eq!(s.os.opened().len(), 5);
        assert_eq!(verified._files.len(), 5);
    }

    #[test]
    fn a_path_escaping_the_directory_is_rejected() {
        for name in ["../evil.txt", "a/../../evil.txt", "a\\..\\..\\evil.txt"] {
            let s = setup("archive-escape");
            let error = extract(
                &s.os,
                &pack(&[Item::File(name, b"x")]),
                &s.dir,
                Limits::PACK,
            )
            .unwrap_err();
            assert_eq!(
                pack_error(error),
                PackError::UnsafeName {
                    name: name.to_owned(),
                    problem: NameProblem::ParentDir
                },
                "{name}"
            );
            assert!(!s.dir.parent().unwrap().join("evil.txt").exists());
        }
    }

    #[test]
    fn absolute_drive_and_unc_paths_are_rejected() {
        for (name, problem) in [
            ("/etc/evil", NameProblem::Absolute),
            ("\\Windows\\evil.dll", NameProblem::Absolute),
            ("\\\\server\\share\\evil.dll", NameProblem::Absolute),
            ("C:\\Windows\\evil.dll", NameProblem::DrivePrefix),
            ("c:evil.dll", NameProblem::DrivePrefix),
        ] {
            assert_eq!(
                extract_err(&[Item::File(name, b"x")]),
                PackError::UnsafeName {
                    name: name.to_owned(),
                    problem
                },
                "{name}"
            );
        }
    }

    #[test]
    fn windows_specific_names_are_rejected() {
        for (name, problem) in [
            ("setup.exe:stream", NameProblem::Colon),
            ("setup.exe.", NameProblem::TrailingDotOrSpace),
            ("setup.exe ", NameProblem::TrailingDotOrSpace),
            ("dir. /file", NameProblem::TrailingDotOrSpace),
            ("a//b", NameProblem::EmptyComponent),
            ("./a", NameProblem::CurrentDir),
            ("a?b", NameProblem::ForbiddenChar('?')),
            ("a\u{1}b", NameProblem::ForbiddenChar('\u{1}')),
            ("NUL", NameProblem::ReservedName),
            ("x/com1.txt", NameProblem::ReservedName),
            ("Lpt9", NameProblem::ReservedName),
        ] {
            assert_eq!(
                extract_err(&[Item::File(name, b"x")]),
                PackError::UnsafeName {
                    name: name.to_owned(),
                    problem
                },
                "{name}"
            );
        }
    }

    #[test]
    fn ordinary_names_pass() {
        for name in [
            "com.txt",
            "COM0",
            "lpt10",
            "nul2.inf",
            "a.b.c",
            "x64/.hidden",
            "c\u{f6}m1",
            "\u{e9}",
        ] {
            assert!(split_name(name).is_ok(), "{name}");
        }
        assert_eq!(
            split_name("a\\b\\").unwrap(),
            (vec!["a".to_owned(), "b".to_owned()], true)
        );
    }

    #[test]
    fn a_name_that_is_not_utf8_is_rejected() {
        assert_eq!(
            entry_name(b"caf\xe9.txt", Some("café.txt")),
            Err(NameProblem::NotUtf8)
        );
        assert_eq!(
            entry_name(b"caf\xc3\xa9", Some("caf├⌐")),
            Err(NameProblem::NotUtf8)
        );
        assert_eq!(entry_name(b"a.txt", None), Err(NameProblem::NotUtf8));
        assert_eq!(entry_name(b"a.txt", Some("a.txt")), Ok("a.txt".to_owned()));
        assert_eq!(
            entry_name("café".as_bytes(), Some("café")),
            Ok("café".to_owned())
        );
    }

    #[test]
    fn a_link_entry_is_rejected() {
        assert_eq!(
            extract_err(&[Item::Link("setup.exe", "C:\\Windows\\System32\\cmd.exe")]),
            PackError::Link("setup.exe".to_owned())
        );
        assert!(is_link(None, false, 0x400));
        assert!(is_link(Some(0o120_777), false, 0));
        assert!(!is_link(Some(0o100_644), false, 0x20));
        assert!(!is_link(None, false, 0x10));
    }

    #[test]
    fn colliding_names_are_rejected() {
        assert_eq!(
            extract_err(&[Item::File("a.inf", b"1"), Item::File("A.INF", b"2")]),
            PackError::Collision {
                name: "A.INF".to_owned(),
                other: "a.inf".to_owned()
            }
        );
        assert_eq!(
            extract_err(&[Item::File("x64/a.sys", b"1"), Item::File("X64/b.sys", b"2")]),
            PackError::Collision {
                name: "X64".to_owned(),
                other: "x64".to_owned()
            }
        );
        assert_eq!(
            extract_err(&[Item::File("x64", b"1"), Item::File("x64/b.sys", b"2")]),
            PackError::Collision {
                name: "x64".to_owned(),
                other: "x64".to_owned()
            }
        );
        assert_eq!(
            extract_err(&[Item::File("a\\b.sys", b"1"), Item::File("A/B.sys", b"2")]),
            PackError::Collision {
                name: "A".to_owned(),
                other: "a".to_owned()
            }
        );
    }

    #[test]
    fn a_directory_named_again_is_fine() {
        let s = setup("archive-dir-again");
        let bytes = pack(&[
            Item::File("x64/a.sys", b"1"),
            Item::Dir("x64/"),
            Item::File("x64/b.sys", b"2"),
            Item::File(SETUP, b"MZ"),
        ]);
        let entries = extract(&s.os, &bytes, &s.dir, Limits::PACK).unwrap();
        assert_eq!(
            entries.iter().filter(|e| e.kind == EntryKind::Dir).count(),
            1
        );
        lock_and_verify(&s.os, &bytes, &s.dir, &entries, SETUP).unwrap();
    }

    #[test]
    fn an_over_size_entry_is_rejected() {
        let s = setup("archive-large");
        let bytes = pack(&[
            Item::File("a.bin", &[1; 600]),
            Item::Deflated("b.bin", &[0; 500]),
        ]);
        let limits = Limits {
            max_entries: MAX_ENTRIES,
            max_expanded: 1000,
        };
        let error = extract(&s.os, &bytes, &s.dir, limits).unwrap_err();
        assert_eq!(pack_error(error), PackError::TooLarge { max: 1000 });
        assert!(!s.dir.join("b.bin").exists());

        // Exactly at the limit passes.
        let s = setup("archive-at-limit");
        let bytes = pack(&[
            Item::File("a.bin", &[1; 600]),
            Item::Deflated("b.bin", &[0; 400]),
        ]);
        extract(&s.os, &bytes, &s.dir, limits).unwrap();
    }

    #[test]
    fn the_pack_limit_is_sixteen_mib() {
        let big = vec![7u8; MAX_EXPANDED as usize + 1];
        assert_eq!(
            extract_err(&[Item::File("big.bin", &big)]),
            PackError::TooLarge { max: MAX_EXPANDED }
        );
    }

    #[test]
    fn too_many_entries_are_rejected() {
        let names: Vec<String> = (0..=MAX_ENTRIES).map(|i| format!("f{i}.txt")).collect();
        let items: Vec<Item<'_>> = names.iter().map(|n| Item::File(n, b"x")).collect();
        let s = setup("archive-many");
        let error = extract(&s.os, &pack(&items), &s.dir, Limits::PACK).unwrap_err();
        assert_eq!(
            pack_error(error),
            PackError::TooManyEntries {
                count: MAX_ENTRIES + 1,
                max: MAX_ENTRIES
            }
        );
        // Nothing was written.
        assert_eq!(std::fs::read_dir(&s.dir).unwrap().count(), 0);

        let s = setup("archive-many-ok");
        extract(&s.os, &pack(&items[..MAX_ENTRIES]), &s.dir, Limits::PACK).unwrap();
    }

    #[test]
    fn not_a_zip_is_rejected() {
        let s = setup("archive-not-zip");
        let error = extract(&s.os, b"not a zip at all", &s.dir, Limits::PACK).unwrap_err();
        assert!(matches!(pack_error(error), PackError::NotAnArchive(_)));
    }

    #[test]
    fn a_companion_file_changed_before_the_locks_is_detected() {
        let s = setup("archive-swap");
        let bytes = clean_pack();
        let entries = extract(&s.os, &bytes, &s.dir, Limits::PACK).unwrap();
        let target = s.dir.join("x64").join("vbaudio_cable64_win10.sys");
        // Same length, different bytes.
        s.os.before_lock({
            let target = target.clone();
            move |_| std::fs::write(&target, b"DRIVER BYTES").unwrap()
        });
        let error = lock_and_verify(&s.os, &bytes, &s.dir, &entries, SETUP).unwrap_err();
        assert_eq!(
            pack_error(error),
            PackError::Modified("x64/vbaudio_cable64_win10.sys".to_owned())
        );
    }

    #[test]
    fn a_grown_or_truncated_file_is_detected() {
        for replacement in [&b"driver bytes and more"[..], b"driver"] {
            let s = setup("archive-length");
            let bytes = clean_pack();
            let entries = extract(&s.os, &bytes, &s.dir, Limits::PACK).unwrap();
            let target = s.dir.join("x64").join("vbaudio_cable64_win10.sys");
            s.os.before_lock(move |_| std::fs::write(&target, replacement).unwrap());
            let error = lock_and_verify(&s.os, &bytes, &s.dir, &entries, SETUP).unwrap_err();
            assert!(matches!(pack_error(error), PackError::Modified(_)));
        }
    }

    #[test]
    fn a_removed_file_fails_the_verification() {
        let s = setup("archive-removed");
        let bytes = clean_pack();
        let entries = extract(&s.os, &bytes, &s.dir, Limits::PACK).unwrap();
        let target = s.dir.join("vbMmeCable64_win10.inf");
        s.os.before_lock(move |_| {
            let _ = std::fs::remove_file(&target);
        });
        assert!(lock_and_verify(&s.os, &bytes, &s.dir, &entries, SETUP).is_err());
    }

    #[test]
    fn a_missing_setup_program_is_refused() {
        let s = setup("archive-no-setup");
        let bytes = pack(&[
            Item::File("VBCABLE_Setup.exe", b"MZ x86 setup"),
            Item::File("x64/VBCABLE_Setup_x64.exe", b"MZ not at the top"),
        ]);
        let entries = extract(&s.os, &bytes, &s.dir, Limits::PACK).unwrap();
        let error = lock_and_verify(&s.os, &bytes, &s.dir, &entries, SETUP).unwrap_err();
        assert_eq!(pack_error(error), PackError::MissingSetup(SETUP.to_owned()));
        // Refused before anything was locked or opened.
        assert!(s.os.locked_dirs().is_empty());
        assert!(s.os.opened().is_empty());
    }

    #[test]
    fn errors_read_as_sentences() {
        let error = ExtractError::from(PackError::Modified("a.sys".to_owned()));
        assert_eq!(
            error.to_string(),
            "the extracted file \"a.sys\" differs from the driver pack"
        );
        let error = ExtractError::from(OsError::new(
            crate::install::os_error::OsStep::Write(PathBuf::from("a.sys")),
            "disk full",
        ));
        assert_eq!(error.to_string(), "cannot write a.sys: disk full");
    }

    #[test]
    fn an_os_failure_is_not_a_pack_error() {
        let s = setup("archive-os");
        let failure = OsError::os(crate::install::fake::FAKE_OS_TEXT);
        s.os.fail(crate::install::fake::Call::WriteNew, 1, failure.clone());
        let error = extract(&s.os, &clean_pack(), &s.dir, Limits::PACK).unwrap_err();
        assert_eq!(error, ExtractError::Os(failure.clone()));

        let s = setup("archive-os-lock");
        let bytes = clean_pack();
        let entries = extract(&s.os, &bytes, &s.dir, Limits::PACK).unwrap();
        s.os.fail(crate::install::fake::Call::OpenLocked, 0, failure.clone());
        let error = lock_and_verify(&s.os, &bytes, &s.dir, &entries, SETUP).unwrap_err();
        assert_eq!(error, ExtractError::Os(failure));
    }

    /// Every refused name and every pack error: the English is today's
    /// text, and the Russian is an exact, independently written literal.
    #[test]
    fn every_name_problem_and_pack_error_renders_in_both_languages() {
        let problems = [
            (
                NameProblem::NotUtf8,
                "it is not UTF-8",
                "имя не в кодировке UTF-8",
            ),
            (NameProblem::Empty, "it is empty", "имя пустое"),
            (
                NameProblem::Absolute,
                "it is an absolute path",
                "это абсолютный путь",
            ),
            (
                NameProblem::DrivePrefix,
                "it starts with a drive",
                "имя начинается с буквы диска",
            ),
            (
                NameProblem::ParentDir,
                "it has a `..` component",
                "в имени есть компонент `..`",
            ),
            (
                NameProblem::CurrentDir,
                "it has a `.` component",
                "в имени есть компонент `.`",
            ),
            (
                NameProblem::EmptyComponent,
                "it has an empty component",
                "в имени есть пустой компонент",
            ),
            (
                NameProblem::Colon,
                "it has a `:` (an alternate data stream)",
                "в имени есть `:` (альтернативный поток данных)",
            ),
            (
                NameProblem::TrailingDotOrSpace,
                "a component ends with a dot or a space",
                "компонент имени оканчивается точкой или пробелом",
            ),
            (
                NameProblem::ForbiddenChar('*'),
                "it has the character '*'",
                "в имени есть символ '*'",
            ),
            (
                NameProblem::ReservedName,
                "it uses a reserved device name",
                "это зарезервированное имя устройства",
            ),
        ];
        for (problem, en, ru) in problems {
            assert_eq!(problem.to_string(), en);
            assert_eq!(problem.text().render(Lang::En), en);
            assert_eq!(problem.text().render(Lang::Ru), ru, "{problem:?}");
        }

        let errors = [
            (
                PackError::NotAnArchive("bad magic".into()),
                "the driver pack is not a readable zip: bad magic",
                "пакет драйвера не читается как zip-архив: bad magic",
            ),
            (
                PackError::TooManyEntries {
                    count: 7001,
                    max: 128,
                },
                "the driver pack has 7001 entries, more than the 128 allowed",
                "в пакете драйвера 7001 элемент, а допускается не больше 128",
            ),
            (
                PackError::TooManyEntries {
                    count: 130,
                    max: 128,
                },
                "the driver pack has 130 entries, more than the 128 allowed",
                "в пакете драйвера 130 элементов, а допускается не больше 128",
            ),
            (
                PackError::TooManyEntries {
                    count: 133,
                    max: 128,
                },
                "the driver pack has 133 entries, more than the 128 allowed",
                "в пакете драйвера 133 элемента, а допускается не больше 128",
            ),
            (
                PackError::TooLarge { max: 16777216 },
                "the driver pack expands to more than the 16777216 bytes allowed",
                "пакет драйвера при распаковке превышает допустимый размер: 16777216 байт",
            ),
            (
                PackError::TooLarge { max: 1024 },
                "the driver pack expands to more than the 1024 bytes allowed",
                "пакет драйвера при распаковке превышает допустимый размер: 1024 байта",
            ),
            (
                PackError::UnsafeName {
                    name: "a:b".into(),
                    problem: NameProblem::Colon,
                },
                "the driver pack entry \"a:b\" is refused: it has a `:` (an alternate data stream)",
                "элемент пакета драйвера \"a:b\" отклонён: в имени есть `:` (альтернативный поток данных)",
            ),
            (
                PackError::Link("l".into()),
                "the driver pack entry \"l\" is a link",
                "элемент пакета драйвера \"l\" является ссылкой",
            ),
            (
                PackError::Collision {
                    name: "A.SYS".into(),
                    other: "a.sys".into(),
                },
                "the driver pack entries \"a.sys\" and \"A.SYS\" collide when case is ignored",
                "элементы пакета драйвера \"a.sys\" и \"A.SYS\" совпадают без учёта регистра",
            ),
            (
                PackError::Unreadable {
                    name: "x.inf".into(),
                    error: "crc mismatch".into(),
                },
                "the driver pack entry \"x.inf\" cannot be read: crc mismatch",
                "элемент пакета драйвера \"x.inf\" не читается: crc mismatch",
            ),
            (
                PackError::Modified("a.sys".into()),
                "the extracted file \"a.sys\" differs from the driver pack",
                "распакованный файл \"a.sys\" отличается от пакета драйвера",
            ),
            (
                PackError::MissingSetup("setup.exe".into()),
                "the driver pack has no setup program \"setup.exe\"",
                "в пакете драйвера нет установщика \"setup.exe\"",
            ),
        ];
        for (error, en, ru) in errors {
            assert_eq!(error.to_string(), en);
            assert_eq!(error.text().render(Lang::En), en);
            assert_eq!(error.text().render(Lang::Ru), ru, "{error:?}");
        }
    }
}

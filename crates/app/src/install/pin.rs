//! The pinned VB-CABLE release, pure.
//!
//! `crates/app/vbcable-release.toml` holds flat `key = "value"` lines (blank
//! lines and `#` comments are allowed). Every key is required and none may
//! repeat; `length` is a decimal number of bytes and `sha256` 64 hex digits.
//! Both the crate and `build.rs` include this file (`build.rs` through
//! `#[path]`), so the build embeds exactly what the app expects.
//!
//! [`check`] needs `sha2`, which is only a build-dependency and a
//! dev-dependency: it is compiled in `build.rs` and in the crate's tests,
//! never in the shipped app (whose build script sets `babound_app`), since
//! the pack is verified when it is embedded.

use std::fmt;

/// The pinned release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    /// Where the pack is downloaded from (HTTPS).
    pub url: String,
    /// The pack's file name in `crates/app/vendor/vbcable/`.
    pub file: String,
    /// The pack's version, as the vendor numbers it.
    pub version: String,
    /// The pack's exact length in bytes.
    pub length: u64,
    /// The pack's SHA-256.
    pub sha256: [u8; 32],
    /// The setup program inside the pack that installs on x64.
    pub setup_x64: String,
    /// The setup program's arguments, separated by spaces.
    pub install_args: String,
}

/// A malformed pin file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinError(pub String);

impl fmt::Display for PinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "malformed VB-CABLE pin: {}", self.0)
    }
}

impl std::error::Error for PinError {}

const KEYS: [&str; 7] = [
    "url",
    "file",
    "version",
    "length",
    "sha256",
    "setup_x64",
    "install_args",
];

impl Pin {
    /// Parses the pin file's text.
    pub fn parse(text: &str) -> Result<Pin, PinError> {
        let mut values: [Option<String>; KEYS.len()] = Default::default();
        for (number, line) in text.lines().enumerate() {
            let number = number + 1;
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = parse_line(line)
                .ok_or_else(|| PinError(format!("line {number} is not `key = \"value\"`")))?;
            let slot = KEYS
                .iter()
                .position(|k| *k == key)
                .ok_or_else(|| PinError(format!("line {number}: unknown key `{key}`")))?;
            if values[slot].is_some() {
                return Err(PinError(format!("line {number}: `{key}` repeats")));
            }
            values[slot] = Some(value.to_owned());
        }
        let mut take = |key: &str| -> Result<String, PinError> {
            let slot = KEYS.iter().position(|k| *k == key).unwrap_or(0);
            values[slot]
                .take()
                .ok_or_else(|| PinError(format!("`{key}` is missing")))
        };
        let url = take("url")?;
        let file = take("file")?;
        let version = take("version")?;
        let length = take("length")?;
        let sha256 = take("sha256")?;
        let setup_x64 = take("setup_x64")?;
        let install_args = take("install_args")?;

        if !url.starts_with("https://") {
            return Err(PinError(format!("`url` is not HTTPS: {url}")));
        }
        for (key, name) in [("file", &file), ("setup_x64", &setup_x64)] {
            if !is_plain_file_name(name) {
                return Err(PinError(format!(
                    "`{key}` is not a plain file name: {name}"
                )));
            }
        }
        if version.is_empty() {
            return Err(PinError("`version` is empty".to_owned()));
        }
        let length = parse_length(&length)
            .ok_or_else(|| PinError(format!("`length` is not a decimal number: {length}")))?;
        let sha256 = parse_sha256(&sha256)
            .ok_or_else(|| PinError(format!("`sha256` is not 64 hex digits: {sha256}")))?;
        Ok(Pin {
            url,
            file,
            version,
            length,
            sha256,
            setup_x64,
            install_args,
        })
    }

    /// The setup program's arguments, one by one.
    #[cfg(test)]
    pub fn install_args(&self) -> Vec<&str> {
        self.install_args.split_whitespace().collect()
    }
}

/// `key = "value"`, with nothing but a comment after the value.
fn parse_line(line: &str) -> Option<(&str, &str)> {
    let (key, rest) = line.split_once('=')?;
    let key = key.trim();
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let rest = rest.trim_start().strip_prefix('"')?;
    let (value, after) = rest.split_once('"')?;
    let after = after.trim_start();
    if !(after.is_empty() || after.starts_with('#')) || value.contains('\\') {
        return None;
    }
    Some((key, value))
}

/// A name with no directory part, nothing a Rust string literal or a shell
/// would read specially, and not `.` or `..`.
fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn parse_length(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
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
    for (i, pair) in bytes.chunks(2).enumerate() {
        let high = hex_digit(pair[0])?;
        let low = hex_digit(pair[1])?;
        out[i] = (high << 4) | low;
    }
    Some(out)
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Whether a pack can be embedded.
#[cfg(any(test, not(babound_app)))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackCheck {
    /// It has the pinned length and SHA-256.
    Embedded,
    /// There is no file.
    Missing,
    /// It is not the pinned file; the reason says how.
    Mismatch(String),
}

/// Checks a pack (`None`: no file) against the pin's exact length and
/// SHA-256.
#[cfg(any(test, not(babound_app)))]
pub fn check(bytes: Option<&[u8]>, pin: &Pin) -> PackCheck {
    use sha2::{Digest, Sha256};

    let Some(bytes) = bytes else {
        return PackCheck::Missing;
    };
    if bytes.len() as u64 != pin.length {
        return PackCheck::Mismatch(format!(
            "it is {} bytes long, the pin says {}",
            bytes.len(),
            pin.length
        ));
    }
    let digest = Sha256::digest(bytes);
    if digest.as_slice() != pin.sha256.as_slice() {
        return PackCheck::Mismatch(format!(
            "its SHA-256 is {}, the pin says {}",
            hex(digest.as_slice()),
            hex(&pin.sha256)
        ));
    }
    PackCheck::Embedded
}

#[cfg(any(test, not(babound_app)))]
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;

    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    const CHECKED_IN: &str = include_str!("../../vbcable-release.toml");

    fn pin_for(bytes: &[u8]) -> Pin {
        let digest = Sha256::digest(bytes);
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(digest.as_slice());
        Pin {
            url: "https://example.invalid/pack.zip".to_owned(),
            file: "pack.zip".to_owned(),
            version: "1".to_owned(),
            length: bytes.len() as u64,
            sha256,
            setup_x64: "setup.exe".to_owned(),
            install_args: "-i -h".to_owned(),
        }
    }

    fn pin_text(replace: &str, with: Option<&str>) -> String {
        let lines = [
            ("url", "url = \"https://example.invalid/pack.zip\""),
            ("file", "file = \"pack.zip\""),
            ("version", "version = \"1\""),
            ("length", "length = \"3\""),
            (
                "sha256",
                "sha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"",
            ),
            ("setup_x64", "setup_x64 = \"setup.exe\""),
            ("install_args", "install_args = \"-i -h\""),
        ];
        lines
            .iter()
            .filter_map(|(key, line)| {
                if *key == replace {
                    with.map(str::to_owned)
                } else {
                    Some((*line).to_owned())
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_checked_in_pin_is_pack_46() {
        let pin = Pin::parse(CHECKED_IN).unwrap();
        assert_eq!(
            pin.url,
            "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip"
        );
        assert_eq!(pin.file, "VBCABLE_Driver_Pack46.zip");
        assert_eq!(pin.version, "46");
        assert_eq!(pin.length, 1_324_680);
        assert_eq!(
            hex(&pin.sha256),
            "bc44e8974191a5a2427d6c979e2dab08dbb09925f3f435dfa2f0ba3e45b6eb90"
        );
        assert_eq!(pin.setup_x64, "VBCABLE_Setup_x64.exe");
        assert_eq!(pin.install_args, "-i -h");
        assert_eq!(pin.install_args(), ["-i", "-h"]);
    }

    #[test]
    fn a_matching_pack_embeds() {
        let bytes = b"a tiny stand-in for the driver pack";
        assert_eq!(check(Some(bytes), &pin_for(bytes)), PackCheck::Embedded);
    }

    #[test]
    fn a_pack_of_another_length_is_refused() {
        let bytes = b"a tiny stand-in for the driver pack";
        let mut pin = pin_for(bytes);
        pin.length += 1;
        assert!(matches!(
            check(Some(bytes), &pin),
            PackCheck::Mismatch(reason) if reason.contains("bytes long")
        ));
        assert!(matches!(
            check(Some(&bytes[1..]), &pin_for(bytes)),
            PackCheck::Mismatch(_)
        ));
    }

    #[test]
    fn a_pack_with_another_hash_is_refused() {
        let bytes = b"a tiny stand-in for the driver pack";
        let other = b"A tiny stand-in for the driver pack";
        assert_eq!(bytes.len(), other.len());
        assert!(matches!(
            check(Some(other), &pin_for(bytes)),
            PackCheck::Mismatch(reason) if reason.contains("SHA-256")
        ));
    }

    #[test]
    fn no_file_is_missing() {
        assert_eq!(check(None, &pin_for(b"x")), PackCheck::Missing);
    }

    #[test]
    fn a_complete_pin_parses_with_comments_and_blank_lines() {
        let text = format!("# a comment\n\n{}  # trailing\n", pin_text("", None));
        let pin = Pin::parse(&text).unwrap();
        assert_eq!(pin.length, 3);
        assert_eq!(pin.sha256, [0; 32]);
    }

    #[test]
    fn every_key_is_required() {
        for key in KEYS {
            let err = Pin::parse(&pin_text(key, None)).unwrap_err();
            assert!(err.0.contains(key), "{key}: {err}");
        }
    }

    #[test]
    fn malformed_pins_are_refused() {
        // What each one is refused for: the key's own check, or the line's
        // syntax.
        let syntax = "is not `key = \"value\"`";
        for (key, line, why) in [
            ("length", "length = \"12a\"", "`length`"),
            ("length", "length = \"-3\"", "`length`"),
            ("length", "length = \"\"", "`length`"),
            ("length", "length = 3", syntax),
            ("sha256", "sha256 = \"abc\"", "`sha256`"),
            (
                "sha256",
                "sha256 = \"zz00000000000000000000000000000000000000000000000000000000000000\"",
                "`sha256`",
            ),
            ("url", "url = \"http://example.invalid/pack.zip\"", "`url`"),
            ("file", "file = \"../pack.zip\"", "`file`"),
            ("file", "file = \"dir/pack.zip\"", "`file`"),
            ("setup_x64", "setup_x64 = \"a\\\\b.exe\"", syntax),
            ("setup_x64", "setup_x64 = \"x64/setup.exe\"", "`setup_x64`"),
            ("setup_x64", "setup_x64 = \"..\"", "`setup_x64`"),
            ("version", "version = \"\"", "`version`"),
            ("install_args", "install_args = \"-i\" extra", syntax),
            ("install_args", "install_args \"-i\"", syntax),
        ] {
            let error = Pin::parse(&pin_text(key, Some(line))).unwrap_err().0;
            assert!(error.contains(why), "{line}: {error}");
        }
    }

    #[test]
    fn unknown_and_repeated_keys_are_refused() {
        let unknown = format!("{}\nmirror = \"https://x\"", pin_text("", None));
        assert!(Pin::parse(&unknown).unwrap_err().0.contains("unknown key"));
        let repeated = format!("{}\nversion = \"2\"", pin_text("", None));
        assert!(Pin::parse(&repeated).unwrap_err().0.contains("repeats"));
    }
}

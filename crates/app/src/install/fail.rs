//! Why an install attempt failed before or around its setup, typed until
//! it is shown: the VB-CABLE runner's, the driver runner's and the shell's
//! for a runner it could not start. Pure.

use std::fmt;
use std::path::PathBuf;

use super::archive::PackError;
use super::manifest::Mismatch;
use crate::lang::Lang;
use crate::text::{Text, mismatch_text};

/// Why an install attempt failed. Each io or OS detail is kept as its text.
/// Its `Display` is the English text the log shows; the window renders
/// [`FailReason::text`] in its language, the details as they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailReason {
    // The VB-CABLE runner's.
    /// The machine-wide install lock could not be taken.
    Lock(String),
    /// An earlier attempt's folder could not be removed.
    Cleanup(String),
    /// There is no work root to install from.
    NoFolder(String),
    /// The attempt's folder could not be created.
    CreateFolder(String),
    /// The pack was refused.
    Pack(PackError),
    /// Writing or checking the extracted pack failed in the OS.
    Extract(String),
    /// The setup could not be started.
    Launch(String),
    /// Waiting for the setup failed.
    LostTrack(String),

    // The driver runner's.
    /// The manifest bound into this build does not parse.
    BrokenManifest(String),
    /// The bundled driver no longer matches its manifest.
    NoLongerMatches(Mismatch),
    /// The bundled driver's path is not UTF-8.
    NotUtf8Path(PathBuf),
    /// The installer could not be started.
    CannotStart(String),

    // The shell's, for a runner it could not start.
    /// Windows: the one-click install does not run on this system.
    OneClickUnavailable,
    /// Windows: the build embeds no pack.
    NoPack,
    /// Windows: the build's pin does not parse.
    BadPin(String),
    /// macOS: the driver install does not run on this system.
    DriverUnavailable,
    /// macOS: the app carries no driver that matched its manifest.
    NoPayload,
    /// The runner's thread could not be spawned.
    NoThread(String),
}

impl FailReason {
    /// The reason as a UI text.
    pub fn text(&self) -> Text {
        let detail = |detail: &String| detail.clone();
        match self {
            FailReason::Lock(d) => Text::InstallLockFailed { detail: detail(d) },
            FailReason::Cleanup(d) => Text::InstallCleanupFailed { detail: detail(d) },
            FailReason::NoFolder(d) => Text::InstallNoFolder { detail: detail(d) },
            FailReason::CreateFolder(d) => Text::InstallCreateFolder { detail: detail(d) },
            FailReason::Pack(error) => Text::InstallPack {
                error: Box::new(error.text()),
            },
            FailReason::Extract(d) => Text::InstallExtract { detail: detail(d) },
            FailReason::Launch(d) => Text::InstallLaunch { detail: detail(d) },
            FailReason::LostTrack(d) => Text::InstallLostTrack { detail: detail(d) },
            FailReason::BrokenManifest(d) => Text::InstallManifestBroken { detail: detail(d) },
            FailReason::NoLongerMatches(mismatch) => Text::InstallNoLongerMatches {
                mismatch: Box::new(mismatch_text(mismatch)),
            },
            FailReason::NotUtf8Path(path) => Text::InstallPathNotUtf8 {
                path: path.display().to_string(),
            },
            FailReason::CannotStart(d) => Text::InstallCannotStart { detail: detail(d) },
            FailReason::OneClickUnavailable => Text::InstallOneClickUnavailable,
            FailReason::NoPack => Text::InstallNoPack,
            FailReason::BadPin(d) => Text::InstallBadPin { detail: detail(d) },
            FailReason::DriverUnavailable => Text::InstallDriverUnavailable,
            FailReason::NoPayload => Text::InstallNoDriver,
            FailReason::NoThread(d) => Text::InstallNoThread { detail: detail(d) },
        }
    }
}

impl fmt::Display for FailReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::archive::NameProblem;
    use crate::install::manifest::MismatchKind;

    /// Every reason with its English text (today's) and an independent
    /// Russian expectation.
    fn cases() -> Vec<(FailReason, &'static str, &'static str)> {
        vec![
            (
                FailReason::Lock("denied".into()),
                "cannot take the install lock: denied",
                "не удалось занять блокировку установки: denied",
            ),
            (
                FailReason::Cleanup("in use".into()),
                "cannot clean up an earlier attempt: in use",
                "не удалось убрать следы прошлой попытки: in use",
            ),
            (
                FailReason::NoFolder("no LOCALAPPDATA".into()),
                "no install folder: no LOCALAPPDATA",
                "нет папки для установки: no LOCALAPPDATA",
            ),
            (
                FailReason::CreateFolder("exists".into()),
                "cannot create the install folder: exists",
                "не удалось создать папку для установки: exists",
            ),
            (
                FailReason::Pack(PackError::Link("a/b".into())),
                "the driver pack entry \"a/b\" is a link",
                "элемент пакета драйвера \"a/b\" является ссылкой",
            ),
            (
                FailReason::Extract("disk full".into()),
                "disk full",
                "не удалось распаковать пакет VB-CABLE: disk full",
            ),
            (
                FailReason::Launch("error 2".into()),
                "cannot start the VB-CABLE setup: error 2",
                "не удалось запустить установщик VB-CABLE: error 2",
            ),
            (
                FailReason::LostTrack("wait failed".into()),
                "lost track of the VB-CABLE setup: wait failed",
                "связь с установщиком VB-CABLE потеряна: wait failed",
            ),
            (
                FailReason::BrokenManifest("line 2: bad".into()),
                "the driver manifest of this build is broken: line 2: bad",
                "манифест драйвера в этой сборке повреждён: line 2: bad",
            ),
            (
                FailReason::NoLongerMatches(Mismatch {
                    path: "Contents/Info.plist".into(),
                    kind: MismatchKind::Digest,
                }),
                "the bundled driver no longer matches its manifest: Contents/Info.plist: its \
                 SHA-256 differs from the manifest's",
                "драйвер в составе приложения больше не совпадает со своим манифестом: \
                 Contents/Info.plist: SHA-256 не совпадает с манифестом",
            ),
            (
                FailReason::NotUtf8Path(PathBuf::from("/Apps/X.app")),
                "the app's path is not valid UTF-8: /Apps/X.app",
                "путь к приложению не в кодировке UTF-8: /Apps/X.app",
            ),
            (
                FailReason::CannotStart("no osascript".into()),
                "cannot start the installer: no osascript",
                "не удалось запустить установщик: no osascript",
            ),
            (
                FailReason::OneClickUnavailable,
                "the one-click install is not available on this system",
                "установка одним нажатием недоступна в этой системе",
            ),
            (
                FailReason::NoPack,
                "this build has no VB-CABLE pack",
                "в этой сборке нет пакета VB-CABLE",
            ),
            (
                FailReason::BadPin("missing key `url`".into()),
                "missing key `url`",
                "описание версии VB-CABLE в этой сборке повреждено: missing key `url`",
            ),
            (
                FailReason::DriverUnavailable,
                "the driver install is not available on this system",
                "установка драйвера недоступна в этой системе",
            ),
            (
                FailReason::NoPayload,
                "this app carries no installable driver",
                "в этом приложении нет драйвера, который можно установить",
            ),
            (
                FailReason::NoThread("EAGAIN".into()),
                "cannot start the install thread: EAGAIN",
                "не удалось запустить поток установки: EAGAIN",
            ),
        ]
    }

    #[test]
    fn every_reason_renders_in_both_languages() {
        for (reason, en, ru) in cases() {
            assert_eq!(reason.to_string(), en);
            assert_eq!(reason.text().render(Lang::En), en);
            assert_eq!(reason.text().render(Lang::Ru), ru);
        }
    }

    #[test]
    fn a_refused_name_names_its_problem_in_both_languages() {
        let reason = FailReason::Pack(PackError::UnsafeName {
            name: "CON".into(),
            problem: NameProblem::ReservedName,
        });
        assert_eq!(
            reason.to_string(),
            "the driver pack entry \"CON\" is refused: it uses a reserved device name"
        );
        assert_eq!(
            reason.text().render(Lang::Ru),
            "элемент пакета драйвера \"CON\" отклонён: это зарезервированное имя устройства"
        );
    }
}

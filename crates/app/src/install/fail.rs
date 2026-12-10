//! Why an install attempt failed before or around its setup, typed until
//! it is shown: the VB-CABLE runner's, the driver runner's and the shell's
//! for a runner it could not start. Pure.

use std::fmt;
use std::path::PathBuf;

use super::archive::PackError;
use super::manifest::Mismatch;
use super::os_error::OsError;
use crate::lang::Lang;
use crate::text::{Text, mismatch_text};

/// Why an install attempt failed. The VB-CABLE runner's OS failures are
/// typed [`OsError`]s; every other io or OS detail is kept as its text.
/// Its `Display` is the English text the log shows; the window renders
/// [`FailReason::text`] in its language, the details as they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailReason {
    // The VB-CABLE runner's.
    /// The machine-wide install lock could not be taken.
    Lock(OsError),
    /// An earlier attempt's folder could not be removed.
    Cleanup(OsError),
    /// There is no work root to install from.
    NoFolder(OsError),
    /// The attempt's folder could not be created.
    CreateFolder(OsError),
    /// The pack was refused.
    Pack(PackError),
    /// Writing or checking the extracted pack failed in the OS.
    Extract(OsError),
    /// The setup could not be started.
    Launch(OsError),
    /// Waiting for the setup failed.
    LostTrack(OsError),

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
        match self {
            FailReason::Lock(d) => Text::InstallLockFailed { detail: d.clone() },
            FailReason::Cleanup(d) => Text::InstallCleanupFailed { detail: d.clone() },
            FailReason::NoFolder(d) => Text::InstallNoFolder { detail: d.clone() },
            FailReason::CreateFolder(d) => Text::InstallCreateFolder { detail: d.clone() },
            FailReason::Pack(error) => Text::InstallPack {
                error: Box::new(error.text()),
            },
            FailReason::Extract(d) => Text::InstallExtract { detail: d.clone() },
            FailReason::Launch(d) => Text::InstallLaunch { detail: d.clone() },
            FailReason::LostTrack(d) => Text::InstallLostTrack { detail: d.clone() },
            FailReason::BrokenManifest(d) => Text::InstallManifestBroken { detail: d.clone() },
            FailReason::NoLongerMatches(mismatch) => Text::InstallNoLongerMatches {
                mismatch: Box::new(mismatch_text(mismatch)),
            },
            FailReason::NotUtf8Path(path) => Text::InstallPathNotUtf8 {
                path: path.display().to_string(),
            },
            FailReason::CannotStart(d) => Text::InstallCannotStart { detail: d.clone() },
            FailReason::OneClickUnavailable => Text::InstallOneClickUnavailable,
            FailReason::NoPack => Text::InstallNoPack,
            FailReason::BadPin(d) => Text::InstallBadPin { detail: d.clone() },
            FailReason::DriverUnavailable => Text::InstallDriverUnavailable,
            FailReason::NoPayload => Text::InstallNoDriver,
            FailReason::NoThread(d) => Text::InstallNoThread { detail: d.clone() },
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
    use crate::install::os_error::OsStep;

    /// Every reason with its English text (today's) and an independent
    /// Russian expectation.
    fn cases() -> Vec<(FailReason, &'static str, &'static str)> {
        vec![
            (
                FailReason::Lock(OsError::os("denied")),
                "cannot take the install lock: denied",
                "не удалось занять блокировку установки: denied",
            ),
            (
                FailReason::Cleanup(OsError::os("in use")),
                "cannot clean up an earlier attempt: in use",
                "не удалось убрать следы прошлой попытки: in use",
            ),
            (
                FailReason::NoFolder(OsError::app(OsStep::NoLocalAppData)),
                "no install folder: found no local app data directory",
                "нет папки для установки: не найдена локальная папка данных приложений",
            ),
            (
                FailReason::CreateFolder(OsError::new(
                    OsStep::Create(PathBuf::from(r"C:\w\attempt-1")),
                    "exists",
                )),
                "cannot create the install folder: cannot create C:\\w\\attempt-1: exists",
                "не удалось создать папку для установки: не удалось создать C:\\w\\attempt-1: exists",
            ),
            (
                FailReason::Pack(PackError::Link("a/b".into())),
                "the driver pack entry \"a/b\" is a link",
                "элемент пакета драйвера \"a/b\" является ссылкой",
            ),
            (
                FailReason::Extract(OsError::os("disk full")),
                "disk full",
                "не удалось распаковать пакет VB-CABLE: disk full",
            ),
            (
                FailReason::Launch(OsError::app(OsStep::NoProcess)),
                "cannot start the VB-CABLE setup: the VB-CABLE setup started no process",
                "не удалось запустить установщик VB-CABLE: установщик VB-CABLE не запустил процесс",
            ),
            (
                FailReason::LostTrack(OsError::new(OsStep::Wait, "error 6")),
                "lost track of the VB-CABLE setup: waiting for the VB-CABLE setup failed: error 6",
                "связь с установщиком VB-CABLE потеряна: не удалось дождаться завершения установщика VB-CABLE: error 6",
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

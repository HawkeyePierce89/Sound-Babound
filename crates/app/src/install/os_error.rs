//! A failure of the VB-CABLE install's OS layer ([`InstallerOs`]), typed
//! until it is shown: what the app was doing (its own words, with the path
//! where there is one) and the OS's own text. Pure.
//!
//! [`InstallerOs`]: super::InstallerOs

use std::fmt;
use std::path::PathBuf;

use crate::lang::Lang;
use crate::text::Text;

/// What the app was doing when the OS call failed: one app-written context
/// each, with its path where it has one. Most are constructed only by the
/// Windows implementation.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OsStep {
    /// Creating the machine-wide install mutex.
    CreateMutex,
    /// The install mutex's name holds a NUL.
    MutexNameNul,
    /// There is no local app data directory.
    NoLocalAppData,
    /// Creating a directory or a file.
    Create(PathBuf),
    /// Writing a file.
    Write(PathBuf),
    /// Opening a file or a directory.
    Open(PathBuf),
    /// Reading a directory's metadata.
    Read(PathBuf),
    /// What should be a plain directory is not one (a link, or a file).
    NotPlainDir(PathBuf),
    /// A path handed to the OS holds a NUL.
    PathHasNul(PathBuf),
    /// The setup's arguments hold a NUL.
    ArgsHaveNul,
    /// The elevated launch started no process.
    NoProcess,
    /// Waiting for the setup failed.
    Wait,
    /// The setup's exit code could not be read.
    ExitCode,
    /// A bare OS error, with no layer of the app's own.
    Os,
}

/// An OS call of the install failed: what the app was doing and the OS's
/// text, if there is one. Its `Display` is the English text the log shows
/// (`<context>: <os text>`, the context alone, or the OS text alone); the
/// window renders [`OsError::text`] in its language, the path and the OS
/// text as they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsError {
    pub what: OsStep,
    pub os: Option<String>,
}

impl OsError {
    /// `what` failed with the OS's `error`.
    pub fn new(what: OsStep, error: impl fmt::Display) -> OsError {
        OsError {
            what,
            os: Some(error.to_string()),
        }
    }

    /// `what` failed, with no OS text: the app's own finding. Only the
    /// Windows implementation constructs one.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn app(what: OsStep) -> OsError {
        OsError { what, os: None }
    }

    /// A bare OS error, with no layer of the app's own.
    pub fn os(error: impl fmt::Display) -> OsError {
        OsError::new(OsStep::Os, error)
    }

    /// The app's own words for the step, `None` for a bare OS error.
    fn context(&self) -> Option<Text> {
        let path = |path: &PathBuf| path.display().to_string();
        Some(match &self.what {
            OsStep::CreateMutex => Text::OsCreateMutex,
            OsStep::MutexNameNul => Text::OsMutexNameNul,
            OsStep::NoLocalAppData => Text::OsNoLocalAppData,
            OsStep::Create(p) => Text::OsCreate { path: path(p) },
            OsStep::Write(p) => Text::OsWrite { path: path(p) },
            OsStep::Open(p) => Text::OsOpen { path: path(p) },
            OsStep::Read(p) => Text::OsRead { path: path(p) },
            OsStep::NotPlainDir(p) => Text::OsNotPlainDir { path: path(p) },
            OsStep::PathHasNul(p) => Text::OsPathHasNul { path: path(p) },
            OsStep::ArgsHaveNul => Text::OsArgsHaveNul,
            OsStep::NoProcess => Text::OsNoProcess,
            OsStep::Wait => Text::OsWait,
            OsStep::ExitCode => Text::OsExitCode,
            OsStep::Os => return None,
        })
    }

    /// The failure as a UI text: the app's words in the language, the path
    /// and the OS text as they are.
    pub fn text(&self) -> Text {
        match (self.context(), &self.os) {
            (Some(context), Some(os)) => Text::OsFailure {
                context: Box::new(context),
                os: os.clone(),
            },
            (Some(context), None) => context,
            (None, os) => Text::OsMessage {
                os: os.clone().unwrap_or_default(),
            },
        }
    }
}

impl fmt::Display for OsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

impl std::error::Error for OsError {}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const DIR: &str = r"C:\Users\Тест\AppData\Local\sound-babound\vbcable-install\attempt-1";
    const OS: &str = "Access is denied. (os error 5)";

    fn dir() -> PathBuf {
        Path::new(DIR).to_path_buf()
    }

    /// Every step, with and without an OS text: the English is the text
    /// the `anyhow` chains gave (`{:#}`), and the Russian an independently
    /// written literal holding only the path and the OS text in English.
    #[test]
    fn every_step_renders_in_both_languages() {
        let cases: Vec<(OsStep, String, String)> = vec![
            (
                OsStep::CreateMutex,
                "cannot create the install mutex".to_owned(),
                "не удалось создать мьютекс установки".to_owned(),
            ),
            (
                OsStep::MutexNameNul,
                "the install mutex's name contains a NUL".to_owned(),
                "имя мьютекса установки содержит символ NUL".to_owned(),
            ),
            (
                OsStep::NoLocalAppData,
                "found no local app data directory".to_owned(),
                "не найдена локальная папка данных приложений".to_owned(),
            ),
            (
                OsStep::Create(dir()),
                format!("cannot create {DIR}"),
                format!("не удалось создать {DIR}"),
            ),
            (
                OsStep::Write(dir()),
                format!("cannot write {DIR}"),
                format!("не удалось записать {DIR}"),
            ),
            (
                OsStep::Open(dir()),
                format!("cannot open {DIR}"),
                format!("не удалось открыть {DIR}"),
            ),
            (
                OsStep::Read(dir()),
                format!("cannot read {DIR}"),
                format!("не удалось прочитать {DIR}"),
            ),
            (
                OsStep::NotPlainDir(dir()),
                format!("{DIR} is not a plain directory"),
                format!("{DIR} не является обычной папкой"),
            ),
            (
                OsStep::PathHasNul(dir()),
                format!("{DIR} contains a NUL"),
                format!("{DIR} содержит символ NUL"),
            ),
            (
                OsStep::ArgsHaveNul,
                "the setup arguments contain a NUL".to_owned(),
                "аргументы установщика содержат символ NUL".to_owned(),
            ),
            (
                OsStep::NoProcess,
                "the VB-CABLE setup started no process".to_owned(),
                "установщик VB-CABLE не запустил процесс".to_owned(),
            ),
            (
                OsStep::Wait,
                "waiting for the VB-CABLE setup failed".to_owned(),
                "не удалось дождаться завершения установщика VB-CABLE".to_owned(),
            ),
            (
                OsStep::ExitCode,
                "cannot read the VB-CABLE setup's exit code".to_owned(),
                "не удалось прочитать код завершения установщика VB-CABLE".to_owned(),
            ),
        ];
        for (what, en, ru) in cases {
            let alone = OsError::app(what.clone());
            assert_eq!(alone.to_string(), en);
            assert_eq!(alone.text().render(Lang::En), en);
            assert_eq!(alone.text().render(Lang::Ru), ru);
            let with_os = OsError::new(what, OS);
            assert_eq!(with_os.to_string(), format!("{en}: {OS}"));
            assert_eq!(with_os.text().render(Lang::Ru), format!("{ru}: {OS}"));
        }
    }

    #[test]
    fn a_bare_os_error_is_its_text_in_both_languages() {
        let bare = OsError::os(OS);
        assert_eq!(bare.what, OsStep::Os);
        assert_eq!(bare.to_string(), OS);
        for lang in Lang::ALL {
            assert_eq!(bare.text().render(lang), OS);
        }
        assert_eq!(OsError::app(OsStep::Os).to_string(), "");
    }

    /// The text `anyhow`'s `{:#}` gave for the same chain, before the
    /// errors were typed.
    #[test]
    fn the_english_is_the_old_anyhow_chain() {
        use anyhow::Context;
        let io = std::io::Error::other(OS);
        let old = Err::<(), _>(io)
            .with_context(|| format!("cannot create {DIR}"))
            .unwrap_err();
        assert_eq!(
            OsError::new(OsStep::Create(dir()), OS).to_string(),
            format!("{old:#}")
        );
        let old = None::<()>
            .context("found no local app data directory")
            .unwrap_err();
        assert_eq!(
            OsError::app(OsStep::NoLocalAppData).to_string(),
            format!("{old:#}")
        );
        let old = anyhow::Error::from(std::io::Error::other(OS));
        assert_eq!(OsError::os(OS).to_string(), format!("{old:#}"));
    }
}

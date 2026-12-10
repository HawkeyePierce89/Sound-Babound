//! The catalogue's entries, by area. Each is declared once, with both
//! renderings; see [`catalogue!`](super) for the form.
//!
//! The Russian texts address the user as «вы», write «ё», use «…» and
//! «» quotes and no exclamation marks, and keep product, device and file
//! names, config keys and codes as they are. The glossary:
//!
//! - "Mic to call": «Микрофон в звонок»;
//! - virtual mic (device): виртуальный микрофон (устройство);
//! - microphone (the capture): микрофон; its access: доступ к микрофону;
//! - sounds, the call: звуки, звонок;
//! - config: конфигурация; log: журнал ("see log": «см. журнал»);
//! - input device, default input: устройство ввода, вход по умолчанию;
//! - on, off (a state): вкл., выкл.

use crate::text::TextValue;
use babound_engine::BuildErrorKind;

use crate::lang::Lang;

catalogue! {
    // The tray's fixed items.

    /// The item that shows the main window.
    TrayOpen => NotPainted {
        en: "Open Sound-Babound",
        ru: "Открыть Sound-Babound",
    }
    /// The placeholder listed when the board has no sounds.
    TrayNoSounds => NotPainted {
        en: "No sounds configured",
        ru: "Звуки не настроены",
    }
    /// Stops every sound.
    TrayStopAll => NotPainted {
        en: "Stop all",
        ru: "Остановить все",
    }
    /// Reloads the config file.
    TrayReload => NotPainted {
        en: "Reload config",
        ru: "Перезагрузить конфигурацию",
    }
    /// Opens the folder that holds the config file.
    TrayOpenConfigFolder => NotPainted {
        en: "Open config folder",
        ru: "Открыть папку конфигурации",
    }
    /// Quits the app.
    TrayQuit => NotPainted {
        en: "Quit",
        ru: "Выход",
    }

    // The tray's "Mic to call" item.

    /// The mic is on.
    MicToggleOn => NotPainted {
        en: "Mic to call: on",
        ru: "Микрофон в звонок: вкл.",
    }
    /// The mic is off.
    MicToggleOff => NotPainted {
        en: "Mic to call: off",
        ru: "Микрофон в звонок: выкл.",
    }
    /// The mic is off and turning it on is refused: the virtual device is
    /// absent.
    MicToggleRefused => NotPainted {
        en: "Mic to call: off (no virtual device)",
        ru: "Микрофон в звонок: выкл. (нет виртуального устройства)",
    }
    /// Why "Mic to call" cannot be turned on while the device is absent.
    MicOnRefusal => Proportional {
        en: "No virtual mic device: install it first",
        ru: "Нет виртуального микрофона: сначала установите его",
    }

    // The tray's mic status line.

    /// The mic path is off.
    MicStatusOff => NotPainted {
        en: "Virtual mic: off",
        ru: "Виртуальный микрофон: выключен",
    }
    /// The mic path is starting.
    MicStatusStarting => NotPainted {
        en: "Virtual mic: starting",
        ru: "Виртуальный микрофон: запуск",
    }
    /// No output matches the virtual device: the platform's note.
    MicStatusNotFound { note: Box<Text> = Box::new(Text::MicNotFoundOther) } => NotPainted {
        en: format!("Virtual mic: {}", note.value(Lang::En)),
        ru: format!("Виртуальный микрофон: {}", note.value(Lang::Ru)),
    }
    /// The mic sink failed to build.
    MicStatusError => NotPainted {
        en: "Virtual mic: error, see log",
        ru: "Виртуальный микрофон: ошибка, см. журнал",
    }
    /// The mic sink plays into `device` and the microphone is heard (or
    /// starting).
    MicStatusActive { device: String = "‹a›".to_owned() } => NotPainted {
        en: format!("Virtual mic: {device} (active)"),
        ru: format!("Виртуальный микрофон: {device} (активен)"),
    }
    /// The mic sink plays into `device`, but microphone access is denied.
    MicStatusActiveDenied { device: String = "‹a›".to_owned() } => NotPainted {
        en: format!("Virtual mic: {device} (active, microphone access denied)"),
        ru: format!("Виртуальный микрофон: {device} (активен, доступ к микрофону запрещён)"),
    }
    /// The mic sink plays into `device`, but the capture is unavailable.
    MicStatusActiveUnavailable {
        device: String = "‹a›".to_owned(),
        kind: BuildErrorKind = BuildErrorKind::NoDevice,
    } => NotPainted {
        en: format!(
            "Virtual mic: {device} (active, microphone unavailable: {})",
            kind.value(Lang::En)
        ),
        ru: format!(
            "Виртуальный микрофон: {device} (активен, микрофон недоступен: {})",
            kind.value(Lang::Ru)
        ),
    }

    // The platform's note for a virtual device no output matches, one per
    // OS. Each is constructed only by its own OS's platform module.

    /// macOS: the driver is not installed.
    #[allow(dead_code)]
    MicNotFoundMacos => NotPainted {
        en: "not found, install the Sound-Babound Mic driver",
        ru: "не найден, установите драйвер Sound-Babound Mic",
    }
    /// Windows: VB-CABLE is not installed.
    #[allow(dead_code)]
    MicNotFoundWindows => NotPainted {
        en: "not found, install VB-CABLE from the Sound-Babound window",
        ru: "не найден, установите VB-CABLE из окна Sound-Babound",
    }
    /// Linux: the app creates the device itself, so creating it failed.
    #[allow(dead_code)]
    MicNotFoundLinux => NotPainted {
        en: "could not create it, see log",
        ru: "не удалось создать, см. журнал",
    }
    /// Every other OS: the configured device is not there.
    #[allow(dead_code)]
    MicNotFoundOther => NotPainted {
        en: "not found, check [mic] virtual_device",
        ru: "не найден, проверьте [mic] virtual_device",
    }

    // Why the capture failed to build, short (the full error is logged).

    /// The default input is the virtual mic device itself.
    CaptureFeedbackExcluded => Proportional {
        en: "default input is the virtual mic device",
        ru: "вход по умолчанию — виртуальный микрофон",
    }
    /// There is no input device.
    CaptureNoDevice => Proportional {
        en: "no input device",
        ru: "нет устройства ввода",
    }
    /// The input device was not found.
    CaptureDeviceNotFound => Proportional {
        en: "input device not found",
        ru: "устройство ввода не найдено",
    }
    /// Any other build error.
    CaptureError => Proportional {
        en: "error, see log",
        ru: "ошибка, см. журнал",
    }

    // The main window's mic indicator chip.

    /// The mic is off in the config.
    IndicatorOff => Proportional {
        en: "Mic off",
        ru: "Микрофон выкл.",
    }
    /// The mic is enabled but its path is not running.
    IndicatorNotRunning => Proportional {
        en: "Mic not running, see log",
        ru: "Микрофон не работает, см. журнал",
    }
    /// The device or the mic sink is starting.
    IndicatorStarting => Proportional {
        en: "Mic starting…",
        ru: "Микрофон запускается…",
    }
    /// No output matches the virtual device.
    IndicatorNotFound => Proportional {
        en: "Virtual mic device not found",
        ru: "Виртуальный микрофон не найден",
    }
    /// The mic sink failed.
    IndicatorError => Proportional {
        en: "Virtual mic error, see log",
        ru: "Ошибка виртуального микрофона, см. журнал",
    }
    /// The mic sink and the capture run.
    IndicatorOn => Proportional {
        en: "Mic on",
        ru: "Микрофон вкл.",
    }
    /// The capture is starting.
    IndicatorCaptureStarting => Proportional {
        en: "Microphone starting…",
        ru: "Захват микрофона запускается…",
    }
    /// Microphone access is denied; the mic sink still runs.
    IndicatorDenied => Proportional {
        en: "Microphone access denied; sounds still reach the call",
        ru: "Доступ к микрофону запрещён; звуки всё равно попадают в звонок",
    }
    /// The capture is unavailable; the mic sink still runs.
    IndicatorUnavailable { kind: BuildErrorKind = BuildErrorKind::NoDevice } => Proportional {
        en: format!(
            "Microphone unavailable ({}); sounds still reach the call",
            kind.value(Lang::En)
        ),
        ru: format!(
            "Микрофон недоступен ({}); звуки всё равно попадают в звонок",
            kind.value(Lang::Ru)
        ),
    }
    /// The chip's tooltip: what a click on it does.
    ChipTooltip => Proportional {
        en: "Shows the full virtual mic report",
        ru: "Показывает полный отчёт о виртуальном микрофоне",
    }
}

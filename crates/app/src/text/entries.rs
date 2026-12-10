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

    // Why the config file did not load: the banner's error inset (and the
    // message bar after a failed reload). The path and the io or TOML
    // detail are shown as they are.

    /// The file could not be read.
    ConfigReadFailed {
        path: String = "‹p›".to_owned(),
        detail: String = "‹d›".to_owned(),
    } => Monospace {
        en: format!("failed to read config {path}: {detail}"),
        ru: format!("не удалось прочитать конфигурацию {path}: {detail}"),
    }
    /// The file is not a valid config.
    ConfigParseFailed {
        path: String = "‹p›".to_owned(),
        detail: String = "‹d›".to_owned(),
    } => Monospace {
        en: format!("failed to parse config {path}: invalid config: {detail}"),
        ru: format!("не удалось разобрать конфигурацию {path}: ошибка в конфигурации: {detail}"),
    }

    // Why an edit failed to save: the message bar.

    /// Another editor held the config's edit lock past the timeout.
    ConfigLockBusy { path: String = "‹p›".to_owned() } => Proportional {
        en: format!("failed to lock config {path}: another editor holds the config lock"),
        ru: format!("не удалось заблокировать конфигурацию {path}: её заблокировал другой редактор"),
    }
    /// The edit lock could not be taken.
    ConfigLockFailed {
        path: String = "‹p›".to_owned(),
        detail: String = "‹d›".to_owned(),
    } => Proportional {
        en: format!("failed to lock config {path}: {detail}"),
        ru: format!("не удалось заблокировать конфигурацию {path}: {detail}"),
    }
    /// The config's path has no file name.
    ConfigNoFileName { path: String = "‹p›".to_owned() } => Proportional {
        en: format!("failed to lock config {path}: no file name"),
        ru: format!("не удалось заблокировать конфигурацию {path}: в пути нет имени файла"),
    }
    /// The file to edit is not a valid config.
    ConfigUpdateParse {
        path: String = "‹p›".to_owned(),
        detail: String = "‹d›".to_owned(),
    } => Proportional {
        en: format!("failed to update config {path}: invalid config: {detail}"),
        ru: format!("не удалось изменить конфигурацию {path}: ошибка в конфигурации: {detail}"),
    }
    /// The edited file would not be a valid config.
    ConfigUpdateInvalid {
        path: String = "‹p›".to_owned(),
        detail: String = "‹d›".to_owned(),
    } => Proportional {
        en: format!(
            "failed to update config {path}: the edit would leave an invalid config: \
             invalid config: {detail}"
        ),
        ru: format!(
            "не удалось изменить конфигурацию {path}: после изменения конфигурация \
             стала бы недопустимой: ошибка в конфигурации: {detail}"
        ),
    }
    /// The edited file could not be written.
    ConfigWriteFailed {
        path: String = "‹p›".to_owned(),
        detail: String = "‹d›".to_owned(),
    } => Proportional {
        en: format!("failed to write config {path}: {detail}"),
        ru: format!("не удалось записать конфигурацию {path}: {detail}"),
    }
    /// The edit does not apply to the file, for `reason`.
    ConfigUpdateFailed {
        path: String = "‹p›".to_owned(),
        reason: Box<Text> = Box::new(Text::EditBuiltinRow),
    } => Proportional {
        en: format!("failed to update config {path}: {}", reason.value(Lang::En)),
        ru: format!("не удалось изменить конфигурацию {path}: {}", reason.value(Lang::Ru)),
    }

    // Why an edit does not apply to the file.

    /// The target sound changed in the file since the window read it.
    EditTargetChanged => Proportional {
        en: "the sound changed in the config file meanwhile; reload the config and try again",
        ru: "звук тем временем изменился в файле конфигурации; перезагрузите конфигурацию и попробуйте снова",
    }
    /// A built-in sound's row is renamed or removed.
    EditBuiltinRow => Proportional {
        en: "a built-in sound's row cannot be renamed or removed",
        ru: "строку встроенного звука нельзя переименовать или удалить",
    }
    /// A gain that is not a number (NaN or infinite).
    EditGainNotANumber { gain: String = "‹g›".to_owned() } => Proportional {
        en: format!("the gain {gain} is not a number"),
        ru: format!("громкость {gain} не является числом"),
    }
    /// The file's `mic` is not a table.
    EditMicNotATable => Proportional {
        en: "`mic` is not a table",
        ru: "`mic` не является таблицей",
    }
    /// The sound entry at `index` is not a table.
    EditSoundNotATable { index: usize = 7001 } => Proportional {
        en: format!("sound entry {index} is not a table"),
        ru: format!("запись звука {index} не является таблицей"),
    }
    /// The file's `sound` is not an array of tables.
    EditSoundsNotAnArray => Proportional {
        en: "`sound` is not an array of tables",
        ru: "`sound` не является массивом таблиц",
    }
    /// The sound entry at `index` is not in the file.
    EditSoundNotInFile { index: usize = 7001 } => Proportional {
        en: format!("sound entry {index} is not in the file"),
        ru: format!("записи звука {index} нет в файле"),
    }

    // Why the app refused an edit or a reload without trying it.

    /// The config file did not load.
    RefusalBroken => Proportional {
        en: "the config file has an error; fix it and reload the config before editing",
        ru: "в файле конфигурации ошибка; исправьте её и перезагрузите конфигурацию, прежде чем что-то менять",
    }
    /// The config file's location is unknown.
    RefusalNoConfigFile => Proportional {
        en: "the config file location is unknown",
        ru: "расположение файла конфигурации неизвестно",
    }
    /// The app is quitting.
    RefusalShuttingDown => Proportional {
        en: "the app is quitting",
        ru: "приложение завершает работу",
    }

    // Why a sound cannot play: the disabled Play button's tooltip. The
    // config value, the file's label and the io or decoder detail are
    // shown as they are.

    /// The sound's path is empty.
    SoundPathEmpty => Proportional {
        en: "path is empty",
        ru: "путь пуст",
    }
    /// `builtin:<name>` names no built-in sound; every built-in is listed.
    SoundUnknownBuiltin { raw: String = "‹r›".to_owned() } => Proportional {
        en: format!(
            "unknown built-in sound {raw:?}; available: {}",
            crate::config::available_builtins()
        ),
        ru: format!(
            "неизвестный встроенный звук {raw:?}; доступны: {}",
            crate::config::available_builtins()
        ),
    }
    /// The file could not be read.
    SoundCannotRead {
        label: String = "‹l›".to_owned(),
        detail: String = "‹d›".to_owned(),
    } => Proportional {
        en: format!("{label}: cannot read: {detail}"),
        ru: format!("{label}: не удалось прочитать: {detail}"),
    }
    /// The container or codec is not supported.
    SoundUnsupported {
        label: String = "‹l›".to_owned(),
        reason: String = "‹d›".to_owned(),
    } => Proportional {
        en: format!("{label}: unsupported format: {reason}"),
        ru: format!("{label}: неподдерживаемый формат: {reason}"),
    }
    /// The container has no decodable audio track.
    SoundNoAudioTrack { label: String = "‹l›".to_owned() } => Proportional {
        en: format!("{label}: no audio track"),
        ru: format!("{label}: нет звуковой дорожки"),
    }
    /// Decoding failed before any audio came out.
    SoundDecodeError {
        label: String = "‹l›".to_owned(),
        reason: String = "‹d›".to_owned(),
    } => Proportional {
        en: format!("{label}: decode error: {reason}"),
        ru: format!("{label}: ошибка декодирования: {reason}"),
    }
    /// The source decoded to no audio frames.
    SoundNoFrames { label: String = "‹l›".to_owned() } => Proportional {
        en: format!("{label}: no audio frames"),
        ru: format!("{label}: нет звуковых кадров"),
    }

    // A row's or the Stop all field's problem, the line under it.

    /// The name draft is blank.
    ProblemBlankName => Proportional {
        en: "The name is empty.",
        ru: "Имя пустое.",
    }
    /// The hotkey does not parse: the parser's `error`.
    ProblemHotkeyInvalid {
        error: Box<Text> = Box::new(Text::HotkeyInvalid {
            spec: "‹s›".to_owned(),
            detail: "‹d›".to_owned(),
        }),
    } => Proportional {
        en: format!("The hotkey is not valid: {}.", error.value(Lang::En)),
        ru: format!("Горячая клавиша недопустима: {}.", error.value(Lang::Ru)),
    }
    /// `spec` does not parse; the parser's `detail` is shown as it is.
    HotkeyInvalid {
        spec: String = "‹s›".to_owned(),
        detail: String = "‹d›".to_owned(),
    } => Proportional {
        en: format!("invalid hotkey {spec:?}: {detail}"),
        ru: format!("недопустимая горячая клавиша {spec:?}: {detail}"),
    }
    /// Another field already has the hotkey: its `owner`.
    ProblemHotkeyDuplicate { owner: Box<Text> = Box::new(Text::OwnerOtherSound) } => Proportional {
        en: format!("The hotkey is also used by {}.", owner.value(Lang::En)),
        ru: format!("Эта горячая клавиша уже занята: {}.", owner.value(Lang::Ru)),
    }
    /// The duplicate's owner is the Stop all hotkey.
    OwnerStopAll => Proportional {
        en: "\"Stop all\"",
        ru: "«Остановить все»",
    }
    /// The duplicate's owner is the sound row `name`.
    OwnerSound { name: String = "‹n›".to_owned() } => Proportional {
        en: format!("{name:?}"),
        ru: format!("«{name}»"),
    }
    /// The duplicate's owner is a sound the window no longer lists.
    OwnerOtherSound => Proportional {
        en: "another sound",
        ru: "другой звук",
    }

    // Why "Add sound…" cannot add the picked file.

    /// The picked path is not UTF-8, which the config file cannot hold.
    NotUtf8Path { path: String = "‹p›".to_owned() } => Proportional {
        en: format!("{path} is not a UTF-8 path"),
        ru: format!("путь {path} не в кодировке UTF-8"),
    }

    // Why an audition did not play: the message bar. The sound's name and
    // the io or OS detail are shown as they are.

    /// The row's path does not resolve, for `reason`.
    AuditionCannotPlay {
        name: String = "‹n›".to_owned(),
        reason: Box<Text> = Box::new(Text::SoundPathEmpty),
    } => Proportional {
        en: format!("cannot play {name:?}: {}", reason.value(Lang::En)),
        ru: format!("не удалось воспроизвести «{name}»: {}", reason.value(Lang::Ru)),
    }
    /// The app's own executable was not found.
    AuditionNoExecutable { detail: String = "‹d›".to_owned() } => Proportional {
        en: format!("cannot find the app's executable: {detail}"),
        ru: format!("не удалось найти исполняемый файл приложения: {detail}"),
    }
    /// The audition's process did not start.
    AuditionStart { detail: String = "‹d›".to_owned() } => Proportional {
        en: format!("cannot start the audition: {detail}"),
        ru: format!("не удалось запустить прослушивание: {detail}"),
    }
    /// The thread that waits for the audition did not start.
    AuditionWaiter { detail: String = "‹d›".to_owned() } => Proportional {
        en: format!("cannot start the audition waiter thread: {detail}"),
        ru: format!("не удалось запустить поток ожидания прослушивания: {detail}"),
    }
    /// The audition failed without a message: its exit `status`.
    AuditionNoOutput { status: String = "‹s›".to_owned() } => Proportional {
        en: format!("the sound did not play ({status})"),
        ru: format!("звук не воспроизвёлся ({status})"),
    }
    /// Waiting for the audition's process failed.
    AuditionWait { detail: String = "‹d›".to_owned() } => Proportional {
        en: format!("the sound did not play (cannot wait for the audition: {detail})"),
        ru: format!("звук не воспроизвёлся (не удалось дождаться прослушивания: {detail})"),
    }
}

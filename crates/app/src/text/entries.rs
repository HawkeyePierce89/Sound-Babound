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
use babound_engine::{BackendDetail, BuildErrorKind, DeviceName};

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
    MicStatusActive { device: DeviceName = DeviceName::Named("‹a›".to_owned()) } => NotPainted {
        en: format!("Virtual mic: {} (active)", device.value(Lang::En)),
        ru: format!("Виртуальный микрофон: {} (активен)", device.value(Lang::Ru)),
    }
    /// The mic sink plays into `device`, but microphone access is denied.
    MicStatusActiveDenied { device: DeviceName = DeviceName::Named("‹a›".to_owned()) } => NotPainted {
        en: format!(
            "Virtual mic: {} (active, microphone access denied)",
            device.value(Lang::En)
        ),
        ru: format!(
            "Виртуальный микрофон: {} (активен, доступ к микрофону запрещён)",
            device.value(Lang::Ru)
        ),
    }
    /// The mic sink plays into `device`, but the capture is unavailable.
    MicStatusActiveUnavailable {
        device: DeviceName = DeviceName::Named("‹a›".to_owned()),
        kind: BuildErrorKind = BuildErrorKind::NoDevice,
    } => NotPainted {
        en: format!(
            "Virtual mic: {} (active, microphone unavailable: {})",
            device.value(Lang::En),
            kind.value(Lang::En)
        ),
        ru: format!(
            "Виртуальный микрофон: {} (активен, микрофон недоступен: {})",
            device.value(Lang::Ru),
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

    // Why a headless read of the config fell back or adjusted a value: the
    // mic report's notes (and `play`'s, in English). The path, config keys
    // and the io or TOML details are shown as they are.

    /// There is no config file at `path`.
    NoteNoConfigFile { path: String = "‹p›".to_owned() } => Monospace {
        en: format!("no config file at {path}; using the defaults (mic off)"),
        ru: format!(
            "файла конфигурации нет: {path}; используются значения по умолчанию (микрофон выкл.)"
        ),
    }
    /// The file could not be read.
    NoteUnreadable {
        path: String = "‹p›".to_owned(),
        detail: String = "‹d›".to_owned(),
    } => Monospace {
        en: format!("cannot read {path} ({detail}); using the defaults (mic off)"),
        ru: format!(
            "не удалось прочитать {path} ({detail}); используются значения по умолчанию \
             (микрофон выкл.)"
        ),
    }
    /// The file is not a valid config.
    NoteMalformed {
        path: String = "‹p›".to_owned(),
        detail: String = "‹d›".to_owned(),
    } => Monospace {
        en: format!("{path} is malformed (invalid config: {detail}); using the defaults (mic off)"),
        ru: format!(
            "{path}: ошибка в конфигурации ({detail}); используются значения по умолчанию \
             (микрофон выкл.)"
        ),
    }
    /// The config file's location is unknown.
    NoteCannotLocate { detail: String = "‹d›".to_owned() } => Monospace {
        en: format!("cannot locate the config file ({detail}); using the defaults (mic off)"),
        ru: format!(
            "не удалось определить расположение файла конфигурации ({detail}); используются \
             значения по умолчанию (микрофон выкл.)"
        ),
    }
    /// The gain `what` (a config key) is NaN.
    NoteGainNaN { what: String = "‹w›".to_owned() } => Monospace {
        en: format!("{what} is NaN, using 1.0"),
        ru: format!("{what} — не число (NaN), используется 1.0"),
    }
    /// The gain `what` is outside the allowed range and clamped.
    NoteGainClamped {
        what: String = "‹w›".to_owned(),
        value: String = "‹v›".to_owned(),
        clamped: String = "‹c›".to_owned(),
    } => Monospace {
        en: format!(
            "{what} {value} is outside [{}, {}], clamped to {clamped}",
            crate::hotkeys::MIN_GAIN,
            crate::hotkeys::MAX_GAIN
        ),
        ru: format!(
            "{what} {value} вне диапазона [{}, {}], ограничено до {clamped}",
            crate::hotkeys::MIN_GAIN,
            crate::hotkeys::MAX_GAIN
        ),
    }
    /// `master_gain` is NaN, so its `default` is used.
    NoteMasterGainNaN { default: String = "‹g›".to_owned() } => Monospace {
        en: format!("master_gain is NaN, using {default}"),
        ru: format!("master_gain — не число (NaN), используется {default}"),
    }
    /// `[mic] virtual_device` is blank, so the platform's `default` is used.
    NoteEmptyVirtualDevice { default: String = "‹v›".to_owned() } => Monospace {
        en: format!("mic.virtual_device is empty, using the default {default:?}"),
        ru: format!("mic.virtual_device пуст, используется устройство по умолчанию {default:?}"),
    }

    // The mic report, line by line, in monospace. Config values (patterns,
    // UIDs) keep their quotes; real device names and the backend's detail
    // are shown as they are.

    /// The config file's path.
    ReportConfigFile { path: String = "‹p›".to_owned() } => Monospace {
        en: format!("Config file: {path}"),
        ru: format!("Файл конфигурации: {path}"),
    }
    /// The config file's path could not be determined.
    ReportConfigUnknown => Monospace {
        en: "Config file: unknown",
        ru: "Файл конфигурации: неизвестен",
    }
    /// One note, under the config file's line.
    ReportNote { note: Box<Text> = Box::new(Text::NoteGainNaN { what: "‹w›".to_owned() }) } => Monospace {
        en: format!("note: {}", note.value(Lang::En)),
        ru: format!("примечание: {}", note.value(Lang::Ru)),
    }
    /// "Mic to call" is on.
    ReportMicOn => Monospace {
        en: "Mic to call: on",
        ru: "Микрофон в звонок: вкл.",
    }
    /// "Mic to call" is off.
    ReportMicOff => Monospace {
        en: "Mic to call: off (turn it on from the tray, or set [mic] enabled = true)",
        ru: "Микрофон в звонок: выкл. (включите его из меню в трее или задайте [mic] enabled = true)",
    }
    /// The virtual device is found by its exact `uid`.
    ReportDeviceId { uid: String = "‹u›".to_owned() } => Monospace {
        en: format!("Virtual device ID: {uid:?}"),
        ru: format!("ID виртуального устройства: {uid:?}"),
    }
    /// The virtual device is found by `pattern`, preferring `prefer`.
    ReportDevicePatternPreferring {
        pattern: String = "‹p›".to_owned(),
        prefer: String = "‹f›".to_owned(),
    } => Monospace {
        en: format!("Virtual device pattern: {pattern:?} (prefers a {prefer:?} device)"),
        ru: format!("Шаблон виртуального устройства: {pattern:?} (предпочтительно {prefer:?})"),
    }
    /// The virtual device is found by `pattern`.
    ReportDevicePattern { pattern: String = "‹p›".to_owned() } => Monospace {
        en: format!("Virtual device pattern: {pattern:?}"),
        ru: format!("Шаблон виртуального устройства: {pattern:?}"),
    }
    /// The virtual device the mic sink would open.
    ReportDevice { device: Box<Text> = Box::new(Text::ReportConfigUnknown) } => Monospace {
        en: format!("Virtual device: {}", device.value(Lang::En)),
        ru: format!("Виртуальное устройство: {}", device.value(Lang::Ru)),
    }
    /// No output matches the virtual device.
    ReportDeviceNotFound => Monospace {
        en: "Virtual device: not found",
        ru: "Виртуальное устройство: не найдено",
    }
    /// The virtual device could not be resolved, for `error`.
    ReportDeviceError { error: Box<Text> = Box::new(Text::BuildNoDevice) } => Monospace {
        en: format!("Virtual device: error ({})", error.value(Lang::En)),
        ru: format!("Виртуальное устройство: ошибка ({})", error.value(Lang::Ru)),
    }
    /// The capture is not probed: microphone access is denied.
    ReportInputNotOpened => Monospace {
        en: "Microphone input: not opened (microphone access denied)",
        ru: "Вход микрофона: не открыт (доступ к микрофону запрещён)",
    }
    /// The input the capture would open.
    ReportInput { input: Box<Text> = Box::new(Text::ReportConfigUnknown) } => Monospace {
        en: format!("Microphone input: {}", input.value(Lang::En)),
        ru: format!("Вход микрофона: {}", input.value(Lang::Ru)),
    }
    /// The capture falls back to `input` from the excluded `default`.
    ReportInputFallback {
        input: Box<Text> = Box::new(Text::ReportConfigUnknown),
        default: DeviceName = DeviceName::Named("‹a›".to_owned()),
    } => Monospace {
        en: format!(
            "Microphone input: {}, instead of the default input {:?}, which is the virtual mic",
            input.value(Lang::En),
            default.value(Lang::En)
        ),
        ru: format!(
            "Вход микрофона: {} вместо входа по умолчанию «{}», который является виртуальным \
             микрофоном",
            input.value(Lang::Ru),
            default.value(Lang::Ru)
        ),
    }
    /// The capture refuses the excluded `default` with no fallback known.
    ReportInputExcluded { default: DeviceName = DeviceName::Named("‹a›".to_owned()) } => Monospace {
        en: format!(
            "Microphone input: none (the default input {:?} is the virtual mic; the tray's \
             capture stays on the last physical input it used, if there was one)",
            default.value(Lang::En)
        ),
        ru: format!(
            "Вход микрофона: нет (вход по умолчанию «{}» — виртуальный микрофон; захват в трее \
             остаётся на последнем использованном физическом входе, если он был)",
            default.value(Lang::Ru)
        ),
    }
    /// There is no input device.
    ReportInputNone => Monospace {
        en: "Microphone input: none",
        ru: "Вход микрофона: нет",
    }
    /// The input could not be resolved, for `error`.
    ReportInputError { error: Box<Text> = Box::new(Text::BuildNoDevice) } => Monospace {
        en: format!("Microphone input: error ({})", error.value(Lang::En)),
        ru: format!("Вход микрофона: ошибка ({})", error.value(Lang::Ru)),
    }
    /// The OS microphone permission.
    ReportPermission { access: Box<Text> = Box::new(Text::AccessGranted) } => Monospace {
        en: format!("Microphone permission: {}", access.value(Lang::En)),
        ru: format!("Доступ к микрофону: {}", access.value(Lang::Ru)),
    }
    /// The virtual device is found and the microphone can be captured.
    ReportAvailable => Monospace {
        en: "Virtual mic: available",
        ru: "Виртуальный микрофон: доступен",
    }
    /// The virtual device is found, but the microphone cannot be captured.
    ReportSoundsOnly => Monospace {
        en: "Virtual mic: sounds only, the microphone cannot be passed through",
        ru: "Виртуальный микрофон: только звуки, микрофон передать нельзя",
    }
    /// The virtual device is not usable.
    ReportUnavailable => Monospace {
        en: "Virtual mic: unavailable",
        ru: "Виртуальный микрофон: недоступен",
    }
    /// A device and its default format.
    StreamDescription {
        name: DeviceName = DeviceName::Named("‹a›".to_owned()),
        rate: usize = 7001,
        channels: usize = 7002,
        format: String = "‹f›".to_owned(),
    } => Monospace {
        en: format!(
            "{} ({rate} Hz, {channels} ch, {format})",
            name.value(Lang::En)
        ),
        ru: format!(
            "{} ({rate} Гц, {channels} кан., {format})",
            name.value(Lang::Ru)
        ),
    }

    // The mic report's problems, the list at its end.

    /// No output has the virtual device's `uid`: the platform's `hint`.
    ProblemNoDeviceWithId {
        uid: String = "‹u›".to_owned(),
        hint: Box<Text> = Box::new(Text::MissingHintOther),
    } => Monospace {
        en: format!("no output device has the ID {uid:?}: {}", hint.value(Lang::En)),
        ru: format!("нет устройства вывода с ID {uid:?}: {}", hint.value(Lang::Ru)),
    }
    /// No output matches `pattern`: the platform's `hint`.
    ProblemNoDeviceMatches {
        pattern: String = "‹p›".to_owned(),
        hint: Box<Text> = Box::new(Text::MissingHintOther),
    } => Monospace {
        en: format!("no output device matches {pattern:?}: {}", hint.value(Lang::En)),
        ru: format!(
            "ни одно устройство вывода не подходит под {pattern:?}: {}",
            hint.value(Lang::Ru)
        ),
    }
    /// The virtual device could not be resolved, for `error`.
    ProblemCannotOpenDevice { error: Box<Text> = Box::new(Text::BuildNoDevice) } => Monospace {
        en: format!("cannot open the virtual device: {}", error.value(Lang::En)),
        ru: format!("не удалось открыть виртуальное устройство: {}", error.value(Lang::Ru)),
    }
    /// The excluded `default` has no physical input to fall back to.
    ProblemDefaultIsVirtual { default: DeviceName = DeviceName::Named("‹a›".to_owned()) } => Monospace {
        en: format!(
            "the default input {:?} is the virtual mic and no physical input is known to fall \
             back to: choose your microphone as the default input",
            default.value(Lang::En)
        ),
        ru: format!(
            "вход по умолчанию «{}» — виртуальный микрофон, а физического входа для замены \
             нет: выберите свой микрофон входом по умолчанию",
            default.value(Lang::Ru)
        ),
    }
    /// There is no input device.
    ProblemNoInputDevice => Monospace {
        en: "there is no microphone input device",
        ru: "нет устройства ввода для микрофона",
    }
    /// The input could not be resolved, for `error`.
    ProblemCannotOpenMicrophone { error: Box<Text> = Box::new(Text::BuildNoDevice) } => Monospace {
        en: format!("cannot open the microphone: {}", error.value(Lang::En)),
        ru: format!("не удалось открыть микрофон: {}", error.value(Lang::Ru)),
    }
    /// Microphone access is denied.
    ProblemAccessDenied => Monospace {
        en: "microphone access is denied: allow Sound-Babound under System Settings > Privacy & \
             Security > Microphone; until then the call hears the sounds only",
        ru: "доступ к микрофону запрещён: разрешите его для Sound-Babound в «Системные настройки \
             > Конфиденциальность и безопасность > Микрофон»; до тех пор в звонке слышны только \
             звуки",
    }

    // The OS microphone permission, for the report.

    /// Granted.
    AccessGranted => Monospace {
        en: "granted",
        ru: "разрешён",
    }
    /// Denied.
    AccessDenied => Monospace {
        en: "denied",
        ru: "запрещён",
    }
    /// Not asked yet.
    AccessUndetermined => Monospace {
        en: "not asked yet (the first capture asks)",
        ru: "ещё не запрошен (его запросит первый захват)",
    }
    /// Unreadable before macOS 14.
    AccessUnknown => Monospace {
        en: "unknown (readable from macOS 14); the capture is tried",
        ru: "неизвестен (его можно узнать начиная с macOS 14); захват всё равно пробуется",
    }

    // Why a stream did not build, as the report shows it. The pattern,
    // the sample format and the backend's message are shown as they are.

    /// There is no device for the stream.
    BuildNoDevice => Monospace {
        en: "no audio device",
        ru: "нет аудиоустройства",
    }
    /// No output matches the mic sink's `pattern`.
    BuildDeviceNotFound { pattern: String = "‹p›".to_owned() } => Monospace {
        en: format!("no output device matches {pattern:?}"),
        ru: format!("ни одно устройство вывода не подходит под {pattern:?}"),
    }
    /// The default input `name` is the virtual mic device.
    BuildFeedbackExcluded { name: DeviceName = DeviceName::Named("‹a›".to_owned()) } => Monospace {
        en: format!(
            "default input {:?} is the virtual mic device; capture refused",
            name.value(Lang::En)
        ),
        ru: format!(
            "вход по умолчанию «{}» — виртуальный микрофон; захват отклонён",
            name.value(Lang::Ru)
        ),
    }
    /// The device's sample `format` is not supported.
    BuildUnsupportedFormat { format: String = "‹f›".to_owned() } => Monospace {
        en: format!("unsupported sample format: {format}"),
        ru: format!("неподдерживаемый формат сэмплов: {format}"),
    }
    /// The audio backend reported `detail`.
    BuildBackend { detail: BackendDetail = BackendDetail::Message("‹d›".to_owned()) } => Monospace {
        en: format!("audio backend error: {}", detail.value(Lang::En)),
        ru: format!("ошибка аудиосистемы: {}", detail.value(Lang::Ru)),
    }
    /// No audio host could be opened.
    BackendNoHost => Monospace {
        en: "no audio host could be opened",
        ru: "не удалось открыть ни одну аудиосистему",
    }
    /// A device with neither a description nor an id.
    UnknownDevice => Proportional {
        en: "<unknown device>",
        ru: "<неизвестное устройство>",
    }

    // What the mic report suggests for a virtual device no output matches,
    // one per OS. Each is constructed only by its own OS's platform module.

    /// macOS: the driver, or another cable through the config.
    #[allow(dead_code)]
    MissingHintMacos => Monospace {
        en: "install the Sound-Babound Mic driver (scripts/install-driver-macos.sh); BlackHole or \
             another virtual cable still works: set [mic] virtual_device to its output",
        ru: "установите драйвер Sound-Babound Mic (scripts/install-driver-macos.sh); BlackHole или \
             другой виртуальный кабель тоже подойдёт: укажите его выход в [mic] virtual_device",
    }
    /// Windows: VB-CABLE, or another cable through the config.
    #[allow(dead_code)]
    MissingHintWindows => Monospace {
        en: "install VB-CABLE from the Sound-Babound window (or from www.vb-cable.com), or set \
             [mic] virtual_device to the output of the virtual cable you use",
        ru: "установите VB-CABLE из окна Sound-Babound (или с www.vb-cable.com) либо укажите в \
             [mic] virtual_device выход виртуального кабеля, которым вы пользуетесь",
    }
    /// Linux: the app creates the device while the mic is on.
    #[allow(dead_code)]
    MissingHintLinux => Monospace {
        en: "the app creates it while the mic is on; mic-check does not, so start the app with \
             the mic on (or set [mic] virtual_device to an existing output)",
        ru: "приложение создаёт его, пока микрофон включён; mic-check этого не делает, поэтому \
             запустите приложение с включённым микрофоном (или укажите в [mic] virtual_device \
             существующий выход)",
    }
    /// Every other OS: a virtual cable through the config.
    #[allow(dead_code)]
    MissingHintOther => Monospace {
        en: "set [mic] virtual_device to a virtual audio cable's playback device",
        ru: "укажите в [mic] virtual_device устройство воспроизведения виртуального аудиокабеля",
    }
}

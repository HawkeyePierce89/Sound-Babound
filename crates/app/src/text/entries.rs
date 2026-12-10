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
//! - reload (read the config file again): перечитать ("Reload config":
//!   «Перечитать конфигурацию», the banner's Reload: «Перечитать»);
//! - restart (the Mac, Windows): перезагрузить («перезагрузите Mac»,
//!   «Перезагрузите Windows», «перезагрузка Windows»); never used for the
//!   config;
//! - the audio service restarting: перезапуститься;
//! - Quit: «Выход»; Dismiss: «Закрыть»;
//! - "Open config folder": «Открыть папку конфигурации»;
//! - Stop all: «Остановить все»; "Stop all hotkey": «Горячая клавиша
//!   «Остановить все»»;
//! - input device, default input: устройство ввода, вход по умолчанию;
//! - on, off (a state): вкл., выкл.

use crate::install::driver::{Excerpt, TxStep, compose_diagnostic, excerpt as trimmed};
use crate::install::os_error::OsError;
use crate::text::{TextValue, ru_plural};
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
        ru: "Перечитать конфигурацию",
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
    } => Proportional + Monospace {
        en: format!("failed to read config {path}: {detail}"),
        ru: format!("не удалось прочитать конфигурацию {path}: {detail}"),
    }
    /// The file is not a valid config.
    ConfigParseFailed {
        path: String = "‹p›".to_owned(),
        detail: String = "‹d›".to_owned(),
    } => Proportional + Monospace {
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
        ru: "звук тем временем изменился в файле конфигурации; перечитайте конфигурацию и попробуйте снова",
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
        ru: "в файле конфигурации ошибка; исправьте её и перечитайте конфигурацию, прежде чем что-то менять",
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

    // How the user gets the virtual device, one per OS: the missing-device
    // block's hint (written to follow a colon; the block capitalizes it)
    // and the status log's line. Each is constructed only by its own OS's
    // platform module.

    /// macOS: the driver, installed by hand.
    #[allow(dead_code)]
    MicHintMacos => Proportional {
        en: "install the Sound-Babound Mic driver (scripts/install-driver-macos.sh), then choose \
             \"Sound-Babound Mic\" as the microphone in the call app",
        ru: "установите драйвер Sound-Babound Mic (scripts/install-driver-macos.sh), затем \
             выберите «Sound-Babound Mic» в качестве микрофона в приложении для звонков",
    }
    /// Windows: VB-CABLE.
    #[allow(dead_code)]
    MicHintWindows => Proportional {
        en: "install VB-CABLE from the Sound-Babound window (or from www.vb-cable.com), then \
             choose \"CABLE Output\" as the microphone in the call app",
        ru: "установите VB-CABLE из окна Sound-Babound (или с www.vb-cable.com), затем выберите \
             «CABLE Output» в качестве микрофона в приложении для звонков",
    }
    /// Linux: the app creates the device.
    #[allow(dead_code)]
    MicHintLinux => Proportional {
        en: "choose \"Sound-Babound Mic\" as the microphone in the call app",
        ru: "выберите «Sound-Babound Mic» в качестве микрофона в приложении для звонков",
    }
    /// Every other OS: a virtual cable through the config.
    #[allow(dead_code)]
    MicHintOther => Proportional {
        en: "set [mic] virtual_device to a virtual audio cable's playback device",
        ru: "укажите в [mic] virtual_device устройство воспроизведения виртуального аудиокабеля",
    }

    // The missing-device block's fixed lines.

    /// What every platform block starts with: what is missing and why.
    BlockIntro => Proportional {
        en: "Mic to call needs a virtual audio cable: the app plays into it, and the call app \
             records from it as its microphone.",
        ru: "Для «Микрофона в звонок» нужен виртуальный аудиокабель: приложение воспроизводит в \
             него звук, а приложение для звонков записывает из него, как из микрофона.",
    }
    /// The custom block: no output matches the pattern the config sets.
    BlockCustomNotFound { pattern: String = "‹p›".to_owned() } => Proportional {
        en: format!(
            "No output device with \"{pattern}\" in its name was found. It is the virtual device \
             that [mic] virtual_device in the config names."
        ),
        ru: format!(
            "Не найдено устройство вывода, в названии которого есть «{pattern}». Это \
             виртуальное устройство, которое указано в [mic] virtual_device в конфигурации."
        ),
    }
    /// The Windows block's vendor line, before the link.
    BlockVbCableLine => Proportional {
        en: "VB-CABLE, a virtual audio cable by VB-Audio, provides it. It is donationware:",
        ru: "Его даёт VB-CABLE, виртуальный аудиокабель от VB-Audio. Он распространяется как \
             donationware:",
    }
    /// The vendor page's link text.
    BlockVbCableLink => Proportional {
        en: "www.vb-cable.com",
        ru: "www.vb-cable.com",
    }
    /// What installing VB-CABLE asks for.
    BlockVbCableApproval => Proportional {
        en: "Windows will ask for administrator approval, and a restart of Windows may be needed.",
        ru: "Windows попросит подтверждения администратора, и может понадобиться перезагрузка \
             Windows.",
    }
    /// What the one-click install does once it is done (VB-CABLE and the
    /// driver).
    BlockEnablesWhenDone => Proportional {
        en: "Installing it turns \"Mic to call\" on when it is done.",
        ru: "Когда установка закончится, «Микрофон в звонок» включится.",
    }
    /// What happens after a manual install from the vendor page.
    BlockVbCableManual => Proportional {
        en: "Once it is installed, \"Mic to call\" can be turned on.",
        ru: "Когда он будет установлен, «Микрофон в звонок» можно будет включить.",
    }
    /// The one-click VB-CABLE install button.
    BlockInstallVbCable => Proportional {
        en: "Install VB-CABLE",
        ru: "Установить VB-CABLE",
    }
    /// The link offered instead of the button.
    BlockDownloadVbCable => Proportional {
        en: "Download VB-CABLE from www.vb-cable.com",
        ru: "Скачать VB-CABLE с www.vb-cable.com",
    }
    /// The macOS block's driver line.
    BlockDriverLine => Proportional {
        en: "Sound-Babound Mic, the app's own audio driver, provides it. It comes with the app.",
        ru: "Его даёт Sound-Babound Mic, собственный аудиодрайвер приложения. Он поставляется \
             вместе с приложением.",
    }
    /// What installing the driver asks for.
    BlockDriverApproval => Proportional {
        en: "macOS will ask for an administrator password, and all audio on the Mac stops for a \
             moment while the audio service restarts.",
        ru: "macOS попросит пароль администратора, и весь звук на Mac ненадолго прервётся, пока \
             перезапускается аудиослужба.",
    }
    /// The driver's one-click install button.
    BlockInstallDriver => Proportional {
        en: "Install Sound-Babound Mic",
        ru: "Установить Sound-Babound Mic",
    }
    /// The text of the administrator authorization dialog the driver
    /// install's elevation wrapper shows (macOS's own dialog). A fixed text
    /// per language, never built from input. Only the macOS backend
    /// constructs it.
    #[allow(dead_code)]
    DriverPrompt => NotPainted {
        en: "Sound-Babound wants to install its audio driver, Sound-Babound Mic, so that call \
             apps can use it as a microphone.",
        ru: "Sound-Babound хочет установить свой аудиодрайвер «Sound-Babound Mic», чтобы \
             приложения для звонков могли использовать его как микрофон.",
    }
    /// The microphone permission text macOS shows in its own prompt: the
    /// bundle's `NSMicrophoneUsageDescription` (`macos/Info.plist`) in
    /// English and `macos/ru.lproj/InfoPlist.strings` in Russian. Only the
    /// plist test reads it.
    #[cfg_attr(not(test), allow(dead_code))]
    MicUsageDescription => NotPainted {
        en: "Sound-Babound passes your microphone through to the virtual mic, mixed with the \
             sounds you play, so call apps hear both.",
        ru: "Sound-Babound передаёт ваш микрофон в виртуальный микрофон вместе со звуками, \
             которые вы проигрываете, чтобы приложения для звонков слышали и то и другое.",
    }

    // The install's status lines.

    /// The install is extracting and verifying the pack.
    BlockPreparing => Proportional {
        en: "Preparing the installation…",
        ru: "Подготовка к установке…",
    }
    /// The elevation prompt is up.
    BlockAwaitingApproval => Proportional {
        en: "Waiting for Windows approval…",
        ru: "Ожидание подтверждения Windows…",
    }
    /// What Windows may ask after the elevation prompt.
    BlockDeviceSoftwareNote => Proportional {
        en: "Windows may also ask whether to install the device software: allow it.",
        ru: "Windows может также спросить, устанавливать ли программное обеспечение устройства: \
             разрешите это.",
    }
    /// The setup program runs.
    BlockInstalling => Proportional {
        en: "Installing VB-CABLE…",
        ru: "Установка VB-CABLE…",
    }
    /// The setup exited; Windows has not added the device yet.
    BlockFinishing => Proportional {
        en: "Finishing: waiting for Windows to add the VB-CABLE device…",
        ru: "Завершение: ожидание, пока Windows добавит устройство VB-CABLE…",
    }
    /// The setup exited with 0, but the device did not show up in time.
    /// It never says "installed".
    BlockRestartNeeded => Proportional {
        en: "Setup finished, but Sound-Babound hasn't detected VB-CABLE. Restart Windows. If the \
             device is still missing, use the VB-Audio download page.",
        ru: "Установщик завершил работу, но Sound-Babound не обнаружил VB-CABLE. Перезагрузите \
             Windows. Если устройства по-прежнему нет, воспользуйтесь страницей загрузки \
             VB-Audio.",
    }
    /// The setup has been running for a long time without exiting.
    BlockSetupSlow => Proportional {
        en: "Setup is taking unusually long. It is still running; wait for it to finish.",
        ru: "Установщик работает необычно долго. Он ещё выполняется; дождитесь его завершения.",
    }
    /// Another install runs, or another user holds the installation guard.
    BlockAlreadyRunning => Proportional {
        en: "An installation is already running, or another user may hold the installation \
             guard. Wait for it to finish, then try again.",
        ru: "Установка уже выполняется, или защиту установки может удерживать другой \
             пользователь. Дождитесь её завершения и попробуйте снова.",
    }
    /// The authorization dialog is up, or the privileged installer runs.
    BlockAuthorizing => Proportional {
        en: "Waiting for administrator approval, then installing Sound-Babound Mic…",
        ru: "Ожидание подтверждения администратора, затем установка Sound-Babound Mic…",
    }
    /// The driver was committed; the audio service's restart is awaited.
    BlockConfirmingRestart => Proportional {
        en: "Driver files were copied. Waiting for the macOS audio service to restart…",
        ru: "Файлы драйвера скопированы. Ожидание перезапуска аудиослужбы macOS…",
    }
    /// The audio service restarted; the device is awaited.
    BlockDetectingDriver => Proportional {
        en: "The macOS audio service restarted. Waiting for the Sound-Babound Mic device…",
        ru: "Аудиослужба macOS перезапустилась. Ожидание устройства Sound-Babound Mic…",
    }
    /// Both restart commands of the audio service failed. Never says the
    /// driver works.
    BlockRestartFailed => Proportional {
        en: "Driver files were copied, but the macOS audio service could not be restarted. \
             Restart the Mac to finish.",
        ru: "Файлы драйвера скопированы, но аудиослужбу macOS не удалось перезапустить. Чтобы \
             завершить установку, перезагрузите Mac.",
    }
    /// The audio service's replacement was not seen. Never says the driver
    /// works.
    BlockReplacementUnconfirmed => Proportional {
        en: "Driver files were copied, but Sound-Babound could not confirm that the macOS audio \
             service restarted. Restart the Mac to finish.",
        ru: "Файлы драйвера скопированы, но Sound-Babound не смог подтвердить, что аудиослужба \
             macOS перезапустилась. Чтобы завершить установку, перезагрузите Mac.",
    }
    /// The device did not show up after the restart. Never says the driver
    /// works.
    BlockDeviceNotDetected => Proportional {
        en: "Driver files were copied, but Sound-Babound hasn't detected the Sound-Babound Mic \
             device. Restart the Mac to finish.",
        ru: "Файлы драйвера скопированы, но Sound-Babound не обнаружил устройство Sound-Babound \
             Mic. Чтобы завершить установку, перезагрузите Mac.",
    }

    // The install's notes and failures.

    /// The administrator authorization was denied.
    BlockDenied => Proportional {
        en: "The administrator authorization was denied, so nothing was installed.",
        ru: "В подтверждении администратора отказано, поэтому ничего не установлено.",
    }
    /// A reinstall's rollback failed: no driver is in place.
    BlockNothingInPlace => Proportional {
        en: "The installation failed while replacing the installed driver, and no driver is in \
             place now. Try installing again.",
        ru: "Установка не удалась при замене установленного драйвера, и сейчас драйвера нет. \
             Попробуйте установить его снова.",
    }
    /// The privileged installer did not run with administrator rights.
    BlockNoPrivileges => Proportional {
        en: "The installer did not get administrator rights, so nothing was installed.",
        ru: "Установщик не получил прав администратора, поэтому ничего не установлено.",
    }
    /// A driver transaction stopped before its commit, at `step`.
    BlockNotCommitted { step: TxStep = TxStep::Copy } => Proportional {
        en: format!(
            "The installation stopped at the {} step. Nothing was changed: an installed driver \
             was left as it was.",
            step.value(Lang::En)
        ),
        ru: format!(
            "Установка остановилась на шаге «{}». Ничего не изменено: установленный драйвер \
             оставлен как был.",
            step.value(Lang::Ru)
        ),
    }
    /// A driver install whose result is unknown, for `cause`.
    BlockCommitUnknown { cause: Box<Text> = Box::new(Text::UnknownNoResult) } => Proportional {
        en: format!(
            "The installer's result is unknown, so it is not known whether the driver files were \
             copied: {}",
            cause.value(Lang::En)
        ),
        ru: format!(
            "Результат установщика неизвестен, поэтому неизвестно, были ли скопированы файлы \
             драйвера: {}",
            cause.value(Lang::Ru)
        ),
    }
    /// A failed install, for `reason`.
    BlockInstallFailed { reason: Box<Text> = Box::new(Text::InstallNoPack) } => Proportional {
        en: format!("The installation failed: {}", reason.value(Lang::En)),
        ru: format!("Установка не удалась: {}", reason.value(Lang::Ru)),
    }
    /// The VB-CABLE setup exited with a non-zero `code`.
    BlockSetupExited { code: u32 = 7001 } => Proportional {
        en: format!("VB-CABLE setup exited with code {code}"),
        ru: format!("установщик VB-CABLE завершился с кодом {code}"),
    }

    // The post-install note.

    /// VB-CABLE's note.
    NoteVbCableInstalled => Proportional {
        en: "VB-CABLE is installed. In your call app, choose \"CABLE Output\" as the microphone.",
        ru: "VB-CABLE установлен. В приложении для звонков выберите «CABLE Output» в качестве \
             микрофона.",
    }
    /// The driver's note.
    NoteDriverInstalled => Proportional {
        en: "Sound-Babound Mic is installed. In your call app, choose \"Sound-Babound Mic\" as \
             the microphone.",
        ru: "Sound-Babound Mic установлен. В приложении для звонков выберите «Sound-Babound \
             Mic» в качестве микрофона.",
    }
    /// The app may not use the microphone: the call gets only the sounds.
    NoteMicAccessDenied => Proportional {
        en: "Sound-Babound has no access to your microphone, so the call hears only the sounds. \
             Allow it in System Settings, Privacy & Security, Microphone.",
        ru: "У Sound-Babound нет доступа к вашему микрофону, поэтому в звонке слышны только \
             звуки. Разрешите доступ в Системных настройках: Конфиденциальность и безопасность, \
             Микрофон.",
    }
    /// Turning the mic on after the install failed, for `error`.
    NoteEnableFailed { error: Box<Text> = Box::new(Text::RefusalBroken) } => Proportional {
        en: format!("\"Mic to call\" could not be turned on: {}", error.value(Lang::En)),
        ru: format!("Не удалось включить «Микрофон в звонок»: {}", error.value(Lang::Ru)),
    }

    // The driver transaction's steps, named in a not-committed line. The
    // English names are the result line's words.

    TxPrivileges => Proportional { en: "privileges", ru: "права администратора" }
    TxManifest => Proportional { en: "manifest", ru: "манифест" }
    TxAncestors => Proportional { en: "ancestors", ru: "родительские папки" }
    TxGuard => Proportional { en: "guard", ru: "защита установки" }
    TxStaging => Proportional { en: "staging", ru: "подготовка" }
    TxCopy => Proportional { en: "copy", ru: "копирование" }
    TxExtraEntry => Proportional { en: "extra-entry", ru: "лишний элемент" }
    TxMetadata => Proportional { en: "metadata", ru: "метаданные" }
    TxVerify => Proportional { en: "verify", ru: "проверка" }
    TxSignature => Proportional { en: "signature", ru: "подпись" }
    TxCommit => Proportional { en: "commit", ru: "фиксация" }

    // Why the driver installer's result is unknown. Each excerpt is the
    // installer's own output (sanitized and cut), shown as it is; the whole
    // line is cut to `MAX_DIAGNOSTIC` characters.

    /// The installer exited with a non-zero `code`, its last line `excerpt`.
    UnknownExited {
        code: i32 = 7001,
        excerpt: Excerpt = Excerpt::Line("‹e›".to_owned()),
    } => Proportional {
        en: compose_diagnostic(
            &format!("the installer exited with code {code}: "),
            &excerpt.value(Lang::En),
        ),
        ru: compose_diagnostic(
            &format!("установщик завершился с кодом {code}: "),
            &excerpt.value(Lang::Ru),
        ),
    }
    /// A signal ended the installer, its last line `excerpt`.
    UnknownSignal { excerpt: Excerpt = Excerpt::Line("‹e›".to_owned()) } => Proportional {
        en: compose_diagnostic("the installer was ended by a signal: ", &excerpt.value(Lang::En)),
        ru: compose_diagnostic("установщик был завершён сигналом: ", &excerpt.value(Lang::Ru)),
    }
    /// The installer printed no result line.
    UnknownNoResult => Proportional {
        en: "the installer gave no result",
        ru: "установщик не сообщил результат",
    }
    /// The installer's output did not start with its header.
    UnknownUnexpectedOutput { excerpt: String = "‹e›".to_owned() } => Proportional {
        en: compose_diagnostic("unexpected installer output: ", excerpt),
        ru: compose_diagnostic("неожиданный вывод установщика: ", excerpt),
    }
    /// The result line did not parse.
    UnknownUnreadableResult { excerpt: String = "‹e›".to_owned() } => Proportional {
        en: compose_diagnostic("unreadable installer result: ", excerpt),
        ru: compose_diagnostic("нечитаемый результат установщика: ", excerpt),
    }
    /// The authorization failed with an error `code` and `excerpt`, the
    /// message. The code comes untrimmed (control characters blanked): the
    /// English keeps it whole, the Russian trims its end.
    UnknownAuthorizationFailed {
        code: String = "‹c›".to_owned(),
        excerpt: String = "‹e›".to_owned(),
    } => Proportional {
        en: compose_diagnostic(&format!("the authorization failed with error {code}: "), excerpt),
        ru: compose_diagnostic(
            &format!("авторизация не удалась, ошибка {}: ", trimmed(code)),
            excerpt,
        ),
    }
    /// The runner finished without sending a result.
    UnknownRunnerEnded => Proportional {
        en: "the installer ended without a result",
        ru: "установщик завершился, не сообщив результат",
    }
    /// The installer printed nothing.
    NoOutput => Proportional {
        en: "no output",
        ru: "нет вывода",
    }

    // What the VB-CABLE install's OS layer was doing when an OS call
    // failed. Paths and the OS's own text are shown as they are.

    /// The app's words for the step, then the OS's text.
    OsFailure { context: Box<Text> = Box::new(Text::OsWait), os: String = "‹o›".to_owned() } => Proportional {
        en: format!("{}: {os}", context.value(Lang::En)),
        ru: format!("{}: {os}", context.value(Lang::Ru)),
    }
    /// A bare OS error: the OS's own text, as it is in both languages.
    OsMessage { os: String = "‹o›".to_owned() } => Proportional {
        en: os.clone(),
        ru: os.clone(),
    }
    /// Creating the machine-wide install mutex failed.
    OsCreateMutex => Proportional {
        en: "cannot create the install mutex",
        ru: "не удалось создать мьютекс установки",
    }
    /// The install mutex's name holds a NUL.
    OsMutexNameNul => Proportional {
        en: "the install mutex's name contains a NUL",
        ru: "имя мьютекса установки содержит символ NUL",
    }
    /// There is no local app data directory.
    OsNoLocalAppData => Proportional {
        en: "found no local app data directory",
        ru: "не найдена локальная папка данных приложений",
    }
    /// Creating `path` failed.
    OsCreate { path: String = "‹p›".to_owned() } => Proportional {
        en: format!("cannot create {path}"),
        ru: format!("не удалось создать {path}"),
    }
    /// Writing `path` failed.
    OsWrite { path: String = "‹p›".to_owned() } => Proportional {
        en: format!("cannot write {path}"),
        ru: format!("не удалось записать {path}"),
    }
    /// Opening `path` failed.
    OsOpen { path: String = "‹p›".to_owned() } => Proportional {
        en: format!("cannot open {path}"),
        ru: format!("не удалось открыть {path}"),
    }
    /// Reading `path` failed.
    OsRead { path: String = "‹p›".to_owned() } => Proportional {
        en: format!("cannot read {path}"),
        ru: format!("не удалось прочитать {path}"),
    }
    /// `path` is not a plain directory.
    OsNotPlainDir { path: String = "‹p›".to_owned() } => Proportional {
        en: format!("{path} is not a plain directory"),
        ru: format!("{path} не является обычной папкой"),
    }
    /// `path` holds a NUL.
    OsPathHasNul { path: String = "‹p›".to_owned() } => Proportional {
        en: format!("{path} contains a NUL"),
        ru: format!("{path} содержит символ NUL"),
    }
    /// The setup's arguments hold a NUL.
    OsArgsHaveNul => Proportional {
        en: "the setup arguments contain a NUL",
        ru: "аргументы установщика содержат символ NUL",
    }
    /// The elevated launch started no process.
    OsNoProcess => Proportional {
        en: "the VB-CABLE setup started no process",
        ru: "установщик VB-CABLE не запустил процесс",
    }
    /// Waiting for the VB-CABLE setup failed.
    OsWait => Proportional {
        en: "waiting for the VB-CABLE setup failed",
        ru: "не удалось дождаться завершения установщика VB-CABLE",
    }
    /// The VB-CABLE setup's exit code could not be read.
    OsExitCode => Proportional {
        en: "cannot read the VB-CABLE setup's exit code",
        ru: "не удалось прочитать код завершения установщика VB-CABLE",
    }

    // Why an install failed before or around its setup. The io or OS
    // detail is shown as it is.

    /// The VB-CABLE install's machine lock could not be taken.
    InstallLockFailed { detail: OsError = OsError::os("‹d›") } => Proportional {
        en: format!("cannot take the install lock: {}", detail.value(Lang::En)),
        ru: format!("не удалось занять блокировку установки: {}", detail.value(Lang::Ru)),
    }
    /// An earlier attempt's folder could not be removed.
    InstallCleanupFailed { detail: OsError = OsError::os("‹d›") } => Proportional {
        en: format!("cannot clean up an earlier attempt: {}", detail.value(Lang::En)),
        ru: format!("не удалось убрать следы прошлой попытки: {}", detail.value(Lang::Ru)),
    }
    /// There is no folder to install from.
    InstallNoFolder { detail: OsError = OsError::os("‹d›") } => Proportional {
        en: format!("no install folder: {}", detail.value(Lang::En)),
        ru: format!("нет папки для установки: {}", detail.value(Lang::Ru)),
    }
    /// The attempt's folder could not be created.
    InstallCreateFolder { detail: OsError = OsError::os("‹d›") } => Proportional {
        en: format!("cannot create the install folder: {}", detail.value(Lang::En)),
        ru: format!("не удалось создать папку для установки: {}", detail.value(Lang::Ru)),
    }
    /// The pack was refused, for `error`.
    InstallPack { error: Box<Text> = Box::new(Text::PackLink { name: "‹n›".to_owned() }) } => Proportional {
        en: error.value(Lang::En),
        ru: error.value(Lang::Ru),
    }
    /// Writing or checking the extracted pack failed in the OS.
    InstallExtract { detail: OsError = OsError::os("‹d›") } => Proportional {
        en: detail.value(Lang::En),
        ru: format!("не удалось распаковать пакет VB-CABLE: {}", detail.value(Lang::Ru)),
    }
    /// The VB-CABLE setup could not be started.
    InstallLaunch { detail: OsError = OsError::os("‹d›") } => Proportional {
        en: format!("cannot start the VB-CABLE setup: {}", detail.value(Lang::En)),
        ru: format!("не удалось запустить установщик VB-CABLE: {}", detail.value(Lang::Ru)),
    }
    /// Waiting for the VB-CABLE setup failed.
    InstallLostTrack { detail: OsError = OsError::os("‹d›") } => Proportional {
        en: format!("lost track of the VB-CABLE setup: {}", detail.value(Lang::En)),
        ru: format!("связь с установщиком VB-CABLE потеряна: {}", detail.value(Lang::Ru)),
    }
    /// The build's driver manifest does not parse.
    InstallManifestBroken { detail: String = "‹d›".to_owned() } => Proportional {
        en: format!("the driver manifest of this build is broken: {detail}"),
        ru: format!("манифест драйвера в этой сборке повреждён: {detail}"),
    }
    /// The bundled driver changed since startup, at `mismatch`.
    InstallNoLongerMatches {
        mismatch: Box<Text> = Box::new(Text::MismatchAtRoot { kind: Box::new(Text::MismatchLink) }),
    } => Proportional {
        en: format!(
            "the bundled driver no longer matches its manifest: {}",
            mismatch.value(Lang::En)
        ),
        ru: format!(
            "драйвер в составе приложения больше не совпадает со своим манифестом: {}",
            mismatch.value(Lang::Ru)
        ),
    }
    /// The app's path cannot be passed to the installer.
    InstallPathNotUtf8 { path: String = "‹p›".to_owned() } => Proportional {
        en: format!("the app's path is not valid UTF-8: {path}"),
        ru: format!("путь к приложению не в кодировке UTF-8: {path}"),
    }
    /// The driver's installer could not be started.
    InstallCannotStart { detail: String = "‹d›".to_owned() } => Proportional {
        en: format!("cannot start the installer: {detail}"),
        ru: format!("не удалось запустить установщик: {detail}"),
    }
    /// Windows: this system cannot install VB-CABLE with one click.
    InstallOneClickUnavailable => Proportional {
        en: "the one-click install is not available on this system",
        ru: "установка одним нажатием недоступна в этой системе",
    }
    /// Windows: this build embeds no VB-CABLE pack.
    InstallNoPack => Proportional {
        en: "this build has no VB-CABLE pack",
        ru: "в этой сборке нет пакета VB-CABLE",
    }
    /// Windows: this build's VB-CABLE pin does not parse.
    InstallBadPin { detail: String = "‹d›".to_owned() } => Proportional {
        en: detail.clone(),
        ru: format!("описание версии VB-CABLE в этой сборке повреждено: {detail}"),
    }
    /// macOS: this system cannot run the driver install.
    InstallDriverUnavailable => Proportional {
        en: "the driver install is not available on this system",
        ru: "установка драйвера недоступна в этой системе",
    }
    /// macOS: the app carries no driver that matched its manifest.
    InstallNoDriver => Proportional {
        en: "this app carries no installable driver",
        ru: "в этом приложении нет драйвера, который можно установить",
    }
    /// The install's thread could not be started.
    InstallNoThread { detail: String = "‹d›".to_owned() } => Proportional {
        en: format!("cannot start the install thread: {detail}"),
        ru: format!("не удалось запустить поток установки: {detail}"),
    }

    // Why the VB-CABLE pack was refused. Entry names are shown as they
    // are, quoted.

    /// The pack is not a zip.
    PackNotAnArchive { detail: String = "‹d›".to_owned() } => Proportional {
        en: format!("the driver pack is not a readable zip: {detail}"),
        ru: format!("пакет драйвера не читается как zip-архив: {detail}"),
    }
    /// The pack has more entries than allowed.
    PackTooManyEntries { count: usize = 7001, max: usize = 7002 } => Proportional {
        en: format!("the driver pack has {count} entries, more than the {max} allowed"),
        ru: format!(
            "в пакете драйвера {count} {}, а допускается не больше {max}",
            ru_plural(*count as u64, "элемент", "элемента", "элементов")
        ),
    }
    /// The pack expands to more bytes than allowed.
    PackTooLarge { max: u64 = 7001 } => Proportional {
        en: format!("the driver pack expands to more than the {max} bytes allowed"),
        ru: format!(
            "пакет драйвера при распаковке превышает допустимый размер: {max} {}",
            ru_plural(*max, "байт", "байта", "байт")
        ),
    }
    /// An entry's name is refused, for `problem`.
    PackUnsafeName {
        name: String = "‹n›".to_owned(),
        problem: Box<Text> = Box::new(Text::NameEmpty),
    } => Proportional {
        en: format!("the driver pack entry {name:?} is refused: {}", problem.value(Lang::En)),
        ru: format!("элемент пакета драйвера {name:?} отклонён: {}", problem.value(Lang::Ru)),
    }
    /// An entry is a link.
    PackLink { name: String = "‹n›".to_owned() } => Proportional {
        en: format!("the driver pack entry {name:?} is a link"),
        ru: format!("элемент пакета драйвера {name:?} является ссылкой"),
    }
    /// Two entries collide once case is ignored.
    PackCollision {
        other: String = "‹o›".to_owned(),
        name: String = "‹n›".to_owned(),
    } => Proportional {
        en: format!("the driver pack entries {other:?} and {name:?} collide when case is ignored"),
        ru: format!(
            "элементы пакета драйвера {other:?} и {name:?} совпадают без учёта регистра"
        ),
    }
    /// An entry cannot be read.
    PackUnreadable {
        name: String = "‹n›".to_owned(),
        error: String = "‹e›".to_owned(),
    } => Proportional {
        en: format!("the driver pack entry {name:?} cannot be read: {error}"),
        ru: format!("элемент пакета драйвера {name:?} не читается: {error}"),
    }
    /// An extracted file changed.
    PackModified { name: String = "‹n›".to_owned() } => Proportional {
        en: format!("the extracted file {name:?} differs from the driver pack"),
        ru: format!("распакованный файл {name:?} отличается от пакета драйвера"),
    }
    /// The pack has no setup program of that name.
    PackMissingSetup { name: String = "‹n›".to_owned() } => Proportional {
        en: format!("the driver pack has no setup program {name:?}"),
        ru: format!("в пакете драйвера нет установщика {name:?}"),
    }

    // Why a pack entry's name is refused.

    NameNotUtf8 => Proportional { en: "it is not UTF-8", ru: "имя не в кодировке UTF-8" }
    NameEmpty => Proportional { en: "it is empty", ru: "имя пустое" }
    NameAbsolute => Proportional { en: "it is an absolute path", ru: "это абсолютный путь" }
    NameDrivePrefix => Proportional {
        en: "it starts with a drive",
        ru: "имя начинается с буквы диска",
    }
    NameParentDir => Proportional {
        en: "it has a `..` component",
        ru: "в имени есть компонент `..`",
    }
    NameCurrentDir => Proportional {
        en: "it has a `.` component",
        ru: "в имени есть компонент `.`",
    }
    NameEmptyComponent => Proportional {
        en: "it has an empty component",
        ru: "в имени есть пустой компонент",
    }
    NameColon => Proportional {
        en: "it has a `:` (an alternate data stream)",
        ru: "в имени есть `:` (альтернативный поток данных)",
    }
    NameTrailingDotOrSpace => Proportional {
        en: "a component ends with a dot or a space",
        ru: "компонент имени оканчивается точкой или пробелом",
    }
    NameForbiddenChar { ch: char = '¤' } => Proportional {
        en: format!("it has the character {}", ch.value(Lang::En)),
        ru: format!("в имени есть символ {}", ch.value(Lang::Ru)),
    }
    NameReserved => Proportional {
        en: "it uses a reserved device name",
        ru: "это зарезервированное имя устройства",
    }

    // How the bundled driver differs from its manifest. Entry paths are
    // shown as they are.

    /// The entry at `path` differs, as `kind`.
    MismatchAt {
        path: String = "‹p›".to_owned(),
        kind: Box<Text> = Box::new(Text::MismatchMissing),
    } => Proportional {
        en: format!("{path}: {}", kind.value(Lang::En)),
        ru: format!("{path}: {}", kind.value(Lang::Ru)),
    }
    /// The bundle root differs, as `kind`.
    MismatchAtRoot { kind: Box<Text> = Box::new(Text::MismatchMissing) } => Proportional {
        en: format!("the bundle root: {}", kind.value(Lang::En)),
        ru: format!("корневая папка драйвера: {}", kind.value(Lang::Ru)),
    }
    MismatchMissing => Proportional { en: "missing", ru: "отсутствует" }
    MismatchExtra => Proportional { en: "not in the manifest", ru: "нет в манифесте" }
    MismatchTypeChanged => Proportional {
        en: "of another type than the manifest's",
        ru: "другого типа, чем в манифесте",
    }
    MismatchLink => Proportional { en: "a symbolic link", ru: "символическая ссылка" }
    MismatchSpecial => Proportional {
        en: "not a regular file or directory",
        ru: "не обычный файл и не папка",
    }
    MismatchLength { actual: u64 = 7001, expected: u64 = 7002 } => Proportional {
        en: format!("{actual} bytes, the manifest says {expected}"),
        ru: format!(
            "{actual} {}, а в манифесте {expected}",
            ru_plural(*actual, "байт", "байта", "байт")
        ),
    }
    MismatchOversized => Proportional {
        en: "longer than the manifest's length",
        ru: "длиннее, чем указано в манифесте",
    }
    MismatchDigest => Proportional {
        en: "its SHA-256 differs from the manifest's",
        ru: "SHA-256 не совпадает с манифестом",
    }
    MismatchIo { detail: String = "‹d›".to_owned() } => Proportional {
        en: format!("cannot be read: {detail}"),
        ru: format!("не читается: {detail}"),
    }

    // The main window.

    /// The window's title, also its heading.
    WindowTitle => Proportional { en: "Sound-Babound", ru: "Sound-Babound" }
    /// The notice shown where global hotkeys cannot work.
    WaylandNotice => Proportional {
        en: "Global hotkeys are not available in this Wayland session. \
             Play sounds from the tray menu or with the Play buttons.",
        ru: "Глобальные горячие клавиши недоступны в этом сеансе Wayland. \
             Запускайте звуки из меню в трее или кнопками воспроизведения.",
    }
    /// The header's "Mic to call" box, also the volume panel's caption.
    MicBox => Proportional + Caption { en: "Mic to call", ru: "Микрофон в звонок" }
    /// The "Mic to call" box's tooltip.
    MicBoxTooltip => Proportional {
        en: "Sends the sounds, and your microphone, into the call",
        ru: "Передаёт в звонок звуки и ваш микрофон",
    }
    /// The settings page's heading, also the header's switch to it.
    Settings => Proportional + Caption { en: "Settings", ru: "Настройки" }
    /// The settings switch's tooltip.
    SettingsTooltip => Proportional {
        en: "Shows the settings; click again for the sound list",
        ru: "Показывает настройки; щёлкните ещё раз, чтобы вернуться к списку звуков",
    }
    /// The report panel before its first result.
    ReportChecking => Proportional { en: "Checking…", ru: "Проверка…" }

    // The volume panel.

    /// The "Sounds" row.
    VolumeSounds => Proportional { en: "Sounds", ru: "Звуки" }
    /// The "Sounds" row's tooltip.
    VolumeSoundsTooltip => Proportional {
        en: "The volume of every sound, on this computer and in the call, \
             the Play buttons included; your microphone does not change.",
        ru: "Громкость всех звуков на этом компьютере и в звонке, \
             включая кнопки воспроизведения; ваш микрофон не меняется.",
    }
    /// The "Sounds in call" row.
    VolumeCallSounds => Proportional { en: "Sounds in call", ru: "Звуки в звонке" }
    /// The "Sounds in call" row's tooltip.
    VolumeCallSoundsTooltip => Proportional {
        en: "How loud the sounds are in the call, on top of Sounds; \
             what you hear on this computer does not change.",
        ru: "Громкость звуков в звонке, поверх общей громкости звуков; \
             то, что вы слышите на этом компьютере, не меняется.",
    }
    /// The "My mic in call" row.
    VolumeCallMic => Proportional { en: "My mic in call", ru: "Мой микрофон в звонке" }
    /// The "My mic in call" row's tooltip.
    VolumeCallMicTooltip => Proportional {
        en: "How loud your microphone is in the call; \
             the sounds and what you hear on this computer do not change.",
        ru: "Громкость вашего микрофона в звонке; \
             звуки и то, что вы слышите на этом компьютере, не меняются.",
    }
    /// After the "Mic to call" caption while the mic is off.
    MicOffSuffix => Proportional { en: "off", ru: "выкл." }

    // The notices.

    /// The broken-config banner's text.
    ConfigBroken => Proportional {
        en: "The config file could not be loaded. Nothing can be changed until it loads.",
        ru: "Не удалось загрузить файл конфигурации. Пока он не загрузится, \
             ничего изменить нельзя.",
    }
    /// The banner's Reload button.
    ConfigReload => Proportional { en: "Reload", ru: "Перечитать" }
    /// The note's Dismiss button, also the message bar's dismiss cross.
    Dismiss => Proportional { en: "Dismiss", ru: "Закрыть" }
    /// The broken-config banner, as accessibility reads it (never drawn).
    BannerName => NotPainted { en: "Config error", ru: "Ошибка конфигурации" }
    /// The missing-device block, as accessibility reads it (never drawn).
    BlockName => NotPainted { en: "Virtual audio cable", ru: "Виртуальный аудиокабель" }
    /// The post-install note, as accessibility reads it (never drawn).
    NoteName => NotPainted { en: "Installed", ru: "Установлено" }

    // The sound list.

    /// The list toolbar's caption (shown upper-cased, with the row count).
    ListCaption => Proportional + Caption { en: "Sounds", ru: "Звуки" }
    /// The "Add sound…" button.
    AddSound => Proportional { en: "Add sound…", ru: "Добавить звук…" }
    /// The "Add sound…" button's tooltip.
    AddSoundTooltip => Proportional {
        en: "Adds an audio file (WAV, FLAC, OGG or MP3) as a new sound",
        ru: "Добавляет аудиофайл (WAV, FLAC, OGG или MP3) как новый звук",
    }
    /// A row's Play button.
    Play => Proportional { en: "Play", ru: "Играть" }
    /// A row's Play button while it plays.
    Stop => Proportional { en: "Stop", ru: "Стоп" }
    /// The Play button's tooltip.
    PlayTooltip => Proportional {
        en: "Plays the sound on this computer's default output only, \
             never into the call, at the Sounds volume.",
        ru: "Воспроизводит звук только на выходе этого компьютера по умолчанию, \
             никогда в звонок, с громкостью «Звуки».",
    }
    /// A row's remove button, as accessibility reads it (only a cross is
    /// drawn).
    Remove => NotPainted { en: "Remove", ru: "Удалить" }
    /// The remove button's tooltip.
    RemoveTooltip => Proportional {
        en: "Removes this sound from the list",
        ru: "Удаляет этот звук из списка",
    }
    /// A hotkey the OS refused: saved, but not registered.
    HotkeyRefused => Proportional {
        en: "Saved, but not available: another app may already use this hotkey.",
        ru: "Сохранено, но недоступно: возможно, эту горячую клавишу \
             уже использует другое приложение.",
    }

    // The hotkey field.

    /// The hotkey field's tooltip.
    HotkeyTooltip => Proportional {
        en: "Click, then press the hotkey. Escape clears it; \
             clicking the field again or elsewhere cancels.",
        ru: "Щёлкните, затем нажмите горячую клавишу. Escape её очищает; \
             повторный щелчок по полю или в другом месте отменяет ввод.",
    }
    /// A hotkey field until its capture is armed.
    HotkeyWaiting => Proportional { en: "Waiting…", ru: "Ожидание…" }
    /// A hotkey field while its capture is armed.
    HotkeyPressAKey => Proportional { en: "Press a key…", ru: "Нажмите клавишу…" }
    /// A hotkey field without a binding.
    HotkeyNone => Proportional { en: "None", ru: "Нет" }

    // The settings page.

    /// The "Minimize to tray" box.
    MinimizeToTray => Proportional { en: "Minimize to tray", ru: "Сворачивать в трей" }
    /// The "Minimize to tray" box's tooltip, also its muted line.
    MinimizeTooltip => Proportional {
        en: "On: closing the window keeps the app running in the tray. \
             Off: closing the window quits.",
        ru: "Вкл.: после закрытия окна приложение продолжает работать в трее. \
             Выкл.: закрытие окна завершает приложение.",
    }
    /// The label of the Stop all hotkey field.
    StopAllHotkey => Proportional {
        en: "Stop all hotkey",
        ru: "Горячая клавиша «Остановить все»",
    }
    /// The muted line under the Stop all hotkey's label.
    StopAllHelp => Proportional {
        en: "Stops every sound that is playing. \
             Click the field, then press the hotkey; Escape clears it.",
        ru: "Останавливает все звучащие звуки. \
             Щёлкните поле, затем нажмите горячую клавишу; Escape её очищает.",
    }

    // The file picker, the OS's own dialog.

    /// The picker's title.
    PickerTitle => NotPainted { en: "Add sound", ru: "Добавить звук" }
    /// The picker's filter name.
    PickerFilter => NotPainted { en: "Audio", ru: "Аудио" }
}

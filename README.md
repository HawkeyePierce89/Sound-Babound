# Sound-Babound

A cross-platform tray soundboard written in Rust. A global hotkey plays a preloaded sound through the system default output device.

Playback keeps going when the default output changes. Switch it in the OS settings, or unplug and replug a headset, and the sounds that are playing move to the new default device and continue from where they were. Plugging in a device that does not become the default causes no audible gap. On Linux the app plays through ALSA's `default` device and relies on PipeWire or PulseAudio to move the stream when the default output changes. On bare ALSA a default switch is not followed; only losing the device triggers a rebuild.

Features:

- a main window that lists the sounds and edits them in place: audition a sound, set its hotkey, rename, add or remove sounds, set the volumes of the sounds and of the call; every change is saved to the config file at once
- a tray icon with a menu listing every configured sound, plus the virtual mic status, "Mic to call", "Open Sound-Babound", "Stop all", "Reload config", "Open config folder" and "Quit"
- one global hotkey per sound and an optional stop-all hotkey
- one running copy at a time: starting the app again shows the running app's window
- overlapping playback (up to 32 voices; the oldest voice is evicted beyond that)
- WAV, FLAC, OGG Vorbis and MP3, at any sample rate (resampled to the device rate), mono or stereo (files with more channels play their first two)
- a built-in set of twelve CC0 sounds (air horn, rimshot, sad trombone and so on) embedded in the app, with credits in [`crates/app/assets/sounds/SOURCES.md`](crates/app/assets/sounds/SOURCES.md)
- per-sound gain and a master gain
- a headless `play` command for one-off playback from a terminal
- an optional virtual microphone ("Mic to call"): the sounds, mixed with your real microphone, go into a voice or video call through a virtual audio device: on macOS the app's own "Sound-Babound Mic" driver, on Windows VB-CABLE, on Linux devices the app creates itself (see [Virtual microphone](#virtual-microphone))
- a `mic-check` command that reports whether the virtual microphone can work
- the window, the tray, the virtual-microphone texts and, on macOS, the driver install's password prompt and the microphone permission text in English or Russian, following the system's preferred language (Russian when it comes first, English otherwise; there is no setting). The language is read once at startup: on macOS the first language under Language & Region, on Windows the first Windows display language, on Linux the first entry of `LANGUAGE`, else the locale from `LC_ALL`, `LC_MESSAGES` or `LANG` (a `C` or `POSIX` locale gives English, and `LANGUAGE` is then ignored); restart the app after changing it. The command line, the logs and the config file stay in English

Supported platforms: macOS, Windows 10/11 (x64 and arm64), and Linux (X11, and Wayland with the limits below). Windows x64, Linux x64 and macOS are built and tested in CI on every pull request (see [CI builds](#ci-builds)), and so far only macOS has been run on real hardware. Still outstanding are the checks on real machines:

- the macOS virtual microphone driver ("Sound-Babound Mic") has not been loaded by a real audio server yet;
- neither the driver's install from the app (macOS) nor the one-click VB-CABLE install (Windows) has been tried on a real machine;
- the VB-CABLE setup arguments in the pin (`install_args` in `crates/app/vbcable-release.toml`) still await a check by hand on Windows;
- Windows arm64 and Linux aarch64 builds have not been tried.

## Building

You need Rust 1.98 or newer.

```sh
cargo build --release
```

The binary is `target/release/sound-babound` (`sound-babound.exe` on Windows).

### Building for Windows

The Windows x64 build can embed the VB-CABLE driver pack for the one-click install (see [Windows](#windows)). The pack is pinned in `crates/app/vbcable-release.toml` (its URL, file name, version, size and SHA-256, the setup program and its arguments). Fetch it, then build:

```powershell
scripts\fetch-vbcable.ps1    # or scripts/fetch-vbcable.sh from a Unix shell
scripts\build-windows.ps1
```

The fetch script downloads the pinned pack into `crates/app/vendor/vbcable/` (not committed) and keeps it only if its size and SHA-256 match the pin. `build-windows.ps1` runs the fetch, then `cargo build --release -p sound-babound --target x86_64-pc-windows-msvc` with `SOUND_BABOUND_REQUIRE_VBCABLE=1`, so the build fails instead of leaving the pack out (a build for any other target with that variable set fails too, since only Windows x64 can embed the pack). The script sets the variable only for that build and then restores its previous value, or removes it if it was not set, whether the build succeeded or failed. The release binary is `target\x86_64-pc-windows-msvc\release\sound-babound.exe`. A plain `cargo build` without the pack builds too, with a warning, and the window then links to the vendor page instead of installing; a pack that does not match the pin always fails the build. The build never downloads anything itself.

To update VB-CABLE, change the pin to the new release (every value, checked against a real download), fetch and rebuild.

### Linux build dependencies

The audio backend needs ALSA headers. The tray needs GTK 3 and an AppIndicator library. On Debian or Ubuntu:

```sh
sudo apt install pkg-config libasound2-dev libgtk-3-dev libayatana-appindicator3-dev
# or libappindicator3-dev instead of libayatana-appindicator3-dev
```

On Arch:

```sh
sudo pacman -S pkgconf alsa-lib gtk3 libayatana-appindicator  # or libappindicator-gtk3
```

`libxdo` is not needed: the tray uses the default `tray-icon` features, which do not link it. Global hotkeys use X11 through the pure-Rust `x11rb`, so they need no extra headers.

The main window is drawn with OpenGL (or OpenGL ES) through EGL or GLX, which every desktop graphics driver provides; it needs no headers to build. If the window cannot be created (no usable OpenGL driver, as in some VMs and remote sessions), the error is logged and the app keeps running from the tray: sounds and hotkeys still work.

macOS and Windows need no extra system packages.

## CI builds

The GitHub Actions workflow `.github/workflows/ci.yml` checks every pull request, every push to `master` and every manual run on macOS, Linux and Windows. After all three checks of a `master` push (or a manual run) pass, it builds the app for each platform and attaches the builds to that workflow run as artifacts: open the run on the repository's Actions tab and download them from its "Artifacts" list (GitHub asks you to sign in for that). These are CI builds, not releases: GitHub deletes them after 14 days.

Each artifact is named `sound-babound-<version>-<commit>-<platform>`, where `<commit>` is the short commit hash (7 characters, more if 7 would be ambiguous) and `<platform>` is `macos-universal`, `windows-x64` or `linux-x64`. The macOS and Linux artifacts are uploaded as is and named after their file, so their names end in `.zip` and `.tar.gz`.

- macOS: `sound-babound-<version>-<commit>-macos-universal.zip`, uploaded as is, so the download is that zip itself. It holds `Sound-Babound.app`, universal (Apple silicon and Intel), with the Sound-Babound Mic driver inside (see [Installing the driver from the app](#installing-the-driver-from-the-app)); the zip is made with `ditto`. The app is signed ad hoc, not with a Developer ID, and not notarized, so Gatekeeper may refuse to open it until you allow it in System Settings, Privacy & Security, depending on whether the download is quarantined and on your Mac's policy. The Sound-Babound Mic driver inside is signed ad hoc too, and macOS may refuse to load an ad hoc signed driver (the app then reports that the device was not detected after the install); the notarized driver DMG is the alternative (see [Installing the driver with the scripts](#installing-the-driver-with-the-scripts)). Each CI build has a new ad hoc signature, so macOS may ask for the microphone permission again after you update (see the `tccutil reset` command under the microphone permission). `scripts/check-macos-archive.sh <zip>` verifies a downloaded archive: it unpacks it into a temporary directory and checks that it holds only the app, that the app and the driver both carry the arm64 and x86_64 slices, and that the signature verifies.
- Windows: `sound-babound.exe` for x64, in the zip GitHub makes for the artifact. It carries the VB-CABLE driver pack for the one-click install (see [Windows](#windows)). VB-CABLE is made by VB-Audio and is donationware: <https://www.vb-cable.com>. The executable is not code-signed, so Windows may warn before it runs.
- Linux: `sound-babound-<version>-<commit>-linux-x64.tar.gz`, uploaded as is, with one directory holding the x64 `sound-babound` binary. It is built on Ubuntu 24.04, so it needs glibc 2.39 or newer, and these runtime libraries (Ubuntu 24.04 package names): ALSA (`libasound2t64`), GTK 3 (`libgtk-3-0t64`), an AppIndicator library (`libayatana-appindicator3-1` or `libappindicator3-1`), and an OpenGL/EGL driver.

## Running

### The app

```sh
sound-babound
```

With no arguments the app starts with its main window and a tray icon. On first start it writes a commented default config (see below) that lists the twelve built-in sounds, binds Rimshot to `CmdOrCtrl+Shift+1` and stop-all to `CmdOrCtrl+Shift+0`.

On macOS the hotkeys use the Carbon hotkey API, so no Accessibility permission is needed. To use the virtual microphone on macOS, run the app bundle instead (see [macOS](#macos)). On macOS the app has a Dock icon and a Cmd+Tab entry only while its window is shown; with the window hidden it lives in the menu bar alone.

#### The main window

The window lists the sounds in the same order as the tray menu: the twelve built-in sounds first, Rimshot first, whether or not the config lists them, then every other configured sound in file order. Each row has, from left to right:

- Play (Stop while it plays), which auditions the sound on this computer's default output only, never into the call, at the "Sounds" volume times the sound's own `gain`, as a hotkey would play it (the volume is taken when it starts). One sound plays at a time; "Stop all" stops it too. A sound that cannot play (an unknown `builtin:` name, or a file that is missing or cannot be decoded) has Play greyed out, and its tooltip says why;
- the name. The built-in sounds keep their own names and cannot be removed; other sounds can be renamed (press Enter or click elsewhere to save) and removed;
- the hotkey field. Click it, then press the hotkey; Escape clears it, and clicking the field again or anywhere else cancels. While the field waits for a key, the global hotkeys are paused, so pressing a hotkey that is already in use does not play its sound. A hotkey needs a modifier other than Shift unless it is a function key (F1–F24), so typing is never taken as one. An invalid hotkey, or one another sound or "Stop all" already uses, is shown in red under the row and is not saved. A hotkey that is saved but that the OS refused (another application holds it) is marked under the row;
- a cross at the right end, which removes the sound (not shown for the built-in sounds).

"Add sound…", at the right of the toolbar above the list, picks an audio file (WAV, FLAC, OGG or MP3) and adds it as a new sound named after the file. The header has "Mic to call", the virtual mic indicator (click it for the full report, the same as [`mic-check`](#checking-the-virtual-microphone), in the app's language; `mic-check` always prints English) and "Settings", which switches to the settings: "Minimize to tray" and the "Stop all" hotkey. The window follows the system's light or dark appearance.

Just under the header, above the list, three volume sliders stay in view while the list scrolls (the settings page does not show them):

- "Sounds" (`master_gain`): the volume of every sound, on this computer and in the call, the Play buttons included; your microphone does not change;
- "Sounds in call" (`[mic] sound_gain`): how loud the sounds are in the call, on top of "Sounds"; what you hear on this computer does not change;
- "My mic in call" (`[mic] mic_gain`): how loud your microphone is in the call; the sounds and what you hear on this computer do not change.

The two call sliders sit under a small "Mic to call" caption, which reads "off" while the mic is off. Their labels and sliders are then greyed, but they still work, and the new volume applies when you turn it on. Each slider goes from 0% to 200%, and the percentage beside it shows the saved value. A slider saves when you release it (or change it with the arrow keys), rounded to a whole percent, and applies at once, without interrupting anything. The config file allows up to 400% (4.0): such a value shows its own percentage with the slider at its right end, and it is kept until you move that slider. Hovering a label or a slider shows what it changes.

On macOS and Windows the app checks every few seconds whether the virtual device that `[mic] virtual_device` names is there, whether "Mic to call" is on or off and whether the window is shown or not. While it is missing, "Mic to call" cannot be turned on (in the window and in the tray; its tooltip and the tray item say why), though it can always be turned off, and the window shows a block above the list that explains what is missing and how to get it (see [Virtual microphone](#virtual-microphone)). If you set `virtual_device` yourself, the block names that device and offers nothing to install; any value you write counts as your own choice, even the default spelled out, so remove the key (or leave it blank) to get the install button back (VB-CABLE on Windows, the Sound-Babound Mic driver on macOS). On Linux the app creates the device itself, so none of this appears.

Every change is written to the config file at once; there is no Save button. A change that cannot be saved is shown in the window and changes nothing. While the config file does not load, the window shows the error with a Reload button, and nothing can be changed until the file is fixed and reloaded.

Closing the window hides it with "Minimize to tray" on (the default): the app keeps running in the tray and the hotkeys keep working. With it off, closing the window quits the app. "Open Sound-Babound" in the tray menu shows the window again; on macOS a click on the Dock icon or opening the bundle again does too.

#### A second launch

Only one copy of the app runs per user and desktop session. Starting it again (from a terminal, a launcher or the Dock) shows the running app's window, brought to the front, and the new copy exits. A copy that is shutting down is waited for, up to 20 seconds, and the new one then takes over. `play` and `mic-check` are not affected: they run beside the app.

#### The tray menu

From top to bottom:

- the virtual mic status line (greyed out, for reading only, see [Tray status](#tray-status));
- "Mic to call: on" or "Mic to call: off", which turns the virtual microphone on or off and saves the choice to the config file; on macOS and Windows, while the virtual device is missing, it reads "Mic to call: off (no virtual device)" and is greyed out (it can always be turned off);
- "Open Sound-Babound", which shows the main window;
- one item per sound, which plays it, in the window's order. A sound that cannot play is listed greyed out;
- "Stop all", "Reload config", "Open config folder" and "Quit".

### Headless playback

```sh
sound-babound play               # plays the built-in Rimshot
sound-babound play path/to/file.mp3
sound-babound play builtin:airhorn   # a built-in sound
sound-babound play --output-only builtin:airhorn   # never into the virtual mic
sound-babound play --master-gain 1.0 --gain 0.5 builtin:airhorn   # set the volumes
```

`builtin:<name>` is resolved the same way as in the config file, ignoring case; the names are listed in [`SOURCES.md`](crates/app/assets/sounds/SOURCES.md), plus `builtin:demo`, a short chime; `play` without an argument plays `builtin:rimshot`, and an unknown name fails with the list of available ones. `play` decodes the file first, so a bad file fails right away with an error that names it. It then plays the sound through the default output device and exits when the sound has finished. Ctrl+C stops it. If no output stream comes up within 10 seconds, it exits with an error. If the sound is still playing 10 seconds after its own length (for example because the output device went away and no other device took over), it exits with an error too. Any failure prints a readable message and exits with code 1.

With `[mic] enabled = true` in the config file, `play` also plays the sound into the virtual microphone. It waits up to 3 seconds for the virtual device; if that does not come up, it warns and plays on the default output only. `play` never opens your real microphone, and on Linux it does not create the virtual device (only the app does). It reads the config file but never creates it; a missing or malformed file means the defaults (mic off, `master_gain` 0.5), with a note. With `--output-only`, `play` plays on the default output only and never into the virtual microphone, even when `[mic] enabled = true`; it does not wait for the virtual device either.

`play` plays at the config file's `master_gain` (the "Sounds" volume), on the default output and in the call alike. `--master-gain <G>` overrides it for this play, and `--gain <G>` sets the sound's own gain (default 1.0); the sound plays at their product, like a hotkey play at the sound's `gain`. Both take a number from 0 to 4; a larger or smaller one is clamped, and anything that is not a finite number is refused. `play` waits for the output to take the volume before it plays; if that does not happen within 10 seconds, it warns and plays anyway. In the call, `[mic] sound_gain` applies on top, as in the app.

### Checking the virtual microphone

```sh
sound-babound mic-check
```

`mic-check` reports whether the virtual microphone can work with the `[mic]` section of the config file. It opens no audio stream and plays nothing. It reports:

- the config file it read (a missing or malformed file means the defaults, with a note; it never creates the file);
- whether "Mic to call" is on;
- the virtual device pattern, and the output device it matches with its sample rate, channel count and sample format. On macOS, while `virtual_device` is not set, it shows the device ID the Sound-Babound Mic driver is found by (`SoundBaboundMic_Device_UID`) instead of the pattern: the app then matches that exact ID, not the name;
- the input the microphone passthrough would use and its format, including when the default input is the virtual device itself and the app would refuse it;
- the microphone permission (on macOS). This is the permission of the terminal you run `mic-check` from, not of `Sound-Babound.app`; the app's own tray status line and window show the app's own. Before macOS 14 the permission cannot be read and is reported as unknown;
- a final verdict, "available", "sounds only" (the call would hear the sounds but not your voice) or "unavailable", with the reasons and what to do about them.

It exits with code 0 when the virtual device is found and the microphone can be captured, and with a non-zero code otherwise. It does not check whether "Mic to call" is on: a setup that would work while it is off still exits with 0.

On Windows the binary uses the GUI subsystem, so it attaches to the console it was started from whenever arguments are given. That way `play`, `--help` and `--version` output shows up in the terminal. Because it is a GUI-subsystem binary, `cmd.exe` returns to the prompt without waiting for it. Use `start /wait sound-babound play ...` to wait for `play` to finish and read its exit code from `%ERRORLEVEL%`.

### Logging

Logs go to stderr through `tracing`. The default level is `info`. Use `RUST_LOG` to change it:

```sh
RUST_LOG=debug sound-babound play
RUST_LOG=babound_engine=debug,info sound-babound
```

On Windows, the app (no arguments) has no console, so its logs and startup errors are not visible anywhere. On macOS the app bundle started from Finder has no visible log either. To read it and still keep the bundle's microphone permission, start the bundle with `open --stderr /tmp/sound-babound.log --env RUST_LOG=info target/release/Sound-Babound.app` and read that file.

At `info` you can see every stream rebuild with its device name, sample rate, channel count and sample format: the default output, and with the virtual microphone on, the virtual device and the microphone input too. At `debug` you also see device events that were checked and dropped because the stream's device did not change, and the "device changed" stream errors that some backends report when you switch the default device, which the app expects and handles by rebuilding. A device that keeps failing to open is warned about once, and again only when the error changes; the retries are logged at `debug`.

## Configuration

The config file is `config.toml` in a `sound-babound` folder under the OS config directory:

| OS      | Path                                                         |
|---------|--------------------------------------------------------------|
| macOS   | `~/Library/Application Support/sound-babound/config.toml`    |
| Windows | `%APPDATA%\sound-babound\config.toml`                        |
| Linux   | `$XDG_CONFIG_HOME/sound-babound/config.toml` (default `~/.config/sound-babound/config.toml`) |

The file is created with defaults on first start. After that the app changes it only when you make a change in the main window or with "Mic to call" (in the window or the tray), and once when a VB-CABLE install from the window finds its device: it then sets `[mic] enabled = true`. Each change rewrites only the value it is about, keeping your comments, the other keys and the way you wrote them. Changing the hotkey of a built-in sound the file does not list adds a `[[sound]]` entry for it. A file that does not parse (bad TOML or a value of the wrong type) is never rewritten: until it is fixed and reloaded, the window shows the error and "Mic to call" changes nothing. To keep two writers from overwriting each other's change, the app also creates a hidden `.config.toml.lock` file next to the config (the edit lock) and never removes it; leave it in place. The app may also write `ui-state.toml` there: what the window remembers that is not configuration (for now, whether the note shown after a VB-CABLE install was dismissed). It is not meant to be edited. If you have unsaved edits to the file in an editor, save them before changing anything in the app. "Open config folder" in the tray menu opens its folder. After editing the file yourself, choose "Reload config" in the tray menu (or Reload in the window's error banner). New sounds, hotkeys and gains apply right away, and sounds that are already playing keep playing. If the new file does not parse, the error is logged and shown in the window, and the old config stays in effect.

At startup, the window and the tray come up. If the config file does not parse, the app logs the parse error at error level, with the file's path, and starts with the built-in default config (the built-in sound set). The window shows the error; the tray menu and the window's Play buttons still work: fix the file, then choose Reload in the window or "Reload config" in the tray menu to load it. If the file cannot be read at all, the built-in default config is used too, with a warning in the log. The log goes to stderr (see [Logging](#logging)), so on macOS and Linux start the app from a terminal to read it (for the macOS app bundle, see [Logging](#logging)). On Windows the app has no console, so the log is not visible, but the window shows the error.

Example:

```toml
# Overall volume applied to every sound, 0.0 (silent) to 4.0. Default 0.5.
master_gain = 0.5

# Hotkey that stops every sound that is playing. Optional.
stop_all_hotkey = "CmdOrCtrl+Shift+0"

# Closing the main window: true hides it and keeps the app in the tray,
# false quits. Default true.
minimize_to_tray = true

[[sound]]
name = "Air horn"            # label in the window and the tray menu (required)
path = "builtin:airhorn"     # a sound embedded in the app
hotkey = "CmdOrCtrl+Shift+1" # optional; the built-ins have none until you set one
gain = 1.0                   # optional, 0.0 to 4.0, default 1.0

[[sound]]
name = "My airhorn"
path = "sounds/airhorn.mp3"  # relative to the config folder
hotkey = "CmdOrCtrl+Shift+2"
gain = 0.8

[[sound]]
name = "Rimshot"
path = "/Users/me/Music/rimshot.wav"  # absolute paths are used as-is
```

The `[mic]` section configures the virtual microphone (see [Virtual microphone](#virtual-microphone)). Every key is optional, and with no `[mic]` section the virtual microphone is off:

```toml
[mic]
enabled = false                # true sends the sounds and your microphone into the call
virtual_device = "Sound-Babound Mic"   # the virtual device's playback side (see below)
sound_gain = 1.0               # volume of the sounds in the call, 0.0 to 4.0
mic_gain = 1.0                 # volume of your microphone in the call, 0.0 to 4.0
```

| Key              | Default | Meaning |
|------------------|---------|---------|
| `enabled`        | `false` | Turns the virtual microphone on. "Mic to call" in the window or the tray flips this value in the file, keeping your comments and other keys; an install from the window (VB-CABLE on Windows, the Sound-Babound Mic driver on macOS) sets it to true once its device shows up. |
| `virtual_device` | `"Sound-Babound Mic"` on macOS, `"CABLE Input"` on Windows, `"sound_babound_sink"` on Linux | The output device the call mix is written to: the first output whose name or id contains this text, ignoring case. A missing or blank value means the default. No default has a preference among several matches, and neither does a pattern you set yourself: the first matching output is used. On macOS the default is the app's own driver (see [macOS](#macos)), and while the key is missing or blank the app finds that device by its exact CoreAudio UID rather than by name, so another output with a similar name is never picked; set `"BlackHole"` or the name of another cable's output to use that instead. On Linux the app creates its own devices whatever this says (see [Linux](#linux)). |
| `sound_gain`     | `1.0`   | Volume of the sounds in the call, on top of their own gain and `master_gain`. It does not change what you hear. |
| `mic_gain`       | `1.0`   | Volume of your microphone in the call. |

`master_gain` defaults to 0.5; earlier versions used 1.0, so a config file without the key now plays at half the volume it did (add `master_gain = 1.0`, or move the "Sounds" slider, to keep the old level). Gains outside [0, 4] are clamped, with a warning in the log. "Reload config" applies a changed `[mic]` section without interrupting the sounds you hear; only the virtual microphone is restarted, and a change of the gains alone restarts nothing.

Path forms:

- `builtin:<name>` is a sound embedded in the binary, for example `builtin:airhorn` (names are case-insensitive). The twelve sounds of the default config are listed with their credits in [`SOURCES.md`](crates/app/assets/sounds/SOURCES.md), and `builtin:demo` is a short chime. In the default config Rimshot plays on `CmdOrCtrl+Shift+1`; the other built-in sounds have no hotkey until you set one.
- Absolute paths are used as they are.
- Relative paths are resolved against the folder that contains `config.toml`.

All sounds are decoded into memory when the config is loaded. A file that is missing or cannot be decoded, and an unknown `builtin:` name, are logged; the sound stays in the window and the menu, greyed out. An unknown `builtin:` name never takes its hotkey, so a later sound can use it; a missing or undecodable file keeps its hotkey (a later sound with the same hotkey gets none), but the hotkey is not registered while the sound cannot play. Every built-in sound is listed once under its own name, whether or not the file lists it; the first entry that names it sets its hotkey and gain (its `name` is not shown), and any later entry naming it is listed again under its own name. Gains outside [0, 4] are clamped, with a warning in the log.

## Virtual microphone

With "Mic to call" on, the app writes a second mix into a virtual audio device: the sounds you play plus your real microphone. In the call app (Zoom, Teams, Discord, Google Meet and so on) you choose that device as your microphone, so the other participants hear both your voice and the sounds. You keep hearing the sounds on your default output as before, but not your own voice.

The app follows your system default input as the microphone and keeps up with it when it changes, just like the default output. If the default input is the virtual device itself, the app refuses to capture it, since that would feed the call mix back into itself. On macOS it always refuses "Sound-Babound Mic", even when `virtual_device` names another cable. It falls back to the last real microphone that was the default input while it ran, if that is still connected, and logs a warning. Otherwise the call hears the sounds only until you choose a real microphone as the default input. On Linux the app checks the default input and the list of inputs once a second, so a switch can take up to about a second to be picked up, and the fallback microphone being unplugged is noticed within about a second too.

The virtual microphone is off by default, and while it is off the app opens no extra audio device. Turn it on with the "Mic to call" tray item or `[mic] enabled = true`, then run `sound-babound mic-check` to see whether everything is in place.

### macOS

On macOS the virtual microphone is "Sound-Babound Mic", a CoreAudio driver that is part of this project (`crates/mic-driver`). The app plays the call mix into the device, and the call app picks the same device as its microphone. It needs macOS 11 or later, on Apple Silicon or Intel. The app bundle carries the driver, and the main window installs it with one button. You can still install it with the scripts instead.

The in-app install has not been tried on a real Mac yet. Treat it as untested until it has passed its own end-to-end check on a real system. A successful install with the scripts says nothing about it, since the two routes share only the driver and the install guard.

Upgrading from a version that used BlackHole: the macOS default for `virtual_device` is now "Sound-Babound Mic". A `config.toml` written by an older version has `# virtual_device = "BlackHole"` commented out (and a comment above it that still names BlackHole as the default), so it now uses the new default and the tray says the device is not found until the driver is installed. To keep using BlackHole instead, uncomment that line (see the BlackHole paragraph below).

1. Build the app bundle:

   ```sh
   scripts/bundle-macos.sh
   ```

   This builds the driver (with `scripts/build-driver-macos.sh`, see below) and the release binary, and assembles `target/release/Sound-Babound.app` with the driver inside (`Contents/PlugIns/SoundBaboundMic.driver`). The app is built for the driver's architectures: universal (Apple silicon and Intel) when both Rust targets `aarch64-apple-darwin` and `x86_64-apple-darwin` are installed (on Apple silicon, `rustup target add x86_64-apple-darwin`), otherwise for this Mac's architecture only. A list of the driver's files, their sizes and their SHA-256 digests is built into the app, and the app installs the driver only while the bundled copy matches it exactly. The bundle is signed ad hoc for this machine (with `SOUND_BABOUND_SIGN_IDENTITY` set, with that identity, like the driver). It is not notarized, so it is meant to run where it was built. Start it from Finder or with `open target/release/Sound-Babound.app`. macOS only asks for, and remembers, the microphone permission for an app bundle. The bare binary started from a terminal gets the terminal's permission instead, and it carries no driver to install.
2. Install the driver, either from the app (below) or with the scripts (further below). Apps that were already running (the call app in particular) may need a restart to see the new device.
3. Turn on "Mic to call" if it is not on yet. The first time the app opens the microphone, macOS asks for permission. Allow it.
4. In the call app, choose "Sound-Babound Mic" as the microphone. Keep the call app's speaker on your headphones or speakers. macOS never offers "Sound-Babound Mic" as the system output, so your other sounds do not end up in the call.

#### Installing the driver from the app

While the device is missing, the main window shows a block with an "Install Sound-Babound Mic" button. Click it. macOS asks for an administrator password, in a dialog that names Sound-Babound and the driver. The app then checks the driver once more, copies it into `/Library/Audio/Plug-Ins/HAL` and restarts the macOS audio service so that it loads the driver. All audio on the Mac stops for a moment while it restarts: calls, music, and the app's own sounds and virtual microphone. The app rebuilds its own streams once the service is back.

The window shows how the install is going, and the install goes on if you hide the window. After the restart the app waits up to 30 seconds, first for a new audio service to replace the old one, then for the "Sound-Babound Mic" device to appear. Once the device is there, the app turns "Mic to call" on (unless you turned it off or set `virtual_device` meanwhile) and shows a note on how to use it until you dismiss it. If the app has no access to your microphone, the note says so too.

Other outcomes:

- If you cancel the password dialog, nothing changes and the button is offered again.
- If the authorization is denied, or the installer did not get administrator rights, nothing is installed and the window says so.
- If the install stops before it copies anything (a check failed, for example), the window names the step. An installed driver is left as it was.
- If the driver files were copied, but the restart failed, no new audio service was seen, or the device did not appear within the 30 seconds, the window says which and asks you to restart the Mac.
- If the app cannot tell whether the files were copied (the installer gave no readable result), it says so.
- Only one install or removal runs at a time on the Mac, whether from the app or from the scripts. While another one runs, the window says that an installation is already running. Wait for it to finish, then try again.

The button is offered only if all of these hold:

- the app runs from a bundle built by `scripts/bundle-macos.sh`;
- the bundled driver has a slice for this Mac's architecture and matches the built-in list exactly;
- `virtual_device` is not set in the config.

Otherwise the block shows how to install the driver with the scripts. The app checks the bundled driver once, at startup: if the button is missing, the log says why at info level (see [Logging](#logging)), and after rebuilding the bundle, quit and restart the app. While the window still says to restart the Mac after an install, the button is disabled until the app sees that the device is missing. The app runs nothing with administrator rights until you click the button, and it never touches `/Library` at startup. While installing, it keeps its working files in `/Library/Application Support/Sound-Babound`, a folder only root can read, and removes them when it is done; a leftover is removed by the next install.

#### Installing the driver with the scripts

1. Get the driver. Either download the notarized `SoundBaboundMic-<version>.dmg` from a release and open it (it holds the driver, the install and uninstall scripts and a small listing tool; no release has published one yet), or build it from the source:

   ```sh
   scripts/build-driver-macos.sh
   ```

   This builds `target/release/SoundBaboundMic.driver` and `target/release/sound-babound-mic-list`, a tool the scripts use to see whether the device is there. Without a signing identity both are signed ad hoc, which is only meant for testing on the machine that built them; macOS may refuse to load an ad hoc signed driver, in which case use the notarized DMG. When both Rust targets `aarch64-apple-darwin` and `x86_64-apple-darwin` are installed (`rustup target add` the missing one; the script's note names it), the build is universal; otherwise it is for this Mac's architecture only, with a note. The binaries carry no path from the build machine: the script remaps the home directory, the checkout and `CARGO_HOME`/`RUSTUP_HOME` (keeping flags from `RUSTFLAGS` or `CARGO_ENCODED_RUSTFLAGS`, but not `build.rustflags` from a Cargo config file), and fails, naming the file and the path, if one is still in the driver or the tool.
2. Install it:

   ```sh
   sudo scripts/install-driver-macos.sh            # from the source tree, after the build
   sudo "/Volumes/Sound-Babound Mic/install-driver-macos.sh"   # from the DMG
   ```

   The script checks the driver's signature, takes the same install guard as the app (if another install or removal is running, it stops before copying anything), copies the driver to `/Library/Audio/Plug-Ins/HAL`, and restarts the audio server so that macOS loads it. All audio on the Mac stops for a moment while it restarts. The script then waits up to 30 seconds, counted from the restart, for a new audio server process to replace the old one and for "Sound-Babound Mic" to appear. If it cannot confirm that (no new audio server was seen, the device was not listed, or both restart commands failed), it says which and exits with an error; the driver files are already installed by then, and restarting the Mac, which also restarts the audio server, may help. You can pass the folder that holds the driver as an argument.

#### Quarantine

Neither route clears the quarantine attribute that macOS puts on downloaded files. The install script copies the driver with `ditto`, which keeps the attribute. The app gives each installed file the same quarantine value as its source in the app bundle. A bundle built locally carries none: `scripts/bundle-macos.sh` copies the driver into the bundle without it. A downloaded, quarantined app passes the attribute on to the installed driver. Nobody has checked yet whether the audio service loads a driver that carries the attribute. If the device does not appear after installing from a download, that may be why.

If you denied the permission, the call hears the sounds but not your voice, and the tray status says "microphone access denied". To allow it later, open System Settings > Privacy & Security > Microphone and turn on Sound-Babound. While "Mic to call" is on, the app checks the permission about once a second and opens the microphone as soon as it is allowed; if the call still does not hear you, quit and restart the app. If Sound-Babound is not in that list, `tccutil reset Microphone io.github.hawkeyepierce89.sound-babound` makes macOS ask again on the next start. Each rebuild of the bundle changes its ad hoc signature, so macOS may ask again after a rebuild; if it refuses without asking, use the same `tccutil reset` command.

Reading the permission needs macOS 14 or later. On older macOS the app always tries to open the microphone. If access was denied, the call hears silence instead of your voice, and the tray does not say so: check System Settings > Privacy & Security > Microphone.

The driver supports 44.1 and 48 kHz (48 kHz by default) in stereo; you can switch the rate in Audio MIDI Setup. When the app stops writing to it (you turn "Mic to call" off or quit), the call app's input is silent.

To remove the driver:

```sh
sudo scripts/uninstall-driver-macos.sh            # or the copy on the DMG
```

It takes the same install guard as the app's install, deletes the driver, restarts the audio server (audio stops for a moment again) and waits up to 30 seconds to confirm that the device is gone. It confirms that with `sound-babound-mic-list`, which it takes from the folder given as an argument, else from next to the script (the DMG), else from `target/release`. Without the tool the driver is still removed, but the script cannot confirm it and exits with an error. Likewise, if no new audio server process was seen within the 30 seconds, or both restart commands failed, the script says so and exits with an error; the driver files are already gone by then, and restarting the Mac may help.

BlackHole, or another virtual cable such as Loopback, still works instead of the driver: install it, set `virtual_device` to the name of its output device (for example `virtual_device = "BlackHole"`, which takes the first BlackHole device; write `"BlackHole 2ch"` to pick that one when several are installed), and choose its input as the microphone in the call app. BlackHole is a separate project under the GPL-3.0 licence; Sound-Babound does not bundle it.

The app asks the virtual device and your microphone for 10 ms buffers, which keeps the delay your voice gets in the call short. If a device keeps a larger buffer (a DAW or Audio MIDI Setup may have set it to 2048 frames or more), the microphone still reaches the call: the app holds enough audio to cover both buffers, so the call hears you with a higher delay.

#### Notarizing the driver (maintainers)

A release DMG needs a Developer ID Application certificate in the keychain and a `notarytool` keychain profile, made once with `xcrun notarytool store-credentials <profile>`. No credentials live in the repository. Then:

```sh
export SOUND_BABOUND_SIGN_IDENTITY="Developer ID Application: <name> (<team id>)"
export SOUND_BABOUND_NOTARY_PROFILE=<profile>
scripts/build-driver-macos.sh       # signs with the hardened runtime and a timestamp
scripts/notarize-driver-macos.sh
```

`notarize-driver-macos.sh` refuses an ad hoc signed build. It packs the driver, `sound-babound-mic-list` and the install and uninstall scripts into `target/release/SoundBaboundMic-<version>.dmg`, signs the DMG, submits it to Apple and waits for the result (anything other than "Accepted" fails and prints the command that shows Apple's log), then staples the ticket and checks the DMG with `stapler validate` and `spctl`.

### Windows

1. Install VB-CABLE. While it is missing, the main window shows a block with an "Install VB-CABLE" button: click it and approve the Windows administrator (UAC) prompt; Windows may also ask whether to install the device software, allow it. The window shows how the install is going, and the install goes on if you hide the window. When the device shows up, the app turns "Mic to call" on (unless you turned it off or changed `virtual_device` meanwhile) and shows a note on how to use it until you dismiss it. If the setup finishes but the device does not show up within 30 seconds, the window says that Sound-Babound hasn't detected VB-CABLE and asks you to restart Windows (and, if the device is still missing, to use the VB-Audio download page); the note appears once the device is there after the restart. If the setup ends with an error code, the window shows that code, unless the device shows up within 30 seconds anyway. If the setup runs for more than 5 minutes, the window warns that it is taking unusually long; it keeps running, so wait for it to finish. A build without the embedded driver pack, or Windows on an arm64 machine, shows a link to [www.vb-cable.com](https://www.vb-cable.com) instead of the button; install it from there and restart if the installer asks.
2. Turn on "Mic to call" if it is not on yet. The app writes to "CABLE Input".
3. In the call app, choose "CABLE Output" as the microphone.

VB-CABLE is a VB-Audio product, donationware, from [www.vb-cable.com](https://www.vb-cable.com); if you use it, consider a donation to its author. Only the base VB-CABLE is bundled. Distributing it in a professional environment needs purchased licenses (see the vendor's licensing page). The vendor's two statements on bundling differ: the [licensing page](https://vb-audio.com/Services/licensing.htm) allows embedding the pack in another application's installer and deploying it silently under the donationware conditions, while the `readme.txt` inside the pack says that integrating it into another installation procedure needs the author's agreement.

The install works like this: the app embeds the official driver pack, pinned at build time by its exact size and SHA-256. To install, it extracts the pack into a private folder under `%LOCALAPPDATA%\sound-babound\vbcable-install`, holds every extracted file open so that no other program can change or delete it, compares each one byte for byte with the embedded pack, and only then starts the vendor's setup program with administrator rights. Only one install runs at a time on the machine: while one runs, the button is greyed out, and an install already running from another session or user, or a setup left running by an earlier run of the app, is reported as "An installation is already running, or another user may hold the installation guard". Wait for it to finish, then try again. If you quit the app during an install, the setup finishes on its own, and the next start removes the extracted files.

Keep your real microphone as the Windows default input. If "CABLE Output" becomes the default input, the app refuses to capture it, as described above. With another cable, set `virtual_device` to its playback side ("CABLE-A Input", "VoiceMeeter Input"); the app then also refuses its recording side, the same name with "Input" changed to "Output".

### Linux

The app creates the virtual microphone itself while "Mic to call" is on: a "Sound-Babound Mic" input (`sound_babound_mic`), fed by an output named "Sound-Babound Sink" (`sound_babound_sink`) that the app writes the call mix to. Do not choose either one as your default device. The app removes both when you turn "Mic to call" off or quit, and removes any that a crashed run left behind before it creates them again. If the sound server restarts while "Mic to call" is on, the app creates them again within a few seconds. It creates them whenever "Mic to call" is on, even if `virtual_device` names another output. There is nothing to install apart from `pactl`, which it uses to create the devices: install `pulseaudio-utils` on Debian or Ubuntu, or `libpulse` on Arch. This works with both PulseAudio and PipeWire (through `pipewire-pulse`). On Linux the virtual microphone and the microphone passthrough use the PulseAudio API; the sounds you hear still play through ALSA's `default` device. The `pactl` calls run in the background, so the app stays responsive while the devices are created or removed; the status line shows "starting" meanwhile. If the sound server stops answering, turning "Mic to call" off can take a few seconds and quitting up to about 13 seconds; the log then warns that a device query, a `pactl` call or the virtual mic worker did not finish, and the app goes on without waiting for it; the virtual devices may then stay until the next start removes them.

In the call app, choose "Sound-Babound Mic" as the microphone. `mic-check` does not create the device, so it reports it as not found unless the app is running with "Mic to call" on.

### Tray status

The greyed-out status line in the tray menu shows the state of the virtual microphone. It updates about once a second while "Mic to call" is on. The window's header shows the same state as a short colored indicator ("Mic off", "Mic starting…", "Mic on", or the problem); click it for the full report. The texts below are the English ones; in the Russian interface the tray and the window show the same states in Russian.

| Status | Meaning |
|--------|---------|
| Virtual mic: off | "Mic to call" is off. |
| Virtual mic: starting | The virtual device is being opened (on Linux, also while the app creates it, or while it waits for the previous mic stream to stop). |
| Virtual mic: Sound-Babound Mic (active) | The call mix is going to that device (the name of the matched output). |
| Virtual mic: … (active, microphone access denied) | The call hears the sounds only. On macOS, allow the microphone as described above. |
| Virtual mic: … (active, microphone unavailable: *reason*) | The microphone cannot be opened, and the call hears the sounds only. The reason is "default input is the virtual mic device" (choose a real microphone as the default input), "no input device", "input device not found", or "error, see log" (the log has the full error). |
| Virtual mic: not found, install the Sound-Babound Mic driver / install VB-CABLE from the Sound-Babound window | No output device matches `virtual_device` (on macOS, while it is not set, no output has the Sound-Babound Mic driver's device ID). The app keeps looking, so installing or plugging in the device is enough (on macOS, an app that was running before the driver was installed may need a restart to see it). |
| Virtual mic: could not create it, see log | Linux only: `pactl` failed or is missing, or no output matches a custom `virtual_device`. |
| Virtual mic: error, see log | The virtual device was found but could not be opened. The app keeps retrying. |

## Hotkey syntax

A hotkey is any number of modifiers followed by exactly one key, joined with `+`. The key must come last: `Shift+Ctrl+1` works, `1+Ctrl` does not. Examples: `CmdOrCtrl+Shift+1`, `Ctrl+Alt+F5`, `Cmd+Shift+A` or `Alt+Space`. Names are case-insensitive, and spaces around `+` are ignored.

Modifiers:

| Modifier     | Also accepted                 | Meaning                                    |
|--------------|-------------------------------|--------------------------------------------|
| `Ctrl`       | `Control`                     | Control                                    |
| `Alt`        | `Option`, `Opt`               | Alt / Option                               |
| `Shift`      |                               | Shift                                      |
| `Cmd`        | `Command`, `Super`, `Meta`, `Win`, `Windows` | Command on macOS, the Windows/Super key elsewhere |
| `CmdOrCtrl`  | `CommandOrControl`, `CmdOrControl`, `CommandOrCtrl` | Cmd on macOS, Ctrl on Windows and Linux |

Keys:

- letters `A`–`Z` and digits `0`–`9`
- function keys `F1`–`F24`
- `Space`, `Enter` (or `Return`), `Tab`, `Escape`, `Backspace`, `Delete`, `Insert`, `Home`, `End`, `PageUp`, `PageDown`
- arrows `Up`, `Down`, `Left`, `Right`
- numpad `Num0`–`Num9`
- punctuation: `Minus`, `Equal`, `Comma`, `Period`, `Slash`, `Semicolon`, `Quote`, `Backquote`, `BracketLeft`, `BracketRight`, `Backslash`

On macOS key names are key positions, named as on a US layout: on another layout a name means the key in that place (on AZERTY, `Q` is the key labelled A). On Windows and Linux letter and symbol names follow the keyboard layout: `A` is the key that types A (on AZERTY, the key labelled A), and digits are the digit row's keys.

The window's hotkey field writes these names for you. A hotkey written in the file that does not parse, or that is already used by an earlier entry, is skipped with a warning in the log and shown under its row in the window. The sound stays playable from the window and the tray menu. If another application already holds a hotkey, registering it fails. That failure is logged and marked in the window, and the rest still work.

## Wayland limitations

- No global hotkeys. Global hotkeys on Linux are X11 key grabs, and Wayland compositors do not deliver those to other applications. In a Wayland session (detected from `XDG_SESSION_TYPE`, or from a non-empty `WAYLAND_DISPLAY` when `XDG_SESSION_TYPE` is unset or not `wayland`, `x11` or `tty`), the app does not register hotkeys, logs a warning and shows a notice in the window. Sounds can still be played from the tray menu, and auditioned with the window's Play buttons. You can still set hotkeys in the window; they are saved and work in an X11 session. To use hotkeys, log in to an X11 session.
- Hiding destroys the window. Wayland has no way to hide a window, so closing the window (with "Minimize to tray" on) destroys it, and showing it again creates a new one (the app does this on every OS); the compositor decides where it is placed.
- Activation is left to the compositor. A Wayland app cannot bring its own window to the front. A second launch passes on the launcher's activation token (`XDG_ACTIVATION_TOKEN` or `DESKTOP_STARTUP_ID`), and the running app opens its window again with it, which lets the compositor focus it. Without a token (for example from the tray's "Open Sound-Babound" while the window is open behind others), the app only asks for attention, and the compositor may just highlight the window instead of raising it.

## Project layout

- `crates/engine` (`babound-engine`): decoding, the realtime mixers, the cpal output and capture streams, the microphone passthrough, the device supervisors and the platform device watchers. It has no UI dependencies.
- `crates/app` (`sound-babound`): the binary, with the main window (winit, egui and OpenGL), the tray, global hotkeys, the single-instance election, the TOML config and its editor, the `play` and `mic-check` CLI, the UI texts in English and Russian (`src/text/`, with the language choice in `src/lang.rs`), and the per-OS glue (the Linux virtual device and GTK tray thread, the macOS activation policy and microphone permission).
- `crates/app/macos/Info.plist`, `crates/app/macos/ru.lproj/InfoPlist.strings` (the Russian microphone permission text) and `scripts/bundle-macos.sh`: the macOS app bundle, which carries the driver; `crates/app/macos/driver-install.sh` and `driver-install*.applescript`: the in-app driver install's root transaction and its elevation wrapper.
- `crates/app/vbcable-release.toml`, `crates/app/build.rs`, `scripts/fetch-vbcable.sh`, `scripts/fetch-vbcable.ps1` and `scripts/build-windows.ps1`: the pinned VB-CABLE driver pack and the Windows build that embeds it.
- `crates/mic-driver` (`sound-babound-mic`): the macOS "Sound-Babound Mic" driver, a CoreAudio AudioServerPlugIn written in Rust, and the `sound-babound-mic-list` tool; `scripts/build-driver-macos.sh`, `install-driver-macos.sh`, `uninstall-driver-macos.sh` and `notarize-driver-macos.sh` (with the shared `driver-common.sh`) build, install, remove and notarize it.
- `.github/workflows/ci.yml` and `scripts/ci-toolchain.sh`, `ci-artifact-name.sh`, `package-macos.sh`, `check-macos-archive.sh` and `package-linux.sh`: the CI checks and builds (see [CI builds](#ci-builds)); the scripts run the same way locally.
- `design/`: the main window's design: `sound-babound.pen` (the Pencil source) and `exports/`, the screens and the style sheet as PNG.
- `crates/app/assets/sounds/` and `scripts/convert-sounds.sh`: the built-in sounds (OGG Vorbis) and their credits in `SOURCES.md`, both generated by `scripts/convert-sounds.sh <staging-dir>` (needs `ffmpeg`, `ffprobe` and `oggenc`). Do not edit `SOURCES.md` by hand.

## License

MIT, see [LICENSE](LICENSE). The Windows x64 build can embed the VB-CABLE driver pack, which is not covered by that license: see the VB-CABLE notice under [Windows](#windows). The built-in sounds in `crates/app/assets/sounds/` are third-party recordings released under CC0 1.0; see [`SOURCES.md`](crates/app/assets/sounds/SOURCES.md) for their sources.

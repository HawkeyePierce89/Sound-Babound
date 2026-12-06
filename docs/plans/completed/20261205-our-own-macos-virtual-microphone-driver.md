# Our own macOS virtual microphone driver: "Sound-Babound Mic"

## Overview

Replace the macOS dependency on BlackHole with a loopback driver of our own. It is a CoreAudio AudioServerPlugIn, written in Rust as a `cdylib` in this workspace and packed as `SoundBaboundMic.driver`. macOS shows it as the device "Sound-Babound Mic". The app plays the call mix into the device's output side, and a call app picks the same device as its microphone. This ticket delivers:

- the driver;
- its build, signing and notarization steps;
- human-run install and uninstall scripts;
- the app's switch to the new device, with "Sound-Babound Mic" always excluded from the capture. Installing the driver from inside the app is the next ticket.

### Design decisions

- **Crate.** `crates/mic-driver`, package `sound-babound-mic`, lib `sound_babound_mic`, `crate-type = ["cdylib"]`.
  - `lib.rs` starts with `#![cfg(target_os = "macos")]`, so other targets build an empty library. The integration test `tests/bundle.rs` starts with `#![cfg(target_os = "macos")]` too, and the listing binary's CoreAudio code is `cfg(target_os = "macos")`-gated (a stub `main` elsewhere). The Windows check and the Linux stub cross-check (`clippy --all-targets`) therefore stay clean.
  - Every dependency is under `[target.'cfg(target_os = "macos")'.dependencies]`.
  - The whole crate is platform code.
  - It needs no C++ and no cmake. The only C is test input handed to `xcrun clang`.
- **Minimum OS and architectures.** macOS 11.0 (`LSMinimumSystemVersion` 11.0, the app's own minimum; `MACOSX_DEPLOYMENT_TARGET=11.0` in the build script), arm64 and x86_64. The build script makes a universal binary when both Rust targets are installed.
- **Fixed identifiers.** These are constants in `crates/mic-driver/src/ids.rs`. They never change between versions.

| What | Value |
|---|---|
| Factory UUID | `BA6F5269-9AB2-4E56-8777-483C04525CE3` |
| Factory symbol | `SoundBaboundMicFactory` |
| Bundle id | `io.github.hawkeyepierce89.sound-babound.mic-driver` |
| Executable | `SoundBaboundMic` |
| Device UID | `SoundBaboundMic_Device_UID` |
| Model UID | `SoundBaboundMic_Model_UID` |
| Device name | "Sound-Babound Mic" |
| Manufacturer | "Sound-Babound" |

  Object ids: plug-in 1, device 2, input stream 3, output stream 4. Ring capacity: 65 536 frames. Zero-timestamp period: 16 384.

- **Device listing for the scripts.** `system_profiler` shows no device UIDs. So the crate also builds a small binary, `sound-babound-mic-list`, a CoreAudio client that prints one `<UID>\t<name>` line per device. It only reads the HAL device list and each device's UID and name, opens no stream, and exits non-zero on any HAL error. The build script signs it and puts it next to the bundle, and the install, uninstall and notarize scripts use it. It is a separate process, so the plug-in itself never calls the client-side HAL API.
- **Cheap checks for the hard guarantees.**
  - `loom` (a dev-dependency used only under `cfg(loom)`) model-checks the ring's publication protocol on a 4-frame ring. Task 1 first confirms how loom 0.7 models `fence()` and Relaxed atomics (see "Loopback protocol").
  - `no-panic` (a dependency used only under `cfg(no_panic_check)`) is put on the realtime inner functions. A release build with `--cfg no_panic_check` then fails to link if any panic path survives optimization. So the realtime code is written with no panic path at all (see "No panic paths").
  - Both run with their own `--target-dir`, so the normal build is not invalidated. Both cfgs are declared in the crate's `[lints.rust] unexpected_cfgs` `check-cfg`.
- **Sources.** The crate docs say which references were read for design: Apple's NullAudio sample and the AudioServerPlugIn header, libASPL, roc-vad and proxy-audio-device. BlackHole and Background Music were read for design only, and no code is copied or translated from them.

### Loopback protocol (requirements 7–10)

**State.** Everything is allocated once, when the driver instance is created, and never freed:

- `samples: Box<[AtomicU32]>`: 2 × capacity f32 bit patterns, interleaved L/R.
- `generation: AtomicU64`.
- The range descriptor `{ seq: AtomicU64, gen: AtomicU64, start: AtomicI64, end: AtomicI64 }`. The valid range is `[start, end)`, in sample frames. Only the writer stores to the descriptor.
- A writer flag `writing: AtomicBool`.

**Sample times.** The HAL's `Float64` sample time becomes an `i64` by `floor`, then a saturating `as` cast (NaN gives 0, ±inf saturate). The slot of time `t` is `t & (capacity - 1)` (two's complement, so negative times map too). Frame counts are clamped to the buffer the HAL passed. All index arithmetic is integer and goes through masks and `get`, with no indexing that can panic.

**Invalidation** (`invalidate()`: the first StartIO, a performed rate change) is only `generation.fetch_add(1)`. A descriptor whose `gen` differs from `generation` is invalid.

**Writer** (`write(t, frames)`, WriteMix):

1. Take `writing` with `swap(true, Acquire)`. If it was already taken, drop the write. This keeps the work bounded and the descriptor single-writer.
2. If `n > capacity`, keep only the last `capacity` frames.
3. Decide whether to continue or restart:
   - **Continue** when the descriptor's `gen` equals `generation`, `end == t` and the range is non-empty. Then `new_start = max(start, t + n - capacity)`.
   - **Restart** otherwise: a gap forward, a jump backward, an invalidated range or the first write. Take a fresh generation `g = generation.fetch_add(1) + 1`, and set `new_start = t`, keeping the old `end` out of the new range (an empty range at `t`).
4. **Publish the eviction or restart first.** Write the seqlock: `seq` goes odd (Relaxed), `fence(Release)`, store `gen`/`start`/`end` (Relaxed), `seq` goes even (Release). Then `fence(Release)`.
5. Store the samples (Relaxed atomics), split at the wrap.
6. **Publish the extension.** Same seqlock write, with `end = t + n`.
7. Release `writing`.

**Reader** (`read(t, out)`, ReadInput). The work is bounded and the reader never waits for the writer.

1. `g1 = generation.load(Acquire)`.
2. Take snapshot 1, a seqlock read: an odd `seq`, or `seq` changed across the field loads, means the snapshot is unstable.
3. If snapshot 1 is unstable, or `gen != g1`, or the range is empty, zero everything.
4. Otherwise compute `[x, y)` = request ∩ `[start, end)`. Zero the frames outside it, and copy both channels of `[x, y)` with Relaxed loads, split at the wrap.
5. `fence(Acquire)`. Then take snapshot 2 (same seqlock read) and `g2 = generation.load`.
6. Keep the copy only if snapshot 2 is stable, `g2 == g1`, snapshot 2's `gen == g1` and its `start <= x`. Otherwise zero the entire read.

**Why this is race-free and verified.**

- Every payload access is an atomic, so there is no data race in Rust's sense.
- Within one generation `start` and `end` only grow. A generation value belongs to one writer range, because `fetch_add` results are unique.
- Every overwrite of a slot holding frame `f` comes after a published descriptor that either moves `start` past `f` or carries a new `gen`, followed by a release fence.
- So if a reader loaded an overwritten sample, its acquire fence synchronizes with the writer's release fence. Snapshot 2 then sees that publication (or a later one), or an odd or changed `seq`, and the read is zeroed.
- A stable snapshot 2 with the same generation and `start <= x` proves that every copied frame, both channels, is the frame of its requested sample time in the current generation.
- Two outcomes stay distinct: a stable snapshot keeps the verified intersection and zeroes only the rest; an unverifiable copy is zeroed whole.

**Model check and the fences.** All atomics and `fence` come from `sync.rs`, which re-exports loom's under `cfg(loom)` and std's otherwise. The orderings the protocol uses are named there too: `PAYLOAD_LOAD`, `PAYLOAD_STORE`, `DESC_LOAD`, `DESC_STORE` (Relaxed in the std build) and the wrappers `fence_acquire()` / `fence_release()`. Task 1 first confirms, from loom 0.7's docs and source and a small litmus test under `cfg(loom)` (message passing through a Relaxed store, `fence(Release)`, a Relaxed flag, and `fence(Acquire)` on the reading side), that loom 0.7 models `fence(Acquire)`/`fence(Release)` and Relaxed loads and stores the way the protocol relies on.

- If it does, the loom build uses exactly the std orderings and fences.
- If it does not, the loom build substitutes orderings loom does model for the same operations, through `sync.rs` only (for example Acquire for `PAYLOAD_LOAD` and `DESC_LOAD`, Release for `PAYLOAD_STORE` and `DESC_STORE`, and the fence wrappers as `SeqCst` fences or no-ops, whichever loom models). The protocol code is unchanged. The model check then covers the protocol's logic (the order of publications, the checks and every interleaving of writer and reader), while the fence argument above stays a reasoned proof written in the module docs. `sync.rs` documents which case holds. The model check is kept in either case.

### Clock and timeline (requirements 13–16)

**Ticks per period** is a reduced integer ratio `num / den`, computed outside the realtime thread from the mach timebase (`numer`/`denom`) and the rate:

- `num = 16384 · 10⁹ · denom`, `den = numer · rate`, reduced by their gcd.
- Both are stored as `NonZeroU64`. A ratio that does not fit in `u64`, or a zero factor, fails `Initialize`. Real timebases fit: 1/1 on Intel, 125/3 on Apple Silicon.

**A timeline** is `{ anchor: u64, num: NonZeroU64, den: NonZeroU64, seed: u64 }`.

**Publication.** `TimelineCell` holds 4 slots of atomics, each with a `tag: AtomicU64`, plus `current: AtomicU64`. The publisher runs only under the state mutex, on non-realtime threads, and takes publication number `p = current + 1`. It writes slot `p % 4` in this order:

1. `tag = 0`;
2. `fence(Release)`;
3. the fields;
4. `tag = p` (Release);
5. `current = p` (Release).

**The timestamp call** reads in at most 4 attempts:

1. Load `current` (Acquire), giving `p`.
2. Check the slot's `tag == p`.
3. Read the fields.
4. `fence(Acquire)`.
5. Re-check `tag == p`.

A paused publisher only ever writes slot `current + 1`. So the slot named by `current` is always complete, and the first attempt succeeds. An attempt can fail only if the reader itself stalls across 3 complete publications (3 StartIO or rate-change round trips). If all 4 attempts fail, the call returns `kAudioHardwareUnspecifiedError`. A slot whose stored `num` or `den` reads as 0 (never published) counts as a failed attempt, so the read side rebuilds `NonZeroU64` with `NonZeroU64::new` and never divides by zero.

**Zero timestamp**, all integer arithmetic in `u128`:

- `elapsed = now.saturating_sub(anchor)`
- `periods = elapsed · den / num`
- sample time = `periods · 16384`
- host time = `anchor + periods · num / den`

`periods` is computed directly, so a late call catches up by whole periods at once. Within one seed the pair is constant inside a period and never goes backwards.

**Seeds** are a counter. A new timeline (first start, performed rate change) takes the next seed, with anchor = now and sample origin 0. `Initialize` publishes the first timeline.

### No panic paths

The `no_panic` link check fails on any panic path the optimizer keeps, even one that can never run. So the realtime code (ring `write`/`read`, `zero_timestamp`, `do_io_inner`, Begin, End, WillDo) is written without one:

- **Division** only by `NonZeroU64`/`NonZeroU128` divisors (`u128 / NonZeroU128`), never by a plain integer.
- **Products and sums** with `checked_*` and a defined fallback, or `saturating_*`/`wrapping_*` where the meaning is clear: `elapsed · den` cannot overflow `u128` (two `u64`s); `periods · num` uses `checked_mul`, and on `None` the call returns `kAudioHardwareUnspecifiedError`; the host time saturates into `u64` through `u64::try_from(..).unwrap_or(u64::MAX)`; `anchor + …` is `saturating_add`. Sample-time arithmetic on `i64` uses `saturating_*`/`wrapping_*` and masks.
- **Conversions**: `f64 → i64` by `floor` and a saturating `as` cast; `u128 → f64` by `as`; never `try_into().unwrap()`.
- **Slices**: `get`/`get_mut`, `split_at_checked`/`split_at_mut_checked`, `chunks_exact` and iterator zips instead of indexing or `split_at`; a `None` takes the zero-the-read path.
- No `unwrap`, `expect`, `assert!`, `debug_assert!`, `unreachable!` or formatting in those functions. The explicit operations also keep debug builds (overflow checks on) panic-free.

### Property table (requirement 27)

Notation:

- Scopes: G = global, I = input, O = output. The element is always main (0); any other element or scope means "not at this address".
- Truncate: a list returns as many whole entries as fit, and that size is reported (0 entries is success with 0 bytes).
- Bad size: `kAudioHardwareBadPropertySizeError`.
- CFString values are newly created (+1); the caller releases them.
- Nothing is settable unless the table says so.

| Object | Selector | Scope | Settable | Type | Size | Short buffer | Value |
|---|---|---|---|---|---|---|---|
| Plug-in | `bcls` BaseClass | G | no | AudioClassID | 4 | bad size | `aobj` |
| Plug-in | `clas` Class | G | no | AudioClassID | 4 | bad size | `aplg` |
| Plug-in | `stdv` Owner | G | no | AudioObjectID | 4 | bad size | 0 (unknown) |
| Plug-in | `ownd` OwnedObjects | G | no | AudioObjectID[] | 4·n | truncate | [2], qualifier-filtered |
| Plug-in | `lmak` Manufacturer | G | no | CFStringRef | 8 | bad size | "Sound-Babound" |
| Plug-in | `rsrc` ResourceBundle | G | no | CFStringRef | 8 | bad size | "" |
| Plug-in | `dev#` DeviceList | G only, main only | no | AudioObjectID[] | 4·n | truncate | [2] |
| Plug-in | `uidd` TranslateUIDToDevice | G | no | AudioObjectID; qualifier CFStringRef (exactly 8, borrowed) | 4 | bad size | 2 for the device UID, else 0 |
| Device | `bcls` BaseClass | G I O | no | AudioClassID | 4 | bad size | `aobj` |
| Device | `clas` Class | G I O | no | AudioClassID | 4 | bad size | `adev` |
| Device | `stdv` Owner | G I O | no | AudioObjectID | 4 | bad size | 1 |
| Device | `ownd` OwnedObjects | G I O | no | AudioObjectID[] | 4·n | truncate | G [3,4], I [3], O [4], qualifier-filtered |
| Device | `lnam` Name | G I O | no | CFStringRef | 8 | bad size | "Sound-Babound Mic" |
| Device | `lmak` Manufacturer | G I O | no | CFStringRef | 8 | bad size | "Sound-Babound" |
| Device | `uid ` DeviceUID | G I O | no | CFStringRef | 8 | bad size | device UID |
| Device | `muid` ModelUID | G I O | no | CFStringRef | 8 | bad size | model UID |
| Device | `tran` TransportType | G I O | no | UInt32 | 4 | bad size | `virt` |
| Device | `akin` RelatedDevices | G I O | no | AudioObjectID[] | 4·n | truncate | [2] |
| Device | `clkd` ClockDomain | G I O | no | UInt32 | 4 | bad size | 0 |
| Device | `cstb` ClockIsStable | G I O | no | UInt32 | 4 | bad size | 1 |
| Device | `livn` DeviceIsAlive | G I O | no | UInt32 | 4 | bad size | 1 |
| Device | `goin` DeviceIsRunning | G I O | no | UInt32 | 4 | bad size | start count > 0 |
| Device | `dflt` CanBeDefaultDevice | I O only | no | UInt32 | 4 | bad size | I 1, O 0 |
| Device | `sflt` CanBeDefaultSystemDevice | I O only | no | UInt32 | 4 | bad size | I 0, O 0 |
| Device | `hidn` IsHidden | G I O | no | UInt32 | 4 | bad size | 0 |
| Device | `ltnc` Latency | I O only | no | UInt32 | 4 | bad size | 0 |
| Device | `saft` SafetyOffset | I O only | no | UInt32 | 4 | bad size | 0 |
| Device | `ring` ZeroTimeStampPeriod | G I O | no | UInt32 | 4 | bad size | 16384 |
| Device | `nsrt` NominalSampleRate | G I O | yes (exactly 8) | Float64 | 8 | bad size | current rate |
| Device | `nsr#` AvailableNominalSampleRates | G I O | no | AudioValueRange[] | 16·n | truncate | [44100,44100], [48000,48000] |
| Device | `dch2` PreferredChannelsForStereo | I O only | no | UInt32[2] | 8 | bad size | (1, 2) |
| Device | `srnd` PreferredChannelLayout | I O only | no | AudioChannelLayout | offsetof(mChannelDescriptions) + 2·sizeof(AudioChannelDescription) = 52 | bad size | UseChannelDescriptions; Left, Right |
| Device | `stm#` Streams | G I O | no | AudioObjectID[] | 4·n | truncate | G [3,4], I [3], O [4] |
| Device | `ctrl` ControlList | G I O | no | AudioObjectID[] | 0 | truncate (always 0) | [] |
| Stream 3/4 | `bcls` BaseClass | G only | no | AudioClassID | 4 | bad size | `aobj` |
| Stream 3/4 | `clas` Class | G only | no | AudioClassID | 4 | bad size | `astr` |
| Stream 3/4 | `stdv` Owner | G only | no | AudioObjectID | 4 | bad size | 2 |
| Stream 3/4 | `ownd` OwnedObjects | G only | no | AudioObjectID[] | 0 | truncate (always 0) | [] |
| Stream 3/4 | `sact` IsActive | G only | no | UInt32 | 4 | bad size | 1 |
| Stream 3/4 | `sdir` Direction | G only | no | UInt32 | 4 | bad size | 3: 1, 4: 0 |
| Stream 3/4 | `term` TerminalType | G only | no | UInt32 | 4 | bad size | 3: `micr`, 4: `spkr` |
| Stream 3/4 | `schn` StartingChannel | G only | no | UInt32 | 4 | bad size | 1 |
| Stream 3/4 | `ltnc` Latency | G only | no | UInt32 | 4 | bad size | 0 |
| Stream 3/4 | `sfmt` VirtualFormat | G only | yes (exactly 40) | AudioStreamBasicDescription | 40 | bad size | current rate, 2 ch, f32 packed native-endian interleaved |
| Stream 3/4 | `pft ` PhysicalFormat | G only | yes (exactly 40) | AudioStreamBasicDescription | 40 | bad size | same as virtual |
| Stream 3/4 | `sfma` AvailableVirtualFormats | G only | no | AudioStreamRangedDescription[] | 56·n | truncate | one per rate, min = max = rate |
| Stream 3/4 | `pfta` AvailablePhysicalFormats | G only | no | AudioStreamRangedDescription[] | 56·n | truncate | same |

**Rules**:

- **The table drives every call.** One table drives `has`, `settable`, `size`, `get` and `set`, so they agree.
- **Error statuses.** `HasProperty` answers false in every one of these cases. The other calls return:

| Case | Status |
|---|---|
| Unknown object | `kAudioHardwareBadObjectError` |
| A selector not in the table, a wrong scope or a non-main element | `kAudioHardwareUnknownPropertyError` |
| A null address, or a null out-pointer that is needed | `kAudioHardwareIllegalOperationError` |
| Setting a property that is not settable | `kAudioHardwareUnsupportedOperationError` |
| A setter's size that is not exact | `kAudioHardwareBadPropertySizeError` |
| A rate that is not 44 100 or 48 000 | `kAudioHardwareIllegalOperationError` |
| A format with any field (except `mReserved`) that does not match an available format | `kAudioDeviceUnsupportedFormatError` |
| Queuing the change request fails | `kAudioHardwareUnspecifiedError` |

- **Qualifiers.** The `ownd` qualifier is an array of AudioClassID (only whole entries count). An object matches when its class or its base class is in the array, so `aobj` matches all. An empty or null qualifier means all. `GetPropertyDataSize` honours the qualifier and the scope too.

## Context

- Files involved:
  - New: `crates/mic-driver/{Cargo.toml, Info.plist}`, `crates/mic-driver/src/{lib,ids,sync,ring,clock,device,properties,abi,driver}.rs`, `crates/mic-driver/src/bin/sound-babound-mic-list.rs`, `crates/mic-driver/tests/{bundle.rs, load_bundle.c, scripts.rs}` (`scripts.rs` added in review), `scripts/{build-driver-macos,install-driver-macos,uninstall-driver-macos,notarize-driver-macos,driver-common}.sh`.
  - Modified: `Cargo.toml` (member, workspace deps), `crates/engine/src/capture.rs`, `crates/engine/src/platform/{mod,macos,linux,windows}.rs`, `crates/app/src/platform/macos.rs`, `crates/app/src/config.rs`, `README.md`, `CLAUDE.md`. (`crates/engine/src/cpal_sink.rs` and `crates/app/src/platform/mod.rs` needed no change: the smoke test takes the built-in exclusions through `CpalCaptureFactory::new`.)
- Related patterns:
  - pure cores with injected traits and fakes (`SupervisorCore`, `DeviceHost`, `InputSelector`);
  - the app's plist key test (`plist_value` in `crates/app/src/platform/mod.rs`);
  - `scripts/bundle-macos.sh` (version from `cargo pkgid`, `plutil -lint`, `codesign --verify --strict`);
  - the realtime rules in `CLAUDE.md`.
- Dependencies (all macOS-only, smallest feature sets that build):
  - `objc2-core-audio` (`std`, `AudioHardware`, `AudioServerPlugIn`) for the constants, `AudioObjectPropertyAddress` and, in the listing binary, `AudioObjectGetPropertyData`/`AudioObjectGetPropertyDataSize`;
  - `objc2-core-audio-types` (`std`, `CoreAudioBaseTypes`) for `AudioStreamBasicDescription`, `AudioTimeStamp`, `AudioValueRange` and `AudioChannelLayout`;
  - `objc2-core-foundation` (`std`, `CFString`, `CFUUID`, `CFPlugIn`, `CFPlugInCOM`, `CFDictionary`);
  - dev-only, under cfg: `loom` 0.7 (`cfg(loom)`) and `no-panic` 0.1 (`cfg(no_panic_check)`).

  `mach_absolute_time` and `mach_timebase_info` are declared by hand (libSystem). The function table, the host interface and `AudioServerPlugInIOCycleInfo` are declared by hand from the SDK header, since `objc2-core-audio` has only the constants.

- Tests need Xcode or the Command Line Tools (`xcrun clang` with the macOS SDK), which the Rust toolchain on macOS needs anyway.

## Development Approach

- **Testing approach**: Regular (code first, then tests).
- Complete each task fully before moving to the next. Every task leaves these clean: the four `CLAUDE.md` gates, the Linux stub cross-check (`cargo clippy --workspace --all-targets --target x86_64-unknown-linux-gnu` with the stub `PKG_CONFIG`), and, from the task that adds them, the two driver checks:

```sh
RUSTFLAGS="--cfg loom" cargo test -p sound-babound-mic --release --lib --target-dir target/loom loom
RUSTFLAGS="--cfg no_panic_check" cargo build -p sound-babound-mic --release --target-dir target/no-panic
```

- Commit boundaries:
  1. tasks 1–3, the pure core;
  2. tasks 4–6, the property table and the C boundary;
  3. task 7, the bundle, build and install scripts;
  4. tasks 8–9, the app's device switch and the docs.

  A task may be its own commit, but no commit spans two groups.

- **Realtime code** (WriteMix and ReadInput through DoIO, Begin and End IO, the timestamp, and WillDo kept as light):
  - no lock, allocation, free, logging, CoreFoundation call or host call;
  - only atomics and the preallocated ring;
  - no panic path (see "No panic paths");
  - inner functions carry `#[cfg_attr(no_panic_check, no_panic::no_panic)]`.
- **Agents must not**:
  - install or uninstall the driver;
  - restart the audio server;
  - run `install-driver-macos.sh`, `uninstall-driver-macos.sh`, `notarize-driver-macos.sh` or `sound-babound-mic-list`;
  - notarize, play audio or open the microphone.

  Running `scripts/build-driver-macos.sh` (build and sign only) is allowed. The tests load the bundle only into the test process, through CFPlugIn; no audio server is involved.

- **CRITICAL: every task MUST include new/updated tests**
- **CRITICAL: all tests must pass before starting next task**

## Implementation Steps

### Task 1: The driver crate and the loopback ring

**Files:**

- Modify: `Cargo.toml`
- Create: `crates/mic-driver/Cargo.toml`, `crates/mic-driver/src/{lib,ids,sync,ring}.rs`
- [x] Add `crates/mic-driver` to the workspace and the new workspace dependencies:
  - `crate-type = ["cdylib"]`;
  - the macOS-only dependency table;
  - `[target.'cfg(loom)'.dev-dependencies] loom`;
  - `[target.'cfg(no_panic_check)'.dependencies] no-panic`;
  - `[lints.rust] unexpected_cfgs` with `check-cfg = ['cfg(loom)', 'cfg(no_panic_check)']`.

  No `panic = "abort"` anywhere, so unwinding stays enabled.

- [x] `lib.rs`: `#![cfg(target_os = "macos")]`, plus the crate docs (what the driver is, the sources read for design and the no-copy statement).
- [x] `ids.rs`: every constant from the table under "Fixed identifiers".
- [x] Confirm loom 0.7's model of `fence(Acquire)`/`fence(Release)` and Relaxed loads and stores from its docs and source, and with a message-passing litmus test under `cfg(loom)` (a loom test that must find the stale read when the fences are removed, and none with them).
- [x] `sync.rs`: re-export the `AtomicU32`/`AtomicU64`/`AtomicI64`/`AtomicBool` of `loom` under `cfg(loom)`, of `std` otherwise; the named orderings `PAYLOAD_LOAD`, `PAYLOAD_STORE`, `DESC_LOAD`, `DESC_STORE` and the wrappers `fence_acquire()`/`fence_release()`. In the std build they are the protocol's Relaxed orderings and real fences. In the loom build they are the same if the confirmation passed; otherwise they are the substitutes loom does model, as described under "Model check and the fences". The module docs record which case holds, and in the substitute case the ring's docs carry the fence argument as a reasoned proof.
- [x] `ring.rs`: `Ring::new(capacity)`, where `capacity` is a power of two at least 2 (production uses `ids::RING_FRAMES`, 65 536). It provides `invalidate()`, `write(sample_time: f64, frames: &[f32])` and `read(sample_time: f64, out: &mut [f32])`, exactly as in "Loopback protocol", with all atomics, orderings and fences taken from `sync.rs`. Odd trailing samples are ignored and frame counts come from `len / 2`. A `#[cfg(test)]` variant of `read` takes a hook called between the copy and the re-check. `write` and `read` carry the `no_panic` attribute and follow "No panic paths": `f64 → i64` by `floor` and a saturating `as`, `wrapping_*`/`saturating_*` on sample times, masks for slots, and `get`/`get_mut`/`split_at_checked`/`split_at_mut_checked`/`chunks_exact` instead of indexing or `split_at`.
- [x] Tests:
  - write then read at the same time returns the same frames, also across the wrap;
  - reads before, after and partly outside the range are silent for exactly the outside frames;
  - a gap between two writes is never audio;
  - a read before its write is silent;
  - a backward jump drops the old range;
  - a reader continuing past the last written frame gets silence from the first unwritten one;
  - frames evicted by a wrap are silent;
  - `invalidate` silences everything until the next write;
  - more frames than the capacity keeps the last `capacity`;
  - NaN, ±inf, huge and negative sample times don't panic;
  - a concurrent second writer is dropped;
  - deterministic hook tests: a read across the end of a stable range keeps its valid prefix; an overwrite of the copied slots during the hook zeroes the whole read; an invalidation during the hook zeroes the whole read;
  - a thread stress test: 1 writer and 2 readers, one of them sleeping in the hook across slot reuse. Each frame encodes its sample time and channel (L = t, R = −t − 1 as f32). Every read returns exactly the encoded frames for the verified part and zeros elsewhere, never a mix, and a zeroed read is zero throughout.
- [x] `ring::loom_tests` (cfg(loom)): a 4-frame ring, 1 writer doing two writes that wrap, and 1 reader. Every outcome is the right frames or silence. Plus the litmus test above.
- [x] Run the project test suite, the Windows check, the Linux stub cross-check and the two driver checks; they must pass before task 2. (All pass. Until task 5 exports DoIO, the cdylib drops the ring, so the no-panic link check has nothing to bind yet.)

### Task 2: The clock and the timeline cell

**Files:**

- Create: `crates/mic-driver/src/clock.rs`
- [x] `HostClock` trait (`now() -> u64`, `timebase() -> (u32, u32)`), with `MachClock` over the hand-declared `mach_absolute_time` and `mach_timebase_info`.
- [x] `PeriodRatio::new(timebase, rate) -> Option<PeriodRatio>` (the reduced `num/den` from "Clock and timeline", held as `NonZeroU64`; `None` on overflow or a zero factor, computed with `checked_mul`).
- [x] `TimelineCell`: `publish(anchor, ratio)` (non-realtime, the caller holds the state mutex), which takes the next seed. Also `zero_timestamp(now) -> Result<(f64, u64, u64), Status>`: 4 bounded attempts, integer math, carrying the `no_panic` attribute and following "No panic paths": divisions only by `NonZeroU128` divisors rebuilt with `NonZero*::new` from the slot (a zero counts as a failed attempt), `checked_mul` for `periods · num` with `kAudioHardwareUnspecifiedError` as the fallback, `saturating_add` and a saturating `u128 → u64` for the host time, slots reached with `get`. A `#[cfg(test)]` `publish_paused` stops after writing the slot's fields, before the tag and `current`.
- [x] Tests:
  - a sequence of fake host times gives the expected pairs;
  - the same pair within one period;
  - a call after an awake stall of several periods catches up in one call;
  - 44 100 and 48 000 Hz;
  - a 1:1 and a 125:3 timebase;
  - pairs never go backwards;
  - a new publish gives a new seed and origin 0 (the restart and the sleep and wake case);
  - `zero_timestamp` completes and returns the old timeline while a publish is paused mid-update;
  - a reader whose slot was reused retries and gets the newest one;
  - overflow is refused;
  - `now` before the anchor and `now = u64::MAX` don't panic.
- [x] Run the project test suite and the driver checks; they must pass before task 3. (All pass. As in task 1, the no-panic link check binds `zero_timestamp` only once task 5 calls it from GetZeroTimeStamp.)

### Task 3: Device state, start/stop, the rate change and the host worker

**Files:**

- Create: `crates/mic-driver/src/device.rs`
- [x] The `Host` trait: `properties_changed(object, &[AudioObjectPropertyAddress]) -> Status`, `request_config_change(device, action: u64) -> Status`.
- [x] `Worker`: a thread owning a `Box<dyn Host>` that runs `HostCall`s from an mpsc channel in order, with no lock held. `send` reports a queue failure. `shutdown` (tests) closes the channel and joins.
- [x] `DeviceCore`, holding:
  - the `Ring` and the `TimelineCell`;
  - the clock (`&'static dyn HostClock`);
  - `Mutex<State { start_count, rate, initialized }>`, which realtime code never touches and which is never held across a host call; a poisoned lock is recovered with `PoisonError::into_inner`;
  - `Option<Worker>`, set once by `initialize(host)`. A second `initialize` is an error.
- [x] `start_io` and `stop_io`:
  - On 0→1, under the lock: publish a new timeline (anchor = now, next seed, ratio for the current rate) and `ring.invalidate()`. Then, after the lock, queue `PropertiesChanged(device, [goin])`.
  - On 1→0, queue the same notification.
  - Other starts and stops only change the count.
  - A stop at 0 returns `kAudioHardwareIllegalOperationError` and changes nothing.
- [x] `request_rate(rate)`:
  - an unsupported rate is an error;
  - the current rate returns Ok and does nothing;
  - otherwise queue `RequestConfigChange(action = rate as u64)` and return Ok, or the unspecified error if queuing fails.

  It never waits for the worker or the host. No shared pending rate exists.

- [x] `perform_change(action)`:
  - validate `action` again (a supported rate, else an error);
  - under the lock, set the rate and publish a new timeline (anchor = now, next seed, new ratio), whether running or not;
  - `ring.invalidate()`.

  Both stream formats derive from the one rate, so they are always in sync. `abort_change(action)` applies nothing.

- [x] Tests with a `FakeClock` and a `FakeHost` that records calls (optionally calling `perform_change` synchronously from inside `request_config_change`):
  - several clients; the anchor is set only on the first start; the range is reset on the first start;
  - stop underflow;
  - the `goin` notification exactly on 0↔1;
  - a rate request recorded with its rate and nothing applied before perform;
  - after perform, the rate, the ratio, the seed and both formats agree;
  - abort, and an old abort after a newer request;
  - two overlapping setters, each perform applying its own rate;
  - a host that performs synchronously inside the request (no deadlock);
  - an immediate host failure leaves the state unchanged;
  - a closed queue returns the error;
  - the current rate and an unsupported rate.
- [x] Run the project test suite and the driver checks; they must pass before task 4.

### Task 4: The property table

**Files:**

- Create: `crates/mic-driver/src/properties.rs`
- [x] A pure table keyed by (object, selector), with each row's legal scopes, settable flag, type and value builder. Values come from a snapshot `{ rate, running }`.
- [x] `has`, `is_settable`, `data_size(qualifier)`, `get(qualifier, in_size) -> Result<(Value bytes, out_size), Status>` and `set(data) -> Result<SetEffect, Status>`, where `SetEffect` is `None` or `RequestRate(f64)`. All five obey the rules under "Property table".
- [x] Encoding: little helpers write whole scalars, truncated lists and the 52-byte channel layout into a byte buffer. Strings are produced through an injected `make_string(&str) -> *const c_void`, so tests use a fake. The `uidd` qualifier arrives already decoded as `Option<String>` from the boundary.
- [x] Format validation compares every ASBD field except `mReserved` with the available ones.
- [x] Tests:
  - every row: has, settable, exact size, value and the short-buffer result (truncation for lists, `BadPropertySize` for whole values, related-devices with 0 bytes when one id does not fit);
  - an unknown property, an unknown object, a wrong scope and a non-main element;
  - the device list only on G and main;
  - stream properties only on G, also on the input stream;
  - `dflt`, `sflt`, `ltnc`, `saft`, `dch2` and `srnd` only on I and O (G answers has: false);
  - streams and owned objects by scope;
  - the class qualifier empty, with several classes and with the base class;
  - the `uidd` known, unknown and badly sized qualifier;
  - a setter of the wrong size, an unsupported rate, an unsupported format and the current rate;
  - an agreement sweep over all objects × all selectors in the table × scopes G/I/O/play-through × elements main and 1: `has` ⇔ `size` ok ⇔ `get` with the full size ok, and `settable` ⇔ `set` is not `UnsupportedOperation`; the sweep's expected scope set per row comes from the table above, so `dch2` and `srnd` are expected on I and O only.
- [x] Run the project test suite and the driver checks; they must pass before task 5. (All pass, with the Windows check and the Linux stub cross-check. The property calls are not realtime, so the no-panic check covers nothing new here.)

### Task 5: The C boundary

**Files:**

- Create: `crates/mic-driver/src/{abi,driver}.rs`
- [x] `abi.rs` declares, with one macro per struct:
  - `DriverInterface`: all 23 slots in header order, including `_reserved`;
  - `HostInterface`;
  - `AudioServerPlugInIOCycleInfo`;
  - `AudioServerPlugInClientInfo`.

  The same macro also emits, under `cfg(test)`, each field's name and its C rendering through a `CType` trait. The trait is implemented for the primitives (`u8` → `UInt8`, `u32` → `UInt32`, `i32` → `SInt32`, `u64`, `f64`, `c_void`), for `*const T`/`*mut T` (with `const` on the pointee), for the objc2 and hand-declared structs, and for `unsafe extern "C" fn` pointers of arity 0–9.

  The ABI details are part of the declaration:

  - `AudioServerPlugInDriverRef` = `*mut *mut DriverInterface`;
  - `AudioServerPlugInHostRef` = `*const HostInterface`;
  - `QueryInterface(*mut c_void, CFUUIDBytes /* by value */, *mut *mut c_void) -> i32`;
  - `HasProperty -> u8` (Boolean);
  - `AddRef`/`Release -> u32`.
- [x] `driver.rs`:
  - `#[repr(C)] struct Driver { vtable: *const DriverInterface, refs: AtomicU32, core: DeviceCore, … }`;
  - one `static DRIVER_TABLE`;
  - the entry points recover `&Driver` from `inDriver` by a pointer cast (null or foreign pointers give `kAudioHardwareBadObjectError`);
  - production uses one `OnceLock<Driver>` with `MachClock`, and tests build their own leaked `Driver` with a fake clock, so tests never share state;
  - `CHost` implements `Host` over the host pointer given at `Initialize`.
- [x] Entry points:
  - `QueryInterface` (IUnknown or the driver interface UUID: AddRef and return the same pointer; else `E_NOINTERFACE` and null);
  - `AddRef`/`Release` (Release saturates at 0 and never frees);
  - `Initialize`;
  - `CreateDevice`/`DestroyDevice` (`kAudioHardwareUnsupportedOperationError`);
  - `AddDeviceClient`/`RemoveDeviceClient` (Ok, ignored);
  - Perform and Abort;
  - the five property calls (CFString creation and qualifier borrowing here);
  - `StartIO`/`StopIO`;
  - `GetZeroTimeStamp`;
  - `WillDoIOOperation`: ReadInput and WriteMix give (true, in place); everything else gives (false, true);
  - `BeginIOOperation`/`EndIOOperation`: no-ops after the device id check;
  - `DoIOOperation`: ReadInput on stream 3 at `mInputTime.mSampleTime`, WriteMix on stream 4 at `mOutputTime.mSampleTime`, over `ioBufferFrameSize` frames of the main buffer. A null buffer or cycle info gives `kAudioHardwareIllegalOperationError`, a wrong device `kAudioHardwareBadDeviceError`, a wrong stream `kAudioHardwareBadStreamError`.
- [x] Every entry point wraps its body in `catch_unwind` and returns its signature's failure value on a panic:
  - `kAudioHardwareUnspecifiedError` for statuses;
  - false for `HasProperty`;
  - null for the factory;
  - the unchanged count for AddRef and Release.

  The realtime bodies (`do_io_inner`, the timestamp, Begin, End, WillDo) carry `no_panic` and follow "No panic paths" (the frame count clamped to the buffer with `min`, the buffer built with `slice::from_raw_parts_mut` only after the null and length checks). A `#[cfg(test)]` fault switch on the test `Driver` makes the non-realtime entry points panic on demand.

- [x] The factory:
  - `#[unsafe(no_mangle)] extern "C" fn SoundBaboundMicFactory(CFAllocatorRef, CFUUIDRef) -> *mut c_void`;
  - it returns the static driver (one reference added) only for the AudioServerPlugIn type UUID, and null otherwise or for a null UUID;
  - on the first creation it calls `CFPlugInAddInstanceForFactory(factory UUID)` through a `Registrar` trait (fakeable) and never removes it.

  The instance is static and never freed, so CFPlugIn never unloads the plug-in, and no unload path exists that could outlive the worker. The crate docs say so.

- [x] Tests, in-process through the test `Driver`'s function table with a Rust `FakeHostBox` (`HostInterface` first, then a recorder):
  - the factory with the right type, a wrong type and null;
  - registration once and never removed (fake `Registrar`);
  - `QueryInterface` with IUnknown, the driver UUID and a random UUID;
  - the AddRef/Release counts and saturation;
  - Initialize twice;
  - property calls for a scalar, a list, a string (a real CFString, released by the test), the `uidd` qualifier and a null address;
  - StartIO, a WriteMix and ReadInput round trip through `DoIOOperation`, and `GetZeroTimeStamp` with a fake clock;
  - WillDo for every operation;
  - the `goin` notification reaching the fake host;
  - set rate → the fake host gets `RequestDeviceConfigurationChange` with the rate → Perform → the rate is read back;
  - Create and Destroy unsupported;
  - each kind of non-realtime entry point with a forced panic returns its failure value;
  - `cfg!(panic = "unwind")`.
- [x] Run the project test suite and the driver checks; they must pass before task 6. (All pass, with the Windows check and the Linux stub cross-check. The no-panic link check now binds the realtime bodies through the exported factory: an injected index panic in `do_io_inner` fails the link.)

### Task 6: ABI check against the SDK, the plist and the bundle load test

**Files:**

- Create: `crates/mic-driver/Info.plist`, `crates/mic-driver/tests/{bundle.rs, load_bundle.c}`
- Modify: `crates/mic-driver/src/abi.rs`
- [x] `abi::tests::declarations_match_the_sdk`: generate a C file from the macro data and compile it with `xcrun --sdk macosx clang -fsyntax-only -x c`, including `<CoreAudio/AudioServerPlugIn.h>`. It lives in `abi.rs`, inside the crate-wide `#![cfg(target_os = "macos")]`, so it compiles to nothing on Windows and Linux. The file holds:
  - `_Static_assert(sizeof(T) == N)` for each struct, and `offsetof(T, field) == N` for each field, with N from Rust's `size_of`/`offset_of!`;
  - for every slot of both interfaces, `_Static_assert(__builtin_types_compatible_p(__typeof__(((T*)0)->Field), <Rust signature rendered in C>), "Field")`.

  So a UUID by pointer, a `UInt32` for a `Boolean`, a missing `const` or a swapped argument fails to compile. A failure prints clang's output.

  Also test the checker itself: one deliberately wrong rendering (QueryInterface with `REFIID *`) must fail.

- [x] `Info.plist` (template) holds:
  - `CFBundleDevelopmentRegion`, `CFBundleExecutable` `SoundBaboundMic`, `CFBundleIdentifier`, `CFBundleInfoDictionaryVersion` 6.0, `CFBundleName`;
  - `CFBundlePackageType` `BNDL`;
  - `CFBundleShortVersionString` and `CFBundleVersion` `@VERSION@`;
  - `LSMinimumSystemVersion` 11.0;
  - `CFPlugInFactories` {factory UUID: `SoundBaboundMicFactory`};
  - `CFPlugInTypes` {`443ABAB8-E7B3-491A-B985-BEB9187030DB`: [factory UUID]};
  - `AudioServerPlugIn_MachServices` (empty array).

  A unit test checks these keys through `/usr/bin/plutil -extract <keypath> raw|json` and `plutil -lint`, and checks that the constants in `ids.rs` match.

- [x] `tests/bundle.rs`, whose first line is `#![cfg(target_os = "macos")]`, so it compiles to an empty test crate on Windows and Linux:
  1. Locate the library deterministically. Cargo builds the package's lib target (the cdylib) before it runs the package's integration tests, into the same `<target-dir>/[<triple>/]<profile>/` as the test binary, which itself lives in that directory's `deps/`. The test takes `std::env::current_exe()`, its parent `deps/`, and looks for exactly `deps/libsound_babound_mic.dylib`, then the uplifted `<profile>/libsound_babound_mic.dylib`, in that order. If neither exists, the test fails (never skips) with a message naming both paths and saying to run it through `cargo test -p sound-babound-mic`.
  2. Assemble `SoundBaboundMic.driver/Contents/{Info.plist (version substituted), MacOS/SoundBaboundMic}` in a temp dir.
  3. Check with `nm -gU` that the only exported symbol is `_SoundBaboundMicFactory`.
  4. Compile `load_bundle.c` with `xcrun clang -framework CoreFoundation` and run it on the bundle. A missing `xcrun` fails the test with a clear message too.

  The C program, an ordinary process:

  - loads the bundle through `CFPlugInCreate`;
  - finds exactly one factory for `kAudioServerPlugInTypeUUID`;
  - checks that `CFPlugInInstanceCreate` with a wrong type gives NULL;
  - creates the instance;
  - calls `QueryInterface` through the SDK-declared `AudioServerPlugInDriverInterface` with `kAudioServerPlugInDriverInterfaceUUID` by value (same pointer, S_OK), IUnknown (S_OK) and a random UUID (`E_NOINTERFACE`, NULL);
  - checks AddRef/Release counts;
  - calls `HasProperty`, `GetPropertyDataSize` and `GetPropertyData` for the device name (CFString equal to "Sound-Babound Mic", released) and the nominal rate (48000);
  - prints `ok`.

  It calls no `Initialize` and no IO, and loads no audio server.

- [x] Run the Windows check (`cargo check --workspace --all-targets --target x86_64-pc-windows-msvc` as well as the gate's plain form) and the Linux stub cross-check (`--all-targets`), confirming `tests/bundle.rs` and the ABI check compile to nothing there.
- [x] Run the project test suite and the driver checks; they must pass before task 7. (All pass. Besides the QueryInterface-by-pointer case, the checker is also shown to catch a Boolean as UInt32, a missing const, swapped arguments, a wrong offset and a wrong field size.)

### Task 7: Build, listing tool and the install, uninstall and notarization scripts

**Files:**

- Create: `crates/mic-driver/src/bin/sound-babound-mic-list.rs`, `scripts/{build-driver-macos,install-driver-macos,uninstall-driver-macos,notarize-driver-macos,driver-common}.sh`
- [x] `sound-babound-mic-list`:
  - its CoreAudio code (the HAL queries, the CFString conversion and every use of `objc2-core-audio` and `objc2-core-foundation`) sits in a `#[cfg(target_os = "macos")]` module, and those crates are only in the macOS dependency table;
  - on macOS it reads `kAudioHardwarePropertyDevices`, then each device's `kAudioDevicePropertyDeviceUID` and name, and prints `<UID>\t<name>` lines, with tabs and newlines in names replaced by spaces through a pure `format_line` (not cfg-gated, so it is tested on every OS);
  - any HAL error exits 1 with a message;
  - on other OSes a `#[cfg(not(target_os = "macos"))]` `main` prints "macOS only" and exits 1, with no unused-code warnings.

  Test `format_line` only.

- [x] `scripts/build-driver-macos.sh` (macOS only):
  1. Read the version with `cargo pkgid -p sound-babound-mic`.
  2. Build with `MACOSX_DEPLOYMENT_TARGET=11.0`. When `rustup target list --installed` has both `aarch64-apple-darwin` and `x86_64-apple-darwin`, build both and `lipo -create` the library and the tool, then verify with `lipo -archs` that both are present. Otherwise build for the host and print a note naming the missing target.
  3. Assemble `target/release/SoundBaboundMic.driver`: remove the old one, substitute `@VERSION@`, `plutil -lint`, and check the factory and type keys with `plutil -extract`. Copy `sound-babound-mic-list` to `target/release/`.
  4. Check with `nm -gU` that only the factory symbol is exported.
  5. Sign the tool, then the bundle:
     - with `SOUND_BABOUND_SIGN_IDENTITY` set: `codesign --force --options runtime --timestamp --sign "$id"`;
     - otherwise ad hoc (`--sign -`), with a "for local testing only" note.
  6. `codesign --verify --strict` both.
- [x] `scripts/install-driver-macos.sh` (`sudo`, human only):
  - Refuse unless macOS and root.
  - Locate the bundle and the tool: an argument, else next to the script (the DMG), else `<repo>/target/release`.
  - Verify the source signature (`codesign --verify --strict`, plus a warning if it is ad hoc) before touching anything.
  - Warn that all audio on the machine stops for a moment.
  - Remove any installed copy, then copy with `ditto`, which keeps the quarantine attribute (never `xattr -d`).
  - Set `chown -R root:wheel`, directories and the executable 755, other files 644.
  - Restart the audio server: `killall coreaudiod` on macOS ≥ 14.4 (from `sw_vers -productVersion`), else `launchctl kickstart -k system/com.apple.audio.coreaudiod`, with the other as a fallback.
  - Poll the tool every second for up to 30 s, until a run exits 0 and has a line whose first field is exactly the device UID (`awk -F'\t'`). Fail on timeout.
  - Finally say that apps already running may need a restart to see the device.
- [x] `scripts/uninstall-driver-macos.sh` (`sudo`, human only):
  - Remove `/Library/Audio/Plug-Ins/HAL/SoundBaboundMic.driver`.
  - Restart the audio server the same way. The restart and poll helpers are shared through a small `scripts/driver-common.sh` that both scripts source.
  - Confirm removal only from a listing that exited 0 and lacks the UID. A failed listing never counts. A timeout reports "not confirmed".
- [x] `scripts/notarize-driver-macos.sh` (human only):
  1. Require `SOUND_BABOUND_SIGN_IDENTITY` and `SOUND_BABOUND_NOTARY_PROFILE`, and refuse an ad hoc bundle (`codesign -dv` must show a Developer ID Application authority).
  2. Stage the bundle, the tool and the install and uninstall scripts (with `driver-common.sh`).
  3. Create the DMG with `hdiutil create -format UDZO` and sign it with `--timestamp`.
  4. `xcrun notarytool submit --keychain-profile … --wait`, and require the status `Accepted` (otherwise print the log command and fail).
  5. `xcrun stapler staple`, `xcrun stapler validate`, `spctl -a -t open --context context:primary-signature -v`.

  No credentials live in the repository.

- [x] Run `scripts/build-driver-macos.sh` (ad hoc) and `codesign --verify --strict target/release/SoundBaboundMic.driver`. Check the three human-only scripts and `driver-common.sh` with `bash -n` only. (Done; `shellcheck -x` is clean on all five too. Only `x86_64-apple-darwin` is missing here, so the build was host-only (arm64, `minos 11.0`) with the note; the universal branch was not exercised.)
- [x] Run the Windows check (plain and `--all-targets`) and the Linux stub cross-check (`--all-targets`), confirming the binary builds as the stub there with no warnings.
- [x] Run the project test suite and the driver checks; they must pass before task 8. (All pass. A test in `ids.rs` checks that `driver-common.sh`'s constants match `ids.rs`.)

### Task 8: The app's switch to "Sound-Babound Mic"

**Files:**

- Modify: `crates/engine/src/platform/{mod,macos,linux,windows}.rs`, `crates/engine/src/capture.rs`, `crates/app/src/platform/macos.rs`, `crates/app/src/config.rs` (`cpal_sink.rs` and the app's `platform/mod.rs` needed no change)
- [x] Engine:
  - `platform::BUILTIN_VIRTUAL_INPUTS: &[&str]`: on macOS `["Sound-Babound Mic", "SoundBaboundMic_Device_UID"]` (the display name, and the UID that appears in cpal's `coreaudio:<UID>` id and in a name that fell back to the id); `&[]` on Linux, Windows and the fallback in `mod.rs`.
  - `SMOKE_MIC_PATTERN` on macOS becomes "Sound-Babound Mic", and the `mic_host` doc no longer names BlackHole.
- [x] `capture.rs`:
  - a pure `capture_exclusions(configured: Vec<String>, builtin: &[&str]) -> Vec<String>`;
  - `CpalCaptureFactory::new` applies it with `platform::BUILTIN_VIRTUAL_INPUTS`, so builds, probes (`probe_mic`) and the ignored smoke test all exclude the built-in device;
  - a driver-crate test reads the engine's `platform/macos.rs` with `include_str!` and checks that both literals match `ids.rs`.
- [x] Engine tests, on every OS, with a fake built-in list:
  - an input known only by the UID (name = id = `coreaudio:SoundBaboundMic_Device_UID`) is excluded;
  - `virtual_device = "BlackHole"` with Sound-Babound Mic as the default input and a remembered physical input falls back to that input;
  - the same with no remembered physical input is `Excluded`;
  - an ordinary input stays the default.
- [x] App `platform/macos.rs`:
  - `default_virtual_device()` becomes "Sound-Babound Mic";
  - `default_virtual_device_preference()` becomes `None`;
  - `virtual_input_exclusions` keeps the pattern;
  - `virtual_mic_hint`: install the Sound-Babound Mic driver (`scripts/install-driver-macos.sh`), then choose "Sound-Babound Mic" as the microphone in the call app;
  - `virtual_mic_not_found`: "not found, install the Sound-Babound Mic driver";
  - `virtual_device_missing_hint`: install the driver, and mention that BlackHole or another virtual cable still works by setting `[mic] virtual_device` to its output.

  Update `mic_defaults_target_blackhole` accordingly (renamed).

- [x] `config.rs`: the template's `[mic]` comments name "Sound-Babound Mic" as the macOS default (no "2ch" preference) and show BlackHole as an alternative pattern. Template tests still resolve without warnings.
- [x] Run the project test suite and the driver checks; they must pass before task 9.

### Task 9: Documentation

**Files:**

- Modify: `CLAUDE.md`, `README.md`
- [x] `CLAUDE.md`:
  - a `crates/mic-driver` section (modules, ids, the loopback protocol, `sync.rs` and which loom case holds, the timeline cell, the no-panic rules, the worker, the property table rules, the ABI check, the bundle test and how it finds the library, the listing tool);
  - the scripts;
  - the platform-code list (the whole crate) and the cfg gates that keep it empty elsewhere (`lib.rs`, `tests/bundle.rs`, the listing binary's stub);
  - the new defaults (`default_virtual_device`, no preference, `BUILTIN_VIRTUAL_INPUTS`, `capture_exclusions`, `SMOKE_MIC_PATTERN`);
  - the agent rules (no install or uninstall, no audio-server restart, no install, uninstall or notarize script, no listing tool; the build script is fine);
  - the verification section: the two driver checks and the need for `xcrun clang`.
- [x] `README.md`:
  - the macOS setup: build with `scripts/build-driver-macos.sh` or use the notarized DMG; install with `sudo scripts/install-driver-macos.sh` (audio stops for a moment, running apps may need a restart); choose "Sound-Babound Mic" as the call app's microphone; uninstall;
  - the `virtual_device` row: "Sound-Babound Mic" on macOS, with no preference;
  - BlackHole as an optional alternative;
  - the tray status texts;
  - the notarization steps for maintainers.
- [x] Run the project test suite; it must pass before task 10. (All pass, with fmt, clippy, the Windows check, the Linux stub cross-check and both driver checks.)

### Task 10: Verify acceptance criteria

- [x] `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets` (zero warnings), `cargo test --workspace`, and `cargo check --workspace --target x86_64-pc-windows-msvc`. (All clean.)
- [x] The Linux stub cross-check: `cargo clippy --workspace --all-targets --target x86_64-unknown-linux-gnu`. (No warnings.)
- [x] The loom check and the no-panic check. (The five loom tests pass: the three protocol models (one writer wrapping and one reader, a restart by `invalidate` and a restart by a write that jumps back, each while a reader reads) and the two litmus tests (with and without the fences); the no-panic build links.)
- [x] `scripts/build-driver-macos.sh`, then `codesign --verify --strict target/release/SoundBaboundMic.driver`, then the plist key test. (Host-only arm64 build, ad hoc signed; the signature verifies; the app's plist test and the driver's three plist tests pass.)
- [x] Review the driver's and the engine's test list against the ticket's Testing section, item by item (factory and query-interface; every property-table row and the scope, qualifier and error cases; every loopback case; the concurrency cases including the loom model; start/stop; every clock case; every rate-change case; the ABI check and the bundle load; the panic-to-failure-value case; the capture exclusion cases), and add any test that is missing. (Every listed case has a test in `ring.rs`, `clock.rs`, `device.rs`, `properties.rs`, `abi.rs`, `driver/tests.rs`, `tests/bundle.rs` and the engine's `capture.rs`; none was missing.)
- [x] `grep` finds no BlackHole default left in `crates/*/src/platform/macos.rs`. (Only the alternative-cable hint and its tests mention BlackHole.)

## Post-Completion

These are human-only, on the maintainer's machine (macOS 27, Apple Silicon), with a Developer ID signed and notarized bundle installed.

- "Sound-Babound Mic" appears in Audio MIDI Setup, in a browser call's microphone list and in one desktop call app's microphone list.
- macOS does not offer it as the system output or the sound-effects output, while an app can still open its playback side explicitly.
- With "Mic to call" on, the other side hears the sounds and the microphone, with no crackle over ten minutes. After the app quits, the call app's input is silent.
- 44.1 and 48 kHz both work, and switching the rate in Audio MIDI Setup during a call recovers.
- It survives sleep and wake during a call, and a reboot.
- The microphone prompt for a client that only plays into the device: use a client whose microphone permission is undetermined and that opens only the virtual output (not the tray's "Mic to call", not `play --output-only`). Record the OS version and the result. If it is a problem, the follow-up is splitting the device into an output-only and an input-only one (not this ticket).
- The release artifact: the stapled DMG, downloaded with its quarantine attribute intact, installs and loads.
- Whether an ad hoc signed build loads at all, since that decides how local testing works.
- Uninstall removes the device.
- The ignored smoke test (`cargo test -p babound-engine -- --ignored`) with the driver installed: the mic sink matches "Sound-Babound Mic", and the capture never opens it.

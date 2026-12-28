# Design

A receive-only TETRA decoder app for the Flipper One, working with any SDR that can tune the band. Parts of it are ported from
[Rust-TETRA-Decoder](https://github.com/Kryptoxic/Rust-TETRA-Decoder), a desktop program by the same author, called **the existing
decoder** below. This file says how the app is built and why.

- [1. Scope](#1-scope)
- [2. Facts the design rests on](#2-facts-the-design-rests-on)
- [3. Architecture](#3-architecture)
- [4. Decisions](#4-decisions)
- [5. SDR support](#5-sdr-support)
- [6. Signal chain](#6-signal-chain)
- [7. Voice](#7-voice)
- [8. User interface](#8-user-interface)
- [9. Testing](#9-testing)
- [10. Packaging](#10-packaging)
- [11. State](#11-state)
- [12. Risks](#12-risks)

## 1. Scope

**In scope**

- Find TETRA carriers in a band, and show each cell's identity: MCC, MNC, colour code,
  location area, main carrier frequency, neighbours.
- Follow signalling on the downlink: group and individual calls, who is talking, call
  setup and release, status and short data messages, registrations the network announces.
- Play and optionally record **unencrypted** speech.
- Work with RTL-SDR, Airspy R2/Mini, HackRF and SDRplay RSP receivers, and with anything
  else that has a SoapySDR driver.
- Run on the Flipper One's own 256x144 panel and buttons, and headless from a shell.

**Out of scope**

| Not doing | Why |
|---|---|
| Decryption, key recovery, TEA1–TEA4 | It would change the legal character of the tool. Encrypted traffic is detected, labelled and muted, or played as noise if the user asks for it. |
| Transmitting | The app opens no transmit stream, even on a HackRF. |
| Uplink (handset) decoding | Different burst types and a far weaker signal. The design does not prevent adding it later. |
| Direct Mode (DMO) | A separate standard (EN 300 396). The PHY is reusable, so it could be added later. |
| TEDS (QAM) and π/8-D8PSK carriers | Rare. Detected as "unsupported modulation", not decoded. |

Receiving TETRA traffic that is not addressed to you is restricted or illegal in many
countries even when it is unencrypted. The app is for networks the user is authorised to
monitor. Content logging and recording are therefore off by default.

## 2. Facts the design rests on

Checked in December 2026 against primary sources: Flipper's repositories and docs, the ETSI
specifications, Debian's archive and the SDRplay installer. Anything not confirmed is
marked as such.

### 2.1 Three things that are easily assumed and wrong

1. **The SDR module is not known to be an RTL-SDR.** Flipper has published only
   preliminary figures, 24–1700 MHz with 10 MHz of bandwidth, and says it is experimenting
   with "undocumented features of some unusual chips", with a more conventional SDR as the
   fallback. An RTL-SDR manages about 2.4 MHz, so those figures do not describe one. The
   module is reported to be a USB device. Its chipset, driver and USB ID are unpublished.
   *Consequence:* nothing in this app may assume a particular chip. The module is one more
   device behind the same interface.
2. **The Flipper One's built-in SDR capability cannot receive TETRA.** Flipper's own SDR
   apps use the MT7921 Wi-Fi chip through BirriaSDR, which tunes 2156–2610 and
   4500–6200 MHz. TETRA networks are mostly between 380 and 470 MHz, with some around
   806–870 and 915–921 MHz. External hardware is always needed.
3. **An app cannot simply open a USB device.** flipctl gives hosted apps no USB access.
   An app borrows one device at a time by asking on flipctl's socket
   (`POST /claim/usb/<port>`) and keeping that connection open. This applies to every SDR
   on the USB-A port.

### 2.2 The device

| Item | Value |
|---|---|
| CPU | Rockchip RK3576: 4x Cortex-A72 (CPUs 4–7) and 4x Cortex-A53 (CPUs 0–3) |
| OS | Flipper OS, built on Debian 13 (trixie), arm64, near-mainline kernel |
| Panel | 256x144, 8-bit grey framebuffer, driven by flipctl |
| Input | D-pad with Ok, Back, five soft keys (Esc, View, Power, Edit, Run), PTT, touchpad |
| USB | One USB-A host port (USB 3.1), two USB-C |
| Audio | PipeWire with a PulseAudio socket, linked into apps whose manifest says `audio = true` |
| Shipping | Estimated July 2027. Until then only prototypes and stand-in RK3576 boards exist; Flipper's docs recommend the Armsom Sige5 |

### 2.3 The app platform

Apps for the Flipper One are ordinary Linux programs, **not** Flipper Zero style FAPs. An app
is one AppImage (or script) in `~/Apps`, carrying an `app.toml` manifest. It is a Wayland
client that flipctl composites onto the panel. The first-party framework is `flipctl-app`,
in Rust, drawing with Slint. The public documentation page that describes an HTML/WebKit UI
is out of date; the code is the reference.

| Reference | Use it for |
|---|---|
| `flipperdevices/flipctl` (also served as `flipctl-slint`), `82f988e` | Framework, widgets, `claim.rs`, `ask.rs`, design tokens |
| `flipperdevices/flipctl-apps`, `dfdc638` | `docs/apps.md` is the app authoring guide; bundler in `tools/appimage` |
| `flipctl-apps/apps/fpv`, `apps/radio-detector` | First-party SDR apps: driver loaded with `dlopen`, claim, thread pinning |
| `flipctl-apps/apps/radio`, `apps/recorder` | Audio over the PulseAudio socket in pure Rust |
| `flipperdevices/flipperone-linux-build-scripts`, `a3f5298` | What the OS image contains |

Two platform rules shape the build. The bundler documents that a framework app may link only
`libc`, `libm` and `libgcc_s`, so **SDR libraries are opened at run time with `dlopen`** and
carried in the bundle as pinned Debian packages. And Slint and the framework are used under
**GPL-3.0-only**, which every binary containing them has to respect (section 2.5).

### 2.4 The standard

The message parsers and the channel codes follow ETSI EN 300 392-2 V3.8.1, the channel coding of speech EN 300 395-2 V1.3.1. Both are free at
etsi.org. Clause and table numbers stand beside the constants in the code.

### 2.5 Where the code comes from

| Part | Origin |
|---|---|
| `lower_mac` | Ported. Compared bit for bit with two references |
| `voice` | New. The speech decoder itself is a program that users build (section 7) |
| `sdr` | Ported, with flipctl's USB claim added |
| `phy` | Timing, bursts, synchronisation and frequencies ported. Frequency tracking and bit decisions are new |
| `dsp` | New: one transform for all carriers (section 6.1) |
| `mac` | Parsers written from the standard. Encryption labels, operator names and text tables ported |
| `decode`, `app` | New, with the call-following rules ported |
| `audio` | Speech clean-up and WAV ported, playback new |
| `ui`, `store`, both programs | New |

**That decides the licence.** `lower_mac` derives from osmo-tetra, which is AGPL-3.0-or-later, so this project is too. Combining that
with the GPL-3.0-only Slint framework in one binary is expressly allowed by section 13 of both licences.

## 3. Architecture

### 3.1 Data flow

```
 SDR ──USB──► driver ─► SdrSource ─► ring ─► Channeliser ─┬► Carrier decoder A ─┐
 IQ file ─────────────► SdrSource                         ├► Carrier decoder B ─┤
 rtl_tcp, SpyServer ──► SdrSource                         └► ...                │
                                                                                ▼
        each carrier decoder:  AFC ► timing ► differential demod          Session state
          ► burst sync ► lower MAC ► MAC ► MLE, MM, CMCE, SDS ─────────► (cells, calls,
                             │                                            messages)
                             └► traffic slots ─► call router ─► speech ─► audio │
                                                                                │
                                             Command ◄── UI or CLI ◄── Event ◄──┘
```

One capture feeds many carriers at once. That matters because a TETRA call set up on the
main carrier is often moved to another carrier of the same cell; with the whole capture
channelised, following it needs no retune and loses nothing.

### 3.2 Layout

One Cargo package. Module names are those of the existing decoder on purpose, so that a fix in one
project can be carried to the other.

```
Cargo.toml  Cargo.lock  rust-toolchain.toml  app.toml  deb.lock  icon.png  LICENSE  NOTICE.md
src/
  lib.rs            module tree, nothing else
  build.rs          compiles the Slint pages (Cargo.toml: build = "src/build.rs")
  main.rs           the panel app: arguments, then ui::run
  bin/tetra-cli.rs  headless: devices, scan, listen, decode, record
  error.rs          the error type
  sdr/              SdrSource and its drivers; USB discovery, the flipctl claim, device profiles
  dsp/              channeliser, spectrum, carrier detection
  phy/              frequency and timing recovery, π/4-DQPSK, burst synchronisation, carrier frequencies
  lower_mac/        scrambling, interleaving, convolutional and block codes, logical channels
  mac/              MAC PDUs, fragmentation, LLC, MLE, MM, CMCE, SDS, location, encryption labels
  decode/           from bursts to messages; what is known about cells, calls and radios
  voice/            speech channel coding, and running the speech decoder
  audio/            speech clean-up, playback, recording
  store/            settings, exports
  app/              threads, scanning, call following, Command and Event
  ui/               view models (plain Rust), then pages (Slint)
tests/
  support/          synthetic network, channel model, fixtures
  unit/             tests ported with a module that reach its private functions
  <layer>_*.rs      everything else, through the public interface
  fixtures/         golden vectors
tools/<name>/       one directory per tool
docs/
```

### 3.3 Dependency rule

```
dsp ◄─ phy ◄─ lower_mac ◄─ mac ◄─ decode ◄─┐
                  ▲                         ├─ app ◄─ ui, tetra-cli
                  └── voice ◄─ audio ───────┤
sdr, store ─────────────────────────────────┘
```

A module may use only what is to its left. In particular nothing in the top row knows about threads,
files, clocks or devices, and nothing outside `ui` mentions Slint. `tests/architecture.rs` enforces it.

Tests live in `tests/` without exception. New code is tested through public interfaces. A ported module
may keep the declaration that loads its private tests from `tests/unit/`.

### 3.4 Threads

| Thread | Work |
|---|---|
| Driver's own USB threads | Inside the vendor library |
| `receiver` | Reads samples into the ring, detects gaps |
| `decoder` | Channeliser and spectrum, carrier decoders, session state, call following, commands and events |
| Playback | Hands speech to the sound server |
| Main | The interface |

Ten carriers at 2.4 Msps take about 5 % of a core of an x86-64 machine, so splitting the decoder further buys nothing there. Nobody
has measured the Flipper One's A72 cores yet. That will decide whether the split is needed, and which thread runs on which core.

Threads talk over bounded channels. When a consumer is late the oldest block is dropped and **counted**: a dropped block is always
reported as a gap, never passed off as continuous signal.

The release profile keeps unwinding: aborting on panic would take the whole app down with one decoder.

### 3.5 Errors

Three kinds, handled differently. *Signal* problems (a failed CRC, lost sync) are normal and
become statistics. *Device* problems (unplugged, claim refused, driver missing) become a
state the UI explains in a sentence with what to do. *Bugs* panic in tests, and in release
end the affected decoder while the app stays up.

## 4. Decisions

| # | Decision | Reason, and what was rejected |
|---|---|---|
| D1 | Rust, one Cargo package, library plus two binaries | The framework is Rust. A workspace of crates was rejected: the bundler expects one crate, and the module rule gives the same isolation |
| D2 | Port the existing decoder's proven parts into `src/`, module by module, with their tests | Rejected: writing them again, which would repeat bugs already found. Rejected: depending on that program, because its receiver, threads and message parsers are what had to change |
| D3 | Native drivers for RTL-SDR, Airspy and SDRplay, **SoapySDR for HackRF and everything else** | The native ones need fewer packages in the bundle and no third-party SoapySDR module for SDRplay |
| D4 | SDR libraries are `dlopen`ed, never linked | Bundler rule, and the app must start and explain itself with no driver present |
| D5 | SDRplay's software is not bundled | Its licence grants no right to redistribute. The user installs it with `tools/sdrplay` (section 5.3) |
| D6 | Speech is decoded by a separate program that users build from ETSI's source | Neither that source nor a port of it may be passed on (section 7). Costs the user one step |
| D7 | Channelise with one overlap-save FFT of 500 Hz bins | Measured far cheaper than one filter per carrier (section 6.1). Rejected: a polyphase bank on a fixed 25 kHz grid, which cannot serve carriers offset by 6.25 or 12.5 kHz without a second path |
| D8 | The app binds its own Slint page rather than using `flipctl_app::main!` | Two pages need their own layout, and the macro's headless `shot` exists only under `cfg(test)`, out of reach of integration tests. The pieces it is made of are public |
| D9 | Licence AGPL-3.0-or-later | Follows from D2 (section 2.5) |

## 5. SDR support

### 5.1 What each receiver offers

No receiver has been tried with this app yet.

| Receiver | Driver path | Rate used by default | Notes |
|---|---|---|---|
| RTL-SDR (incl. Blog V3, V4) | native, `librtlsdr0` 2.0.2 | 2.4 Msps | 8-bit. Cheap crystals drift tens of ppm. Debian's library supports the Blog V4 and detaches the kernel's TV driver |
| Airspy R2 / Mini | native, `libairspy0` | 2.5 Msps / 3 Msps | 12-bit. Also 10 and 6 Msps |
| SDRplay RSP | native, user-installed API 3.15 | 2 Msps | 14-bit. See 5.3 |
| HackRF One | `soapysdr0.8-module-hackrf`, `libhackrf0` | 4 Msps | 8-bit, spike at the centre frequency. Receive only here |
| Flipper SDR module | unknown | unknown | Expected to need SoapySDR or a small backend, once its specifications are published |
| LimeSDR, bladeRF, others | whatever SoapySDR module is installed | a multiple of 1 kHz near 2.4 Msps | Should work without code changes |
| Network: rtl_tcp, SpyServer | TCP | the server's | Useful without a receiver on the device |

The Airspy HF+ is excluded: its VHF range stops at 260 MHz, below the TETRA bands. The app
says so rather than listing a radio that cannot work.

### 5.2 Getting hold of the device

1. Read `/sys/bus/usb/devices` for known vendor and product IDs. This needs no permission,
   whereas driver enumeration opens the device and would fail before the claim.
2. Claim the port through flipctl and hold the connection for as long as the radio is open.
3. Only now let the driver enumerate, and open the device.
4. On close, error or unplug: stop the stream, close the device, *then* drop the claim.

A device with an unknown ID can be claimed by choosing its port by hand, which is how an
unlisted radio, or the Flipper module on day one, can be made to work. On a development
machine there is no flipctl socket, and step 2 is skipped.

### 5.3 SDRplay

The RSP family needs SDRplay's closed API and its background service. Version 3.15 has an
arm64 build, but the licence only permits use, with SDRplay hardware, and grants no
redistribution. So `tools/sdrplay/install.sh` runs on the user's device: it downloads the
vendor's installer and lets the user read and accept the licence. The native backend then
loads the library by itself. The app detects the common half-way state, an RSP plugged in with no
driver, and says what to do.

How the AGPL treats a program that loads a closed library at run time is debated. Building it for oneself is unaffected. Whether
published binaries will include this backend is not decided. It sits behind the Cargo feature `sdrplay`.

## 6. Signal chain

### 6.1 Numbers

| Quantity | Value |
|---|---|
| Modulation | π/4-DQPSK, 18 000 symbols/s, root-raised-cosine, roll-off 0.35 |
| Carrier spacing, occupied bandwidth | 25 kHz, 24.3 kHz |
| Slot | 510 bits, 255 symbols, 14.167 ms |
| Frame, multiframe, hyperframe | 4 slots, 18 frames (1.02 s), 60 multiframes (61.2 s) |
| FFT block, hop, bin | 2 ms, 1 ms, 500 Hz |
| Carrier decoder input | 72 ksps, 4 samples per symbol, already matched-filtered |

One FFT covers the whole capture: `rate / 500 Hz` points every millisecond, overlapping by
half. To extract a carrier, take the 144 bins around it, multiply by the matched filter's
response, and transform back with a 144-point inverse FFT. The last 72 outputs are one
millisecond of that carrier at 72 ksps. Each extra carrier costs one tiny transform, any
rate that is a multiple of 1 kHz works unchanged, and the spectrum display comes from the
same FFT.

Compared with filtering the full capture separately for each carrier, one core of an x86-64 machine:

| Capture | Filter, per carrier | FFT, once for all | Then, per carrier |
|---|---|---|---|
| 2.4 Msps | 9.2 % | 1.3 % | 0.05 % |
| 5 Msps | 12.9 % | 3.0 % | 0.05 % |
| 10 Msps | 20.9 % | 6.7 % | 0.06 % |

The first column includes timing and demodulation. The finished path, ten carriers with timing, tracking and synchronisation, takes 41 to
58 ms of one core per second of signal at 2.4 Msps.

The method was simulated before being adopted. At 2.4 and 2.048 Msps, with a 71-tap
root-raised-cosine under a Kaiser window (beta 3), the bit error rate matched the
theoretical curve for differentially detected π/4-DQPSK at 6, 8 and 10 dB Eb/N0 to within
the accuracy of a 40 000 bit run, with more than 60 dB of rejection outside ±16 kHz. One trap
showed up: a filter whose delay is not a whole number of samples puts the decision instant
an eighth of a symbol off and costs over 1 dB.

### 6.2 Frequency error

A cheap dongle can be 50 ppm off, 20 kHz at 400 MHz, nearly a whole carrier spacing. Three
steps handle it without a wide-ranging tracking loop:

1. **Measure.** The scanner finds carriers in the averaged spectrum by their shape, and
   tunes each decoder to the centre it measured, to the nearest 500 Hz, wherever that is.
2. **Track.** Per carrier, a loop removes what is left, up to ±2.25 kHz.
3. **Correct.** The network broadcasts its main carrier's number. The difference between that
   and the tuned frequency is the receiver's true error, stored per device serial number,
   so the next start is right first time. It is believed only if the symbol clock is off by the same
   share, because the cell's other carriers name the main one too, and the next channel is only 64 ppm away.

### 6.3 Acquisition time

Each carrier sends a synchronisation burst at least once per multiframe, in frame 18, so
1.1 s of signal is enough to identify every carrier in the capture *in parallel*. A 5 MHz
band takes three tuning steps at 2.4 Msps, around four seconds.

## 7. Voice

A traffic slot carries 432 coded bits, holding two 30 ms frames of 137 bits each. `voice::channel` undoes the channel coding,
written from clause 5 of EN 300 395-2. In noise it saves at least as many slots as ETSI's own decoder for this step.
`voice::slots` deals with half-stolen slots and conceals short gaps. `audio::speech` cleans the result up, by default.

Turning the 137 bits into sound is the work of a **separate program**. It can only be built from ETSI's C code: the standard's text
refers to it. That code carries no licence, and the document forbids reproduction without permission. ETSI's present rules license
software in its standards to those who implement them, but only since 2011, and only for compliant implementations, which the AGPL
cannot promise. So neither the code nor a port of it is here. `tools/speech/build.sh` downloads it from ETSI on the user's machine,
checks its sum, joins it with our `decoder.c` and compiles it. With ETSI's written permission this could change.

`voice::program` starts one copy for each call, because the decoder remembers what was said. Each frame goes through a pipe and comes back
as sound. The program gets nothing of our environment, has two seconds to answer, and may be missing, wrong or die: then
calls are shown and not played, the user is told once, and it is looked for again every ten seconds. Tests and the demo use a
made-up decoder that gives tones, `tests/support/tones.rs`.

`voice::install` runs the same script from the app when the user presses **Install**. The app carries the script and `decoder.c`, both ours, and
nothing of ETSI's. Flipper's image has `bash`, `curl`, `unzip` and a compiler. The script runs without the bundle's library paths, for at most 15 minutes, and
ends with the app.

## 8. User interface

The panel gives about 117 usable rows between the status bar and the soft keys, so each page
does one thing.

| Page | Shows |
|---|---|
| Carriers | Found carriers with strength, network and quality. The home page |
| Cell | Everything known about one cell, and its neighbours |
| Live | The four slots of the current carrier: idle, control, or who is talking to which group. PTT holds the current group |
| Log | Calls, messages and registrations as they happen |
| Spectrum | The capture with found carriers marked, for aiming an antenna and setting gain |
| Settings | Receiver, gain, band, squelch, recording, volume |

Every page is a *view model*, plain Rust that takes keys and events and returns rows, tested
without any graphics; a thin Slint layer then draws it. Flipper's own code uses the same
split. Panel rules that fail silently (only token greys, 16 px fonts, ASCII only) are
asserted on rendered frames.

## 9. Testing

All tests are in `tests/`. There is no way to test against live networks automatically, and
recordings of real ones hold other people's communications, so they are never committed.

| Level | Method |
|---|---|
| Ported modules | Their tests and golden vectors came with them |
| Message parsers | Vectors worked out by hand from the standard. The old parsers serve as a comparison: every difference is explained |
| Receiver | A synthetic network and channel model (noise, frequency and timing error, fading, adjacent carriers), compared with the theoretical error-rate curve and with the existing receiver on the same samples |
| App | Scripted `SdrSource`: gaps, unplugging, slow consumers, and the existing simulated cell with several carriers |
| UI | View models as data, then rendered frames compared with approved images |
| Hardware | By a person, on real devices. Not done yet |

osmo-tetra was considered as an independent check and rejected: `lower_mac` is derived from it, so
agreement would prove little.

Real captures for local work go in `captures/`, which is ignored by git.

## 10. Packaging

`tools/bundle` checks out `flipctl-apps` at the pinned revision, places this package under
its `apps/`, and runs Flipper's own bundler, so the result matches first-party apps. The
bundle carries `librtlsdr`, `libairspy`, SoapySDR with its HackRF module, and libusb, pinned by hash
in `deb.lock`, from the same Debian release as the device.

## 11. State

| Part | State |
|---|---|
| Receivers, signal chain, messages, call following, speech, panel app | Written, and tested with synthetic signals and simulated receivers |
| Tests with real receivers and on a Flipper One: speed, sound, USB, every key | **Blocked until there is a physical Flipper One**, expected in July 2027 |
| First release | After those tests, and once the questions in sections 5.3 and 7 are settled |

## 12. Risks

| Risk | Likelihood | Answer |
|---|---|---|
| ETSI moves or changes the archive with its source | medium | `tools/speech/build.sh` checks its sum and takes a copy with `--source` |
| The Flipper module has a driver none of the backends can reach | medium | Another `SdrSource`, or a SoapySDR module for it. Nothing above `sdr/` changes |
| flipctl's framework changes; it is young and moving daily | high | Pinned revision, moved on purpose. All use of it is inside `ui/` and `sdr/claim.rs` |
| No device until mid-2027 | high | FlopaLab, a community emulator, shows that a bundle starts. A stand-in board could show USB, sound and speed |
| Most real networks are encrypted, so users hear nothing | high | Say so in the interface and the docs. Signalling is still informative on many of them |
| CPU cost at 10 Msps | medium | Default to low rates; measure on the device before optimising |
| SDRplay's service conflicts with flipctl's device handling | medium | To be tested first |

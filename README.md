# TETRA Decoder for the Flipper One

A receive-only [TETRA](https://en.wikipedia.org/wiki/Terrestrial_Trunked_Radio) decoder for the Flipper One.
Plug a software-defined radio into its USB-A port, and the app finds TETRA carriers, identifies the networks,
follows calls and messages, and plays speech that is not encrypted.

| | |
|---|---|
| ![Live page: four timeslots and the call being heard](docs/images/live_named.png) | ![List of carriers with network and signal strength](docs/images/carriers_some.png) |
| ![Spectrum with four carriers](docs/images/spectrum.png) | ![Log of calls, one of them encrypted](docs/images/log_calls.png) |

*Drawn by the app at the size of the Flipper One's screen, three times enlarged. The networks, groups and calls are made up.*

> [!IMPORTANT]
> **The project is blocked until we have a physical Flipper One to test on.** The device is not on sale yet, and we expect ours in July 2027.
>
> The app is written, but it has only been tested with made-up signals. It has never met a real receiver, a real network or a real
> Flipper One, so expect problems. There is no release to download until those tests are done. You can
> [try it without the device](#without-a-flipper-one).

## What it does

- Scans a band and lists each cell: country, network, colour code, location area, main carrier, signal strength
- Follows several carriers of a network at once: group and individual calls, who is talking, status and text messages
- Plays unencrypted speech, and records it if you switch that on. This needs a [speech decoder](#add-the-speech-decoder) that the app installs when you ask it to
- Runs on the Flipper One's own screen and buttons, or without a screen as `tetra-cli`

The [user guide](docs/user-guide.md) explains every page.

**It does not decrypt anything, and it never transmits.** Encrypted calls are labelled, with the kind of encryption if the network tells it, and
muted unless you ask to hear the noise. Most
public-safety networks are encrypted, so a decoder that works perfectly will often be silent.

## Receivers

| Receiver | Support |
|---|---|
| RTL-SDR, including Blog V3 and V4 | Built in |
| Airspy R2 and Mini | Built in |
| HackRF One | Through SoapySDR, receiving only |
| SDRplay RSP | Built in, but you install SDRplay's own driver yourself: its licence does not let us ship it |
| LimeSDR, bladeRF and others | Should work if a SoapySDR driver exists for them |
| Flipper's SDR module | Unknown. Flipper has not published which chip it uses |

The Airspy HF+ cannot work, because it does not cover the TETRA bands. Neither can the radio built into the Flipper
One, which cannot tune that low.

## Compile

You need a 64-bit x86 Linux PC with `git`, `curl`, Python 3.11 or newer, and Rust from [rustup.rs](https://rustup.rs).
The right Rust version installs itself on the first build.

```bash
git clone https://github.com/Kryptoxic/flipperone-tetra-decoder.git
```

```bash
cd flipperone-tetra-decoder
```

An app for the Flipper One is one AppImage file for arm64. With Docker running, this builds it:

```bash
tools/bundle/build.sh
```

Without Docker, install the cross compiler first (Debian and Ubuntu):

```bash
sudo apt install gcc-aarch64-linux-gnu libc6-dev-arm64-cross desktop-file-utils file squashfs-tools
```

```bash
rustup target add aarch64-unknown-linux-gnu
```

```bash
tools/bundle/build.sh --native
```

Either way the result is `target/bundle/tetra-aarch64.fap.AppImage`. The first build takes several minutes.

## Load it onto a Flipper One

*These steps have not been tried on a real device yet.*

There is nothing to flash. An app is a file in the `Apps` folder, and the device finds it by itself. The same steps
work for a [board running Flipper OS](#on-a-board-with-flipper-os).

1. Connect the device to your network and find its IP address. Put it in place of `192.168.1.50` below.
2. Create the folder. The user on Flipper's current images is `user`, with the password `user`. Change it with
   `passwd` if others can reach the device.

   ```bash
   ssh user@192.168.1.50 'mkdir -p ~/Apps/SDR'
   ```

3. Copy the app:

   ```bash
   scp target/bundle/tetra-aarch64.fap.AppImage user@192.168.1.50:Apps/SDR/
   ```

4. Make it executable:

   ```bash
   ssh user@192.168.1.50 'chmod +x ~/Apps/SDR/tetra-aarch64.fap.AppImage'
   ```

5. Plug in your receiver, then open **Apps → SDR → TETRA Decoder** on the device.

To update, copy the new file over the old one. To uninstall, delete it.

## Add the speech decoder

Without this step the app shows every call and plays none. You need to do it once.

**In the app:** connect the Flipper One to the internet. When the app says *No speech decoder*, press **Install**. That is all. You also find it
under **More → Speech decoder** while there is none. What follows is for `tetra-cli`, and for doing it by hand.

TETRA's speech decoder is source code of ETSI, the European standards body. We may not pass it on, so it is neither in this
repository nor in the app. A script of ours downloads it from ETSI, checks it and compiles it. Use the result yourself, and do not
pass it on.

**On the Flipper One, from a shell.** Flipper's image has the compiler and the other tools already:

```bash
scp -r tools/speech user@192.168.1.50:
```

```bash
ssh user@192.168.1.50 speech/build.sh
```

**For a Flipper One without internet**, on your PC, with `gcc-aarch64-linux-gnu`, `libc6-dev-arm64-cross`, `curl` and `unzip` installed:

```bash
tools/speech/build.sh --arm64 target/tetra-speech
```

```bash
ssh user@192.168.1.50 'mkdir -p ~/.local/share/tetra-app'
```

```bash
scp target/tetra-speech user@192.168.1.50:.local/share/tetra-app/
```

```bash
ssh user@192.168.1.50 '~/.local/share/tetra-app/tetra-speech --self-test'
```

The last command should answer `the speech decoder works`.

**For `tetra-cli` on your PC**, with `gcc`, `libc6-dev`, `curl` and `unzip` installed, this builds and installs it:

```bash
tools/speech/build.sh
```

To keep the program elsewhere, name its file in the environment variable `TETRA_SPEECH`. The demo below does not need it.

## Without a Flipper One

Flipper has not released the device, and offers no emulator of its own. These are the ways to run the app until then:

| | Runs | Receives radio signals |
|---|---|---|
| [Window on your PC](#in-a-window-on-your-pc) | The app, built for your PC | No, it shows a made-up network |
| [Emulator in the browser](#in-the-browser-emulator) | The real AppImage | No |
| [Board with Flipper OS](#on-a-board-with-flipper-os) | The real AppImage, on the Flipper One's processor | Expected to, not tried yet |

### In a window on your PC

```bash
cargo run --bin tetra-app -- --demo
```

This needs a Linux desktop that uses Wayland. The window is as small as the real screen, 256 x 144 pixels.
Press X to scan, B to accept the notice, and Return to listen to the first carrier. The calls you hear are tones. The demo is only in development builds, and
without `-- --demo` the app looks for a receiver on the USB port.

| Flipper One | PC keyboard |
|---|---|
| D-pad and OK | Arrow keys and Return |
| Back | Backspace |
| The five buttons under the screen, left to right | Z X C V B |
| Push-to-talk | A |

### In the browser emulator

[FlopaLab](https://aifadetri.github.io/FlopaLab/launch.html) is a community project, not made by Flipper or by us. It
starts Linux for arm64 with Flipper's interface inside a browser tab, with nothing to install.

1. Open it and choose **Launch Flipper One**. Wait until it says *Linux running*, which takes a minute or two.
2. Under **Test an app**, choose `target/bundle/tetra-aarch64.fap.AppImage`. The app starts by itself.

It offers no way to connect a USB receiver, and it imitates the processor in software, so it is slow. Use it to see that the app
starts and how it looks, not to judge decoding.

### On a board with Flipper OS

The closest thing to the real device. Flipper OS runs on boards you can buy with the same processor, the Rockchip
RK3576. Flipper recommends the **Armsom Sige5**, also sold as the Banana Pi BPI-M5 Pro.

1. Install Flipper OS on the board, following
   [Flipper's guide](https://docs.flipper.net/one/cpu-software/how-to-install-linux-image) and its
   [list of boards](https://docs.flipper.net/one/cpu-software/supported-boards).
2. Load the app as [described above](#load-it-onto-a-flipper-one). Flipper's own `deploy.sh` does not work here,
   because it refuses anything that is not a Flipper One.
3. Open `http://192.168.1.50:8899` in a browser, with your board's address. It shows the Flipper One's screen and
   buttons. Start the app from there.
4. Plug the receiver into a USB port of the board.

## Record samples on a Linux PC

*Not tried with a real receiver yet. Only what a simulated one shows is tested.*

Install the driver for your receiver, on Debian or Ubuntu `librtlsdr2` or `librtlsdr0`, `libairspy0`, or
`libsoapysdr0.8` with `soapysdr0.8-module-hackrf` for a HackRF. For an SDRplay RSP run `tools/sdrplay/install.sh`: it
downloads SDRplay's own installer, which shows you their licence. Then:

```bash
cargo run --release --bin tetra-cli --no-default-features --features sdrplay -- devices
```

```bash
mkdir -p captures
```

```bash
cargo run --release --bin tetra-cli --no-default-features --features sdrplay -- record --freq 392.5 --seconds 10 captures/test.cs16
```

A second file, `test.cs16.toml`, says at which rate and frequency it was recorded and where samples are missing. For a receiver on
the network add `--source rtl_tcp://host:port` or `--source sdr://host:port`.

A recording can hold other people's communications. Keep it to yourself, and look up what your country allows.

Without a receiver you can make a synthetic recording of three made-up TETRA cells, in the same directory. It writes a file and nothing
else:

```bash
cargo run --release --no-default-features --example iqgen -- --out captures/cells.cs16 --carrier 100000 --carrier=-250000 --carrier 412500:-10
```

### Look at a recording

`scan` lists the networks in a recording, or in a whole band if you leave `--source` out and a receiver is plugged in:

```bash
cargo run --release --bin tetra-cli --no-default-features --features sdrplay -- scan --band 390-395 --source captures/cells.cs16
```

`decode` tells what happens in a recording: calls, who is talking, and that messages were sent. The three cells above only broadcast, so make a
recording in which there is a call:

```bash
cargo run --release --no-default-features --example iqgen -- --story talkers --out captures/talkers.cs16
```

```bash
cargo run --release --bin tetra-cli --no-default-features --features sdrplay -- decode captures/talkers.cs16
```

```
00:00:01  390.2125 s3  CALL   group 4711  from 1234567  speech clear  id 212
00:00:02  390.2125 s3  TALK   group 4711  from 1234570
00:00:05  390.2125 s3  END    group 4711  4 s  (released)
```

What messages say is left out unless you add `--content`. `--json` prints one JSON object per line, and `--blocks` lists every received block
instead.

To save every clear call as a WAV file with a description beside it, install the [speech decoder](#add-the-speech-decoder), build with the feature `voice` and name a directory:

```bash
cargo run --release --bin tetra-cli --no-default-features --features voice,sdrplay -- decode captures/talkers.cs16 --wav captures/calls
```

The speech is cleaned up: less buzz, even loudness. With `--raw` the files hold exactly what was decoded.

The call of this recording is noise, because the made-up radios send random speech frames.

### Listen to a network

With a receiver plugged in, `listen` looks for a network and tells the same things as they happen, until you press Ctrl+C.
Give its country and network code. This has not been tried with a real receiver yet:

```bash
cargo run --release --bin tetra-cli --no-default-features --features voice,sdrplay -- listen --cell 901/9999 --band 380-400 --play
```

`--play` plays clear calls, one at a time, through PulseAudio or PipeWire. `--record DIR` saves what is heard. `--encrypted` also plays encrypted calls.
They are not decrypted, so that is only noise, and they are never saved.

## Working on it

The code is in `src/`, all tests are in `tests/`, and each tool has a directory in `tools/`. This formats, lints and tests everything:

```bash
tools/check/run.sh
```

| Document | Contents |
|---|---|
| [`docs/user-guide.md`](docs/user-guide.md) | How to use the app |
| [`docs/PLAN.md`](docs/PLAN.md) | The design and the reasons behind it |

## Before you listen

In many countries it is restricted or illegal to receive radio traffic that is not addressed to you, even when it is
not encrypted. Use this only on networks you are authorised to monitor, and check the law where you are. The app
does not save messages or audio unless you turn that on.

## Licence

[AGPL-3.0-or-later](LICENSE).

This is an independent project, not made or endorsed by Flipper Devices.

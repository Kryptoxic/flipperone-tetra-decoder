# User guide

For the app on the Flipper One's own screen. How to build it and load it is in the [README](../README.md).

*The app has only met made-up signals so far, and has not run on a Flipper One. The pictures show made-up networks, drawn at
the size of the real screen.*

## Before you start

Receiving TETRA traffic that is not meant for you is restricted or forbidden in many countries, even when it is not
encrypted. Use this app only for networks you are allowed to monitor. It asks you to accept this before the
first scan, and shows it again under **More → About**.

## What it does, and what it does not

It finds TETRA networks, shows who calls whom, and plays calls that are not encrypted. It only receives. It does not
decrypt anything.

**Expect silence.** Most TETRA networks are encrypted, those of the police and rescue services nearly always. You then see that something is
going on, but you cannot understand it. See [encryption](#encryption).

## The buttons

| Button | Does |
|---|---|
| The five under the screen | What the line above them says |
| Up, Down | Move the cursor, or scroll. On the Live page, go to another carrier in reach |
| Left, Right | Change a value. On the Live page, go to another timeslot |
| OK | Open what the cursor is on |
| Back | One step back. On the first page the app goes to the background and **keeps running**, sound included |
| Talk key (PTT) | While it is held down, the group you hear keeps its place. Nothing is ever sent |

Only **Close** on the first page ends the app.

## 1. Connect a receiver

Plug an SDR into the USB port. The radio inside the Flipper One cannot receive TETRA. RTL-SDR, Airspy, HackRF and SDRplay
receivers are recognised by themselves.

| The app says | What to do |
|---|---|
| Plug in an SDR | Plug one in. If yours is not recognised, **Choose** lists everything on the USB port |
| SDR in use | Close that app, then **Retry** |
| SDR not suitable | Use another one. An Airspy HF+ for example does not reach the TETRA bands |
| SDRplay driver missing | See [SDRplay](#sdrplay) |
| SDR unplugged | Plug it in again. The app goes on where it was |
| SDR not working | Unplug it and plug it in again. **Details** says what the driver reported |

To hear speech you also need the [speech decoder](#speech-decoder). Without it you see the calls, and nothing is played.

An antenna for about 400 MHz, outside or at a window, helps more than any setting.

## 2. Scan

Press **Scan**. The app goes through the bands that are switched on and lists what it finds. The bar shows how far a signal is above the
noise.

![A list of four carriers with their networks and signal strengths](images/carriers_some.png)

The number after the frequency is the network: country code, then network code. `ENC` means the network says it is
encrypted.

**Bands** chooses where to look. 380–400, 410–430 and 450–470 MHz are switched on at first. If nothing is found, try the
others, or look at the [spectrum](#spectrum).

## 3. Listen

OK on a carrier follows its calls.

![A call of the group Main gate is being heard, and below it the four timeslots](images/live_named.png)

The large name or number is the group you hear, and below it is who talks. The boxes are the four timeslots of the carrier. The black one is
the call you hear. `control` is where the network sends its signalling, `-` is free, and an empty one is not known yet. `ENC`
is an encrypted call, see [encryption](#encryption). OK on a timeslot says more about it.

One call is played at a time. **Hold** gives the group you hear priority over all others until you press **Let go**. **Skip** ignores a group from now
on. Under **More → Settings → Groups** you can undo that, and give groups names.

When everything is encrypted, the page says so:

![The Live page with the word: encrypted](images/live_encrypted.png)

**Info** on the first page shows what is known about a cell, and **Details** there shows all of it. **More → Tune** goes to a frequency you type.

![What is known about a cell: network, frequency, signal, encryption](images/cell_heard.png)

## Calls on other frequencies

A network announces its calls on one carrier, the control channel, and may send them to another. The app keeps receiving the control channel and
decodes the other carrier at the same time, as long as both fit in the bandwidth. Nothing has to be retuned, and nothing is missed.

| The other carrier is | What happens |
|---|---|
| Within the bandwidth | You hear the call. The control channel is received all the time. If it helps, the receiver moves its centre so that both fit |
| Too far away | That depends on **More → Settings → Chase calls** |

| Chase calls | Too far away means |
|---|---|
| off | The call is listed as "Out of range" and not heard. This is how it starts |
| held | For the group you hold, the receiver goes there, plays the call, and comes back when it ends |
| any | It does so for every clear call, if there is none to hear where it is. While you hold a group, only for that one |

It never goes after an encrypted call unless you hold its group and play encrypted calls. If the network is not received there, it is back within
about five seconds, and does not try that call again.

While it is away it hears nothing of the control channel, so other calls that begin then are missed. It also misses up to a second at the beginning
of the call. A wider [bandwidth](#spectrum) is better if the receiver has it.

## Encryption

| The app shows | Meaning |
|---|---|
| `TEA1` to `TEA7` | The network encrypts what is sent over the air, with this algorithm |
| `class 2`, `class 3` | It does so with keys that stay the same for long, or with keys that change by themselves |
| `ENC`, "type not sent" | It is encrypted, and nobody has said with what |
| `E2E`, "end-to-end" | The radios encrypt the speech themselves. You still see who calls whom |
| `?`, "maybe encrypted" | Not known yet. It usually takes less than a second |

Encrypted speech does not tell its algorithm. A network names it only when a radio registers without encryption, so it may take a
while or never happen. The class comes from the broadcast of the cell. **Info** shows what is known.

**Play** on the Live page lets you hear encrypted calls, and **Stop** ends that. It is the same as **More → Settings → Play encrypted**. Nothing is
decrypted: you hear garbled noise. Turn the volume down first. Clear calls go first, and encrypted ones are never recorded.

![An encrypted call is being played as noise](images/live_noise.png)

## Log

The newest is on top. OK opens an entry. **Filter** shows only calls, messages or registrations. **Export** writes the log to a file.

![The log with three calls and an encrypted one](images/log_calls.png)

What messages say is neither shown nor kept unless you switch on **Keep messages**.

## Spectrum

What is on the air around the frequency you are at. Left and Right move the line, **Zoom** shows a part of it larger, **Width** changes how much is received ([bandwidth](#bandwidth)), and OK listens where the line is.
A TETRA carrier is a flat-topped hill 25 kHz wide. Small marks at the top show carriers that were found.

![A spectrum with four carriers](images/spectrum.png)

### Bandwidth

How much of the band is received at once. Press **Width** on the spectrum, or go to **More → Receiver → Bandwidth**.

![The rates of a receiver, up to 10 MSPS](images/bandwidth.png)

The list has the sample rates of your receiver, up to 10 MSPS (million samples per second). About four fifths of that can be used:
8 MHz with 10 MSPS. An Airspy R2 or a HackRF goes to 10. An RTL-SDR offers
up to 3.2, but tends to lose samples above 2.4.

- **Wider** finds networks in fewer steps and follows calls on carriers that are further apart.
- **Narrower** needs less power and less of the processor, and strong signals next door disturb less.

**Automatic** is right for most uses. The choice is kept for each receiver. Changing it interrupts what you hear for a moment. If samples are lost
(**More → Receiver → Details**), choose less. What the Flipper One can keep up with has not been measured yet.

Raise the gain until the hills stop growing out of the noise. If new hills appear that were not there before, it is too much.

## Settings

Under **More → Settings**, or **More → Receiver** for what belongs to the receiver. The line at the top explains the one the
cursor is on.

- **Record calls** and **Keep messages** are off, and ask before they go on. Recordings hold other people's
  conversations: keep them to yourself.
- **Speech clean-up** takes away some of the buzz of TETRA speech. Recordings are made the same way.
- **Sleep after**: when the app has been in the background without any sound for this long, it switches the receiver off to save power. It
  goes on when you open the app again.
- **Antenna power** puts a voltage on the antenna socket. Switch it on only if there is an amplifier at your
  antenna that needs it. It can destroy other things.
- **Frequency error** can stay at 0. Networks tell the app how far off the receiver is.
- **Network SDR** takes the address of an `rtl_tcp` server, in place of a receiver on USB.

## Files

| | Where |
|---|---|
| Recorded calls | `Recordings/TETRA` in your home folder: one WAV file per call, and a JSON file that describes it |
| Exported logs | `.local/share/tetra-app/exports`, one JSON object per line |
| Settings | `.local/share/tetra-app` |
| Speech decoder | `.local/share/tetra-app/tetra-speech` |

## Speech decoder

The app cannot play calls until you install a speech decoder. It may not be part of the app, because it is source code of ETSI, the European
standards body.

1. Connect the Flipper One to the internet.
2. When the app says **No speech decoder**, press **Install**. Later you find it under **More → Speech decoder**.

![The app offers to install the speech decoder](images/no_speech.png)

The app downloads the code from ETSI, checks it and builds it. That may take some minutes. The page shows what is being done and for how long, and you can use the app meanwhile. If it does not work, the page says why, and you can press **Retry**.
The result is for your own use: do not pass it on. The [README](../README.md#add-the-speech-decoder) says how to do it without internet, or by hand.

## SDRplay

Its driver may not be part of this app, because SDRplay's licence does not allow it. You install it yourself, on the Flipper One: copy `tools/sdrplay/install.sh` from the
app's source code there and run it in a shell. It downloads SDRplay's own installer, which shows you their licence.
Then choose **Refresh**.

## When it does not work

| | |
|---|---|
| Nothing found | Another band, a better antenna, more gain. Not every place has a TETRA network |
| Calls, but no sound | Encrypted (`ENC`, `TEA2`, `E2E`), muted, a skipped group, or the volume. The Live page says why |
| Choppy speech | The signal is weak. See **Blocks good** under **Info**, **Details** |
| "No speech decoder" | Press **Install**. See [speech decoder](#speech-decoder) |
| "Not installed" | The page gives the reason. Usually there is no internet connection |

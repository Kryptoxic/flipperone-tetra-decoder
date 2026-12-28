# Notices

TETRA Decoder for the Flipper One is licensed under the GNU Affero General Public License, version 3 or
any later version. The text is in [`LICENSE`](LICENSE). SPDX: `AGPL-3.0-or-later`.

Parts of it come from other projects. Their notices follow and must stay in every copy and in every derived work.

## 1. Rust TETRA Decoder: AGPL-3.0-or-later

| | |
|---|---|
| Source | <https://github.com/Kryptoxic/Rust-TETRA-Decoder>, commit `12780f6` |
| Copyright | (C) 2026 the Rust TETRA Decoder contributors |

Modules are ported from it. Each ported file names its origin at the top. Notices 2 and 3 reach this project through it.

## 2. osmo-tetra: AGPL-3.0-or-later

| | |
|---|---|
| Source | <https://github.com/osmocom/osmo-tetra> |
| Copyright | (C) 2011 Harald Welte, (C) 2011 Holger Hans Peter Freyther, (C) 2011 Sylvain Munaut |

The lower MAC in `src/lower_mac` derives from its `src/lower_mac` and `src/phy`, except `downlink.rs` and `settled.rs`,
which are new. `src/phy/burst.rs` and `src/phy/sync.rs` cite osmo-tetra as a cross-check and contain nothing from it.
The duplex spacing table in `src/phy/frequency.rs` came from it (`tetra_common.c`) and was replaced by one written
from ETSI TS 100 392-15.

## 3. TetraEar: MIT

| | |
|---|---|
| Source | <https://github.com/syrex1013/TetraEar> |
| Copyright | the TetraEar authors |

The Python project that Rust TETRA Decoder started from. Its README declares the MIT licence. In December 2026 its
repository contained no licence file, so there is no more exact copyright line to repeat. The text of the licence is below.

## 4. flipctl: MIT

| | |
|---|---|
| Source | <https://github.com/flipperdevices/flipctl>, commit `82f988e` |
| Copyright | (c) 2026 Flipper FZCO |

`src/ui/slint/app.slint` and `src/ui/pages.rs` are modified copies of its pages and shell, and of the code its `main!` macro
generates. The panel app also links flipctl's framework, its fonts and Slint. Slint is used under GPL-3.0-only, so
a binary with the panel app in it has to respect that licence as well.

## 5. ETSI's speech decoder: not included

TETRA's speech decoder is defined by C source code that comes with ETSI EN 300 395-2, whose copyright is held by ETSI. Nothing of it is in this
repository or in the AppImage. `tools/speech/build.sh` downloads it from ETSI on the user's machine and compiles it there, by hand or when the user presses **Install** in the app, together with
`tools/speech/decoder.c`, which is ours. The app runs the result as a separate program. **Do not pass that program on**: nothing
here grants rights in ETSI's work. The channel coding of speech in `src/voice/channel.rs` is written from the text of the standard.

## 6. Debian packages in the bundle

The AppImage carries these packages from Debian 13, unchanged, as `deb.lock` pins them. They are not in this repository.
The complete copyright file of each is in the bundle under `usr/share/doc/<package>/`.

| Package | Is | Licence of the library | Source |
|---|---|---|---|
| `librtlsdr0` 2.0.2-2+b1 | Driver for RTL-SDR, (C) 2012–2023 Osmocom rtl-sdr project | GPL-2.0-or-later | <https://tracker.debian.org/pkg/rtl-sdr> |
| `libairspy0` 1.0.10-3+b3 | Driver for Airspy, (C) 2012 Jared Boone, 2013 Michael Ossmann, 2013–2021 Benjamin Vernoux, 2014 Youssef Touil | "AirSpy-BSD", three clauses; parts MIT | <https://tracker.debian.org/pkg/airspyone-host> |
| `libsoapysdr0.8` 0.8.1-5+b2 | Common interface to receivers, (C) 2014–2021 Josh Blum and others | BSL-1.0 | <https://tracker.debian.org/pkg/soapysdr> |
| `soapysdr0.8-module-hackrf` 0.3.4-2 | Connects HackRF to it, (C) 2015–2017 Josh Blum, Wei Jiang, Kevin Mehall | MIT | <https://tracker.debian.org/pkg/soapyhackrf> |
| `libhackrf0` 2024.02.1-3 | Driver for HackRF, (C) 2012–2023 Michael Ossmann, Jared Boone, Benjamin Vernoux | GPL-2.0-or-later, as Debian states it | <https://tracker.debian.org/pkg/hackrf> |
| `libusb-1.0-0` 1.0.28-1 | USB access, (C) 2001–2024 Johannes Erdfelt, Daniel Drake, Nathan Hjelm and others | LGPL-2.1-or-later | <https://tracker.debian.org/pkg/libusb-1.0> |

Whoever passes the AppImage on has to offer the source of the GPL and LGPL ones as well. The exact source packages are at
<https://snapshot.debian.org>.

## The MIT licence, for notices 3 and 4

```
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

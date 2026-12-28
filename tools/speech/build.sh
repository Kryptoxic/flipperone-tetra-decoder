#!/usr/bin/env bash
# Build the speech decoder, without which the app shows calls but is silent.
#
#   tools/speech/build.sh               for this machine, and install it for this user. Works on a Flipper One too
#   tools/speech/build.sh --arm64 FILE  for a Flipper One, on any Linux machine. Copy FILE to the device
#   tools/speech/build.sh --source ZIP  with ETSI's archive that you have already. Goes with both
#
# It needs decoder.c beside it, and nothing else of this repository. The app does the same under "Install".
#
# TETRA's speech decoder is source code of ETSI, the European standards body. We may not pass it on, so it is
# neither in this repository nor in the app. This downloads it from ETSI, joins it with decoder.c and compiles it. ETSI
# keeps its rights: use the result yourself, and do not pass it on.
set -euo pipefail

url=https://www.etsi.org/deliver/etsi_en/300300_300399/30039502/01.03.01_60/en_30039502v010301p0.zip
sha256=1fe18c4773c8ccb52ef23ca5b4a0b0841b38d54ddd5d9c7d86eb8b060f132f39
here=$(cd "$(dirname "$0")" && pwd)

fail() {
    echo "speech: $*" >&2
    exit 1
}

target=
archive=
while [ $# -gt 0 ]; do
    case "$1" in
        --arm64) target=${2:?"--arm64 needs a file to write"}; shift 2 ;;
        --source) archive=${2:?"--source needs a file"}; shift 2 ;;
        -h | --help) sed -n '2,13s/^# \{0,1\}//p' "$0"; exit 0 ;;
        *) fail "unknown option $1" ;;
    esac
done

if [ -n "$target" ] && [ "$(uname -m)" != aarch64 ]; then
    cc=aarch64-linux-gnu-gcc
    package="gcc-aarch64-linux-gnu libc6-dev-arm64-cross"
else
    cc=gcc
    package="gcc libc6-dev"
fi
for tool in curl sha256sum unzip "$cc"; do
    command -v "$tool" >/dev/null ||
        fail "missing $tool. On Debian: sudo apt install curl coreutils unzip $package"
done

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if [ -z "$archive" ]; then
    echo "== downloading the source from ETSI =="
    archive=$work/etsi.zip
    curl --fail --location --silent --show-error --connect-timeout 30 --max-time 300 --output "$archive" "$url" ||
        fail "the download from ETSI has failed. Is there an internet connection?"
fi
echo "== checking $(wc -c <"$archive") bytes =="
echo "$sha256  $archive" | sha256sum --check --quiet ||
    fail "this is not the archive that the script was written for. Nothing was built"

echo "== compiling =="
mkdir "$work/c"
unzip -q -j -LL -C "$archive" 'C-CODE/*' -d "$work/c" || fail "the archive cannot be unpacked"
# "long" had 32 bits in 1995.
sed -i 's/^typedef long \( *Word32;\)/typedef int \1/' "$work/c/source.h"
grep -q '^typedef int  *Word32;' "$work/c/source.h" || fail "source.h is not as expected"
cp "$here/decoder.c" "$work/c/decoder.c"
(
    cd "$work/c"
    objects=()
    for name in decoder sdec_tet sub_sc_d sub_dsp fbas_tet fexp_tet fmat_tet tetra_op; do
        echo "$name.c"
        "$cc" -std=gnu89 -O2 -fwrapv -fno-strict-aliasing -w -c -o "$name.o" "$name.c" || exit 1
        objects+=("$name.o")
    done
    echo "linking"
    # Static, so that it runs whatever is installed, and also from inside the app's bundle.
    "$cc" -static -o "$work/tetra-speech" "${objects[@]}"
) || fail "the compiler has failed"

if [ "$cc" = gcc ]; then
    echo "== testing =="
    "$work/tetra-speech" --self-test || fail "nothing was installed"
fi
if [ -n "$target" ]; then
    install -m 755 "$work/tetra-speech" "$target"
    echo "speech: wrote $target. On the device it belongs in ~/.local/share/tetra-app/tetra-speech"
else
    # Where the app looks. Renamed into place, because the app may be looking right now.
    file=${TETRA_SPEECH:-${XDG_DATA_HOME:-$HOME/.local/share}/tetra-app/tetra-speech}
    { install -D -m 755 "$work/tetra-speech" "$file.new" && mv -f "$file.new" "$file"; } ||
        fail "$file cannot be written"
    echo "speech: installed $file"
fi

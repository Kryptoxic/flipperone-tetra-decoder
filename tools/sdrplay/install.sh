#!/usr/bin/env bash
# Install SDRplay's own software, without which an RSP receiver cannot be used.
#
#   tools/sdrplay/install.sh          download, check, and start SDRplay's installer
#   tools/sdrplay/install.sh --check  say whether it is installed and running
#
# Run it on the machine the receiver is plugged into. It works without the rest of this repository.
#
# SDRplay does not allow others to pass its software on, so it is not in the app. Their installer shows
# their licence and asks whether you accept it. This script does not answer for you. The installer uses
# sudo to put a library and a background service on the system.
set -euo pipefail

version=3.15.2
url=https://www.sdrplay.com/software/SDRplay_RSP_API-Linux-$version.run
sha256=3a97ca764263bbe76fb0f2220e6408942357e8864c19e1408a6d6987af382fe3

fail() {
    echo "sdrplay: $*" >&2
    exit 1
}

check() {
    # ldconfig is not on the path of ordinary users on Debian.
    PATH=$PATH:/usr/sbin:/sbin ldconfig -p | grep -q libsdrplay_api ||
        fail "the library is not installed"
    echo "library: installed"
    pgrep -f sdrplay_apiService >/dev/null || fail "the service is not running. Try: sudo systemctl start sdrplay"
    echo "service: running"
    if command -v tetra-cli >/dev/null; then
        tetra-cli devices
    fi
}

case "${1:-}" in
    "") ;;
    --check) check; exit 0 ;;
    -h | --help) sed -n '2,11s/^# \{0,1\}//p' "$0"; exit 0 ;;
    *) fail "unknown option $1" ;;
esac

[ "$(uname -s)" = Linux ] || fail "this is for Linux. Other systems: https://www.sdrplay.com/api"
case "$(uname -m)" in
    aarch64 | arm64 | x86_64 | armv7l) ;;
    *) fail "SDRplay has no software for $(uname -m)" ;;
esac
for tool in curl sha256sum sudo file more; do
    command -v "$tool" >/dev/null || fail "missing $tool. On Debian: apt-get install curl coreutils sudo file util-linux"
done
[ -t 0 ] || fail "the installer asks questions. Run this in a terminal"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
echo "== downloading SDRplay API $version =="
curl --fail --location --silent --show-error --output "$work/sdrplay.run" "$url"
echo "$sha256  $work/sdrplay.run" | sha256sum --check --quiet ||
    fail "the download is not the file this script was written for. Nothing was installed"

echo "== starting SDRplay's installer =="
sh "$work/sdrplay.run"

echo "== checking =="
check

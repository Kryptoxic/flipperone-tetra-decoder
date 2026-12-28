#!/usr/bin/env bash
# Build the AppImage for the Flipper One with Flipper's own bundler.
#
#   tools/bundle/build.sh            in containers, needs a running Docker daemon
#   tools/bundle/build.sh --native   with this machine's tools, says which are missing
#
# The result is target/bundle/tetra-aarch64.fap.AppImage.
#
# The bundler lives in flipctl-apps and builds apps inside its own tree. So that tree is fetched
# at the revision in upstream.lock, and our files are copied to apps/tetra in it. The bundler takes
# the time stamps and the version in the bundle from the last commit of the tree it runs in.
# That commit has to be ours: the copy is committed there, on this machine only, with the date
# and the name of our commit.
set -euo pipefail
cd "$(dirname "$0")/../.."

native=()
case "${1:-}" in
    "") ;;
    --native) native=(--native) ;;
    -h | --help) sed -n '2,7s/^# \{0,1\}//p' "$0"; exit 0 ;;
    *) echo "bundle: unknown option $1" >&2; exit 2 ;;
esac

if [ ${#native[@]} -gt 0 ]; then
    # The bundler checks for the rest. It asks for this one only after the build.
    command -v unsquashfs >/dev/null || {
        echo "bundle: missing unsquashfs. On Debian: apt-get install squashfs-tools" >&2
        exit 1
    }
elif ! docker info >/dev/null 2>&1; then
    echo "bundle: Docker is not running. Start it, or use --native" >&2
    exit 1
fi

url=https://github.com/flipperdevices/flipctl-apps
rev=$(sed -e 's/#.*//' -e '/^[[:space:]]*$/d' tools/bundle/upstream.lock)
upstream=$PWD/target/bundle/upstream
result=target/bundle/tetra-aarch64.fap.AppImage

date=$(git log -1 --format=%ct)
version=tetra-$(git describe --always --dirty --exclude '*')

# Nothing of the user's git configuration may reach the commit made below: it would change the
# bundle, or ask for a signing key.
git_upstream() {
    GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null \
        GIT_AUTHOR_NAME=bundle GIT_AUTHOR_EMAIL=bundle@localhost GIT_AUTHOR_DATE="$date +0000" \
        GIT_COMMITTER_NAME=bundle GIT_COMMITTER_EMAIL=bundle@localhost \
        GIT_COMMITTER_DATE="$date +0000" \
        git -C "$upstream" "$@"
}

echo "== flipctl-apps at ${rev:0:7} =="
if [ ! -d "$upstream/.git" ]; then
    mkdir -p "$upstream"
    git -C "$upstream" init -q
fi
if ! git -C "$upstream" cat-file -e "$rev^{commit}" 2>/dev/null; then
    git -C "$upstream" fetch -q --depth 1 "$url" "$rev"
fi
git_upstream checkout -q --force --detach "$rev"
git_upstream clean -qfdx apps/tetra

echo "== copying $version =="
mkdir -p "$upstream/apps/tetra"
git ls-files -z | tar --null --files-from=- -cf - | tar -xf - -C "$upstream/apps/tetra"
# The compiler is chosen by the directory the bundler works in, not by the app's.
cp rust-toolchain.toml "$upstream/rust-toolchain.toml"
# The bundler packs the licence at the root of its tree as the app's. Flipper's own, for the
# files of theirs in the bundle, is in NOTICE.md.
cp LICENSE "$upstream/LICENSE"
# The packer lowers every file time to the commit's, but keeps older ones. Files are as old as this
# checkout, so make them all new: then every machine packs the same times.
git_upstream add -A --force apps/tetra rust-toolchain.toml LICENSE
git_upstream commit -q --no-verify -m "$version"
git_upstream tag -f -a -m "$version" "$version" >/dev/null
git_upstream ls-files -z | (cd "$upstream" && xargs -0 touch --)

# The compiler writes the paths of source files into the program. With this machine's own ones, every
# directory would give a different bundle, and it would carry the name of the user who built it. So
# give the paths that the container has. When several match, the last one counts.
if [ ${#native[@]} -gt 0 ]; then
    rustup_home=$(cd "$upstream" && rustc --print sysroot)
    paths=(
        "${rustup_home%/toolchains/*}=/usr/local/rustup"
        "${CARGO_HOME:-$HOME/.cargo}=/cargo"
        "$upstream=/src"
        "$upstream/target/cross/apps=/target"
    )
    # Cargo splits this variable at the unit separator, so paths may contain spaces.
    CARGO_ENCODED_RUSTFLAGS=$(printf -- '--remap-path-prefix=%s\x1f' "${paths[@]}")
    export CARGO_ENCODED_RUSTFLAGS=${CARGO_ENCODED_RUSTFLAGS%$'\x1f'}
fi

# It looks for the app below the directory it is started in.
bundler() { (cd "$upstream" && tools/appimage/build.sh "${native[@]}" "$@"); }
bundler apps/tetra

echo "== checking the bundle =="
bundle=$upstream/target/appimage/tetra-aarch64.fap.AppImage
bundler --check "$bundle" >target/bundle/contents.txt || {
    cat target/bundle/contents.txt >&2
    exit 1
}
cp "$bundle" "$result"
echo "contents: target/bundle/contents.txt"
sha256sum "$result"

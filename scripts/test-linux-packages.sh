#!/usr/bin/env bash
# Installs, starts, and removes the .deb or .rpm package in a container:
#
#   scripts/test-linux-packages.sh <image> <folder with the packages> [<arch>]
#   scripts/test-linux-packages.sh debian:stable dist
#
# <image> is a Debian, Ubuntu, Fedora, or openSUSE image. <arch> is x86_64 or
# aarch64; the default is the one of this computer. It needs Docker.
#
# The package manager installs the package with its dependencies and its
# recommended packages, but without xdg-desktop-portal: that one brings
# hundreds of megabytes that this test does not use. DriveCraft must then
# open its window in an X11 session (Xvfb).
set -euo pipefail

if [ "${1:-}" != --in-container ]; then
    image=$1
    dist=$(cd "$2" && pwd)
    script=$(cd "$(dirname "$0")" && pwd)/$(basename "$0")
    arch=${3:-$(uname -m)}
    case "$arch" in
    x86_64) platform=linux/amd64 ;;
    aarch64 | arm64) arch=aarch64 platform=linux/arm64 ;;
    *)
        echo "No package for $arch." >&2
        exit 1
        ;;
    esac
    exec docker run --rm --platform "$platform" \
        -v "$script:/test.sh:ro" -v "$dist:/dist:ro" "$image" \
        bash /test.sh --in-container "$arch"
fi

arch=$2
fail() {
    echo "FAILED: $*" >&2
    exit 1
}
# shellcheck source=/dev/null
. /etc/os-release
echo "== $PRETTY_NAME, $arch"

# The tools of the test, and then the package. The tools that make the caches
# come first: their triggers must see the files of the package.
one_package() {
    local files=(/dist/DriveCraft-*-linux-"$arch"."$1")
    [ ${#files[@]} -eq 1 ] && [ -f "${files[0]}" ] || fail "expected one .$1 file for $arch in the folder"
    echo "${files[0]}"
}
if command -v apt-get >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    package=$(one_package deb)
    IFS=, read -r -a recommended <<<"$(dpkg-deb -f "$package" Recommends | sed 's/, xdg-desktop-portal//; s/ //g')"
    apt-get -qq update
    apt-get -qq install -y --no-install-recommends \
        xvfb x11-utils shared-mime-info desktop-file-utils >/dev/null 2>&1
    apt-get -qq install -y --no-install-recommends "$package" "${recommended[@]}" >/dev/null 2>&1
    remove() { apt-get -qq remove -y drivecraft >/dev/null; }
elif command -v dnf >/dev/null || command -v zypper >/dev/null; then
    package=$(one_package rpm)
    # The graphics drivers have a different name in the other system.
    if command -v dnf >/dev/null; then other=Mesa-dri; else other=mesa-vulkan-drivers; fi
    mapfile -t recommended < <(rpm -qp --recommends "$package" | grep -vx -e xdg-desktop-portal -e "$other")
    tools=(xorg-x11-server-Xvfb xwininfo shared-mime-info desktop-file-utils)
    if command -v dnf >/dev/null; then
        install() { dnf -q -y --setopt=install_weak_deps=False install "$@" >/dev/null 2>&1; }
        remove() { dnf -q -y remove drivecraft >/dev/null 2>&1; }
    else
        zypper -q -n --gpg-auto-import-keys refresh >/dev/null
        install() { zypper -q -n install --no-recommends --allow-unsigned-rpm "$@" >/dev/null; }
        remove() { zypper -q -n remove drivecraft >/dev/null; }
    fi
    install "${tools[@]}"
    install "$package" "${recommended[@]}"
else
    fail "no known package manager"
fi

[ "$(readlink -f "$(command -v drivecraft)")" = /opt/drivecraft/drivecraft ] \
    || fail "drivecraft is not in the PATH"
if ldd /opt/drivecraft/drivecraft | grep "not found"; then
    fail "a library is missing"
fi
/opt/drivecraft/rclone version >/tmp/rclone.txt || fail "rclone does not start"
head -n 1 /tmp/rclone.txt
desktop-file-validate /usr/share/applications/io.github.fballiano.drivecraft.desktop
# The caches: a double-click on a placeholder starts DriveCraft.
grep -q "drivecraft-placeholder=.*io.github.fballiano.drivecraft.desktop" \
    /usr/share/applications/mimeinfo.cache || fail "the desktop file is not in the cache"
grep -q "drivecraft-placeholder:\*\.drivecraft" /usr/share/mime/globs2 \
    || fail "the file type is not in the cache"
echo "The package is installed."

HOME=$(mktemp -d)
XDG_RUNTIME_DIR=$(mktemp -d)
export HOME XDG_RUNTIME_DIR DISPLAY=:99
# -noreset: else Xvfb starts again when its last client closes, and refuses
# connections for a moment.
Xvfb :99 -screen 0 1280x800x24 -noreset >/dev/null 2>&1 &
for _ in $(seq 50); do
    xwininfo -root >/dev/null 2>&1 && break
    sleep 0.2
done
drivecraft >/tmp/drivecraft.log 2>&1 &
pid=$!
window() { xwininfo -root -tree 2>/dev/null | grep '"DriveCraft"' | head -n 1; }
for _ in $(seq 120); do
    [ -n "$(window)" ] && break
    sleep 0.5
done
# A crash of the graphics driver can come after the window opens.
sleep 5
if [ -z "$(window)" ] || ! kill -0 "$pid"; then
    cat /tmp/drivecraft.log
    fail "DriveCraft has no window"
fi
echo "The window is open: $(window)"
kill "$pid"
wait "$pid" || true

remove
for path in /opt/drivecraft /usr/bin/drivecraft \
    /usr/share/applications/io.github.fballiano.drivecraft.desktop; do
    if [ -e "$path" ] || [ -L "$path" ]; then
        fail "$path is there after the removal"
    fi
done
echo "OK: $PRETTY_NAME, $arch"

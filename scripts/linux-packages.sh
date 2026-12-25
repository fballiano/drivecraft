#!/usr/bin/env bash
# Makes the .deb and .rpm packages from the Linux folder of DriveCraft:
#
#   scripts/linux-packages.sh <DriveCraft folder> <arch> <version> <output folder>
#   scripts/linux-packages.sh DriveCraft x86_64 0.32.0 dist
#
# <arch> is x86_64 or aarch64. The folder is the one in the tar.gz, so this
# also works with the tar.gz of a release. It needs nfpm
# (https://nfpm.goreleaser.com), and runs on Linux and macOS.
#
# The names are the ones that ArtCraft Launcher reads:
# DriveCraft-<version>-linux-<arch>.deb and .rpm.
set -euo pipefail

folder=$1
arch=$2
version=$3
root=$(cd "$(dirname "$0")/.." && pwd)
out=$(mkdir -p "$4" && cd "$4" && pwd)

if ! command -v nfpm >/dev/null; then
    echo "nfpm is missing. Install it: https://nfpm.goreleaser.com/docs/install/" >&2
    exit 1
fi
# nfpm uses the names of Go, and writes the names of deb and rpm itself.
case "$arch" in
x86_64) NFPM_ARCH=amd64 ;;
aarch64) NFPM_ARCH=arm64 ;;
*)
    echo "No package for $arch." >&2
    exit 1
    ;;
esac
# A "~" sorts before the release: 0.32.0~dev.1234567 is older than 0.32.0.
# rpm takes no "-" in a version, so each other one becomes a ".".
NFPM_VERSION=${version/-/\~}
NFPM_VERSION=${NFPM_VERSION//-/.}
export NFPM_ARCH NFPM_VERSION

cd "$folder"
for format in deb rpm; do
    nfpm package --config "$root/packaging/linux/nfpm.yaml" --packager "$format" \
        --target "$out/DriveCraft-$version-linux-$arch.$format"
done

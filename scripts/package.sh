#!/usr/bin/env bash
# Assemble the distribution archive for Linux and Windows:
# the binary with the license texts beside it, the layout
# every platform's archive uses (see make-bundle.sh for the
# macOS one). The label names the platform and architecture,
# as in LoopNest-0.3.0-linux-x86_64.tar.gz.
set -euo pipefail

cd "$(dirname "$0")/.."

label=${1:?usage: package.sh <linux-x86_64|windows-x86_64>}

# CI sets LOOPNEST_PROFILE=dist for the shipped artifact;
# local runs keep the faster release profile.
profile=${LOOPNEST_PROFILE:-release}
cargo build --profile "$profile" --locked -p loop-nest

# python3 on Linux, python on the Windows runner.
python=$(command -v python3 || command -v python)

version=$(cargo metadata --no-deps --format-version 1 |
    "$python" -c 'import json, sys
packages = json.load(sys.stdin)["packages"]
print(next(p["version"] for p in packages if p["name"] == "loop-nest"))')

stage="target/bundle/dist"
rm -rf "$stage"
mkdir -p "$stage"
cp LICENSE THIRD-PARTY-NOTICES.md "$stage/"

case "$label" in
linux-*)
    cp "target/$profile/loop-nest" "$stage/"
    archive="target/bundle/LoopNest-$version-$label.tar.gz"
    rm -f "$archive"
    tar -czf "$archive" -C "$stage" loop-nest LICENSE THIRD-PARTY-NOTICES.md
    ;;
windows-*)
    cp "target/$profile/loop-nest.exe" "$stage/"
    archive="target/bundle/LoopNest-$version-$label.zip"
    rm -f "$archive"
    # The archive holds the files at its root, so zip from
    # inside the stage directory.
    (cd "$stage" && "$python" -m zipfile -c "$OLDPWD/$archive" \
        loop-nest.exe LICENSE THIRD-PARTY-NOTICES.md)
    ;;
*)
    echo "unknown label: $label" >&2
    exit 1
    ;;
esac

echo "Archived $archive"

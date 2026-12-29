#!/usr/bin/env bash
# Assemble LoopNest.app from the release binary.
set -euo pipefail

cd "$(dirname "$0")/.."

# CI sets LOOPNEST_PROFILE=dist for the shipped artifact;
# local runs keep the faster release profile.
profile=${LOOPNEST_PROFILE:-release}
cargo build --profile "$profile" -p loop-nest

version=$(cargo metadata --no-deps --format-version 1 |
    python3 -c 'import json, sys
packages = json.load(sys.stdin)["packages"]
print(next(p["version"] for p in packages if p["name"] == "loop-nest"))')

app="target/bundle/LoopNest.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "target/$profile/loop-nest" "$app/Contents/MacOS/loop-nest"
cp crates/loop-nest/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"
sed "s/{{VERSION}}/$version/g" crates/loop-nest/Info.plist >"$app/Contents/Info.plist"

# Ad-hoc signing seals the bundle; distribution signing and
# notarization are separate steps.
if [ "$(uname)" = "Darwin" ]; then
    codesign --force --sign - "$app"

    # The archive is the distribution unit: the app with the
    # license texts beside it, the layout every platform's
    # archive will use.
    stage="target/bundle/dist"
    rm -rf "$stage"
    mkdir -p "$stage"
    ditto "$app" "$stage/LoopNest.app"
    cp LICENSE THIRD-PARTY-NOTICES.md "$stage/"
    archive="target/bundle/LoopNest-$version-${1:-macos-$(uname -m)}.zip"
    rm -f "$archive"
    ditto -c -k --sequesterRsrc "$stage" "$archive"
    echo "Archived $archive"
fi

echo "Built $app (version $version)"

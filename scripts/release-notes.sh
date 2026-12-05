#!/usr/bin/env bash
# Print the CHANGELOG.md section for the given version, without
# its heading. Fails if the section is missing or empty, so a
# release cannot go out without notes.
set -euo pipefail

cd "$(dirname "$0")/.."

version="${1:?usage: release-notes.sh <version>}"

notes=$(awk -v heading="## [$version]" '
    index($0, heading) == 1 { found = 1; next }
    found && /^## \[/ { exit }
    found && !started && /^$/ { next }
    found { started = 1; print }
' CHANGELOG.md)

if ! printf '%s' "$notes" | grep -q '[^[:space:]]'; then
    echo "no changelog section for version $version" >&2
    exit 1
fi

printf '%s\n' "$notes"

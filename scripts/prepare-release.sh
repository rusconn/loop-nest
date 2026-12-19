#!/usr/bin/env bash
# Prepare a release: bump the version, date the CHANGELOG
# section, run the checks, refresh THIRD-PARTY-NOTICES.md,
# commit, and tag. Pushing is left to the user; the script
# ends by printing the push command to run after a look at
# the commit. Safe to re-run after a failure partway: an
# already-bumped version and an already-inserted heading are
# accepted.
set -euo pipefail

cd "$(dirname "$0")/.."

version="${1:?usage: prepare-release.sh <version>}"
if ! printf '%s' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$'; then
    echo "version must look like 1.2.3: $version" >&2
    exit 1
fi

if git rev-parse "v$version" >/dev/null 2>&1; then
    echo "tag v$version already exists" >&2
    exit 1
fi

# The release commit should contain only the release
# preparation, so refuse a dirty tree outside the files this
# script itself touches (which a re-run after a failure has).
dirty=$(git status --porcelain -- . \
    ':(exclude)Cargo.toml' ':(exclude)Cargo.lock' \
    ':(exclude)CHANGELOG.md' \
    ':(exclude)THIRD-PARTY-NOTICES.md')
if [ -n "$dirty" ]; then
    echo "working tree is not clean:" >&2
    printf '%s\n' "$dirty" >&2
    exit 1
fi

# The Unreleased section must have entries, unless the
# heading for this version is already there (a re-run).
if ! grep -q "^## \[$version\]" CHANGELOG.md; then
    unreleased=$(awk '
        /^## \[Unreleased\]/ { found = 1; next }
        found && /^## \[/ { exit }
        found { print }
    ' CHANGELOG.md)
    if ! printf '%s' "$unreleased" | grep -q '[^[:space:]]'; then
        echo "CHANGELOG.md Unreleased section is empty" >&2
        exit 1
    fi
fi

# Bump the workspace version (the version line in
# [workspace.package], the first one in the file).
awk -v version="$version" '
    !done && /^version = / {
        print "version = \"" version "\""
        done = 1
        next
    }
    { print }
' Cargo.toml >Cargo.toml.tmp
mv Cargo.toml.tmp Cargo.toml

# Insert the version heading under Unreleased.
if ! grep -q "^## \[$version\]" CHANGELOG.md; then
    today=$(date +%F)
    awk -v heading="## [$version] - $today" '
        { print }
        /^## \[Unreleased\]/ && !done {
            print ""
            print heading
            done = 1
        }
    ' CHANGELOG.md >CHANGELOG.md.tmp
    mv CHANGELOG.md.tmp CHANGELOG.md
fi

# Update Cargo.lock and run the final checks, then refresh
# the third-party notices.
mise run check
mise run about

git add .
git commit -m "chore: release v$version"
git tag "v$version"

echo
echo "Release v$version is committed and tagged."
echo "Check the commit with: git show"
echo "Then push with:        git push origin main v$version"

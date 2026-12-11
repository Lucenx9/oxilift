#!/bin/bash
# A retry must not replace a newer release or move Nix stable sideways.
set -euo pipefail
latest=$(gh api "repos/$GH_REPO/releases/latest" --jq .tag_name)
if ! printf '%s\n' "$latest" "$TAG" | sort -VC; then
    echo "Release $TAG is older than $latest" >&2
    exit 1
fi

stable_ref=$(git ls-remote origin refs/heads/stable)
if [ -n "$stable_ref" ]; then
    stable=$(cut -f1 <<< "$stable_ref")
    commit=$(git rev-parse HEAD)
    ancestry=$(gh api "repos/$GH_REPO/compare/$stable...$commit" --jq .status)
    if [ "$ancestry" != ahead ] && [ "$ancestry" != identical ]; then
        echo "Release $TAG cannot fast-forward the stable branch" >&2
        exit 1
    fi
fi

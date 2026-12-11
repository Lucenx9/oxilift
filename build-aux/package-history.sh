#!/bin/bash
# Carry retired package URLs forward while their repository indexes can be cached.
set -euo pipefail
site=${1:?pass the GitHub Pages URL}
tag=${2:?pass the current release tag}
request=${3:?pass a deployment attempt identifier}
marker=$(mktemp)
trap 'rm -f -- "$marker"' EXIT

status=$(curl --silent --show-error --proto '=https' --retry 2 --max-time 20 \
    --header 'Cache-Control: no-cache' --output "$marker" --write-out '%{http_code}' \
    "${site%/}/release-history.json?run=$request")
case "$status" in
    200) ;;
    404) printf '%s\n' '{"current":"","retired":{}}' > "$marker" ;;
    *) echo "Cannot read deployed package history (HTTP $status)" >&2; exit 1 ;;
esac

# The prepared Pages artifact can wait a week for deployment.
expires=$(date -u -d '15 days' +%s)
jq -ce --arg tag "$tag" --argjson expires "$expires" '
    def release_tag: type == "string" and test("^v[0-9]+[.][0-9]+[.][0-9]+$");
    if (.current == "" or (.current | release_tag))
       and (.retired | type == "object" and all(to_entries[]; (.key | release_tag) and (.value | type == "number")))
    then . else error("invalid package history") end
    | .retired |= with_entries(select(.value > now))
    | if .current != "" and .current != $tag then .retired[.current] = $expires else . end
    | {current: $tag, retired: (.retired | del(.[$tag]))}
' "$marker"

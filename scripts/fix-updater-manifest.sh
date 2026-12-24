#!/usr/bin/env bash
# Rewrite updater manifest asset URLs from the GitHub API asset endpoint to
# stable browser download URLs.
#
# tauri-action writes `https://api.github.com/repos/<owner>/<repo>/releases/assets/<id>`
# into latest.json. That endpoint is rate-limited to 60 requests/hour/IP for
# unauthenticated clients, so users hit `403 Forbidden` when updating. The
# `https://github.com/<owner>/<repo>/releases/download/<tag>/<asset>` URL is a
# public redirect to the release asset CDN and does not use the API quota.
#
# Usage:
#   fix-updater-manifest.sh <manifest.json> <release.json> <tag> <owner/repo> <output.json>
#
# <release.json> is the response from
#   gh api "repos/<owner/repo>/releases/tags/<tag>"
# The script fails if any platform URL cannot be mapped to a real asset of the
# release, so a broken manifest is never published.
set -euo pipefail

if [ "$#" -ne 5 ]; then
  echo "usage: $0 <manifest.json> <release.json> <tag> <owner/repo> <output.json>" >&2
  exit 2
fi

manifest=$1
release_json=$2
tag=$3
repo=$4
output=$5

jq -e --arg tag "$tag" '.tag_name == $tag' "$release_json" >/dev/null || {
  echo "::error::release JSON is not for tag $tag" >&2
  exit 1
}

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT

jq --arg tag "$tag" --arg repo "$repo" --slurpfile rel "$release_json" '
  ($rel[0].assets) as $assets |
  ($assets | map({key: (.id | tostring), value: .}) | from_entries) as $by_id |
  ($assets | map(.name)) as $names |
  ($assets | map(.browser_download_url)) as $browser_urls |
  .platforms |= with_entries(
    .value.url as $url |
    if ($url | test("^https://api\\.github\\.com/repos/[^/]+/[^/]+/releases/assets/[0-9]+$")) then
      ($url | capture("^https://api\\.github\\.com/repos/[^/]+/[^/]+/releases/assets/(?<id>[0-9]+)$").id) as $id |
      if $by_id[$id] == null then
        error("asset id \($id) is not in release \($tag)")
      else
        ($by_id[$id].browser_download_url) as $browser |
        if ($browser | startswith("https://github.com/\($repo)/releases/download/\($tag)/")) then
          .value.url = $browser
        else
          .value.url = "https://github.com/\($repo)/releases/download/\($tag)/\($by_id[$id].name)"
        end
      end
    elif ($url | startswith("https://github.com/\($repo)/releases/download/\($tag)/")) then
      ($url | sub("^https://github\\.com/[^/]+/[^/]+/releases/download/[^/]+/"; "")) as $asset |
      if (($browser_urls | index($url)) != null) or (($names | index($asset)) != null) then
        .
      else
        error("stable URL \($url) does not match an asset in release \($tag)")
      end
    else
      error("unexpected updater URL: \($url)")
    end
  )
' "$manifest" > "$tmp"

# Validate the rewritten manifest before it can replace the release asset.
jq -e --arg tag "$tag" --arg repo "$repo" --slurpfile rel "$release_json" '
  ($rel[0].assets | map(.name)) as $names |
  ($rel[0].assets | map(.browser_download_url)) as $browser_urls |
  . as $manifest |
  (["windows-x86_64", "linux-x86_64", "darwin-aarch64", "darwin-x86_64"]
    | all(. as $key | $manifest.platforms | has($key))) and
  (.platforms | to_entries | all(
    .value.url as $url |
    ($url | startswith("https://github.com/\($repo)/releases/download/\($tag)/")) and
    (($url | contains("api.github.com")) | not) and
    (($browser_urls | index($url)) != null or
      (($url | sub("^https://github\\.com/[^/]+/[^/]+/releases/download/[^/]+/"; "")) as $asset |
        ($names | index($asset)) != null))
  ))
' "$tmp" >/dev/null || {
  echo "::error::rewritten latest.json failed validation" >&2
  exit 1
}

mkdir -p "$(dirname "$output")"
mv "$tmp" "$output"
trap - EXIT

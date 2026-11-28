#!/usr/bin/env bash
# Publishes a built exe to GosealeUpdater (stable, windows-x64).
# Usage: GOSEALEUPDATER_API_KEY=... tools/publish.sh <exe> <notes-file>
# versionName comes from Cargo.toml; versionCode = major*10000 + minor*100 + patch.
set -euo pipefail

FILE="$1"
NOTES=$(cat "$2")
: "${GOSEALEUPDATER_API_KEY:?GOSEALEUPDATER_API_KEY is not set}"

BASE='https://updates.goseale.xyz'
SLUG='musicfetcher-upbeat'
CHANNEL='stable'
PLATFORM='windows-x64'
NAME='music-fetcher-upbeat.exe'
DIR=$(cd "$(dirname "$0")/.." && pwd)
VERSION_NAME=$(sed -n 's/^version = "\(.*\)"/\1/p' "$DIR/Cargo.toml" | head -n1 | tr -d '\r')
IFS=.- read -r MAJOR MINOR PATCH _ <<<"$VERSION_NAME"
VERSION_CODE=$((MAJOR * 10000 + MINOR * 100 + PATCH))
AUTH="Authorization: Bearer $GOSEALEUPDATER_API_KEY"

SIZE=$(wc -c < "$FILE" | tr -d " ")
SHA=$(sha256sum "$FILE" | cut -d" " -f1)
echo "publishing $NAME $VERSION_NAME (code $VERSION_CODE), $SIZE bytes, sha256 $SHA"

UPLOAD=$(jq -n --arg name "$NAME" --argjson size "$SIZE" --arg sha256 "$SHA" '{name:$name,size:$size,sha256:$sha256}' |
  curl -sS --fail-with-body -X POST "$BASE/api/v1/projects/$SLUG/uploads" \
    -H "$AUTH" -H "Content-Type: application/json" --data-binary @-)
UPLOAD_ID=$(jq -r .id <<<"$UPLOAD")
CHUNK_SIZE=$(jq -r .chunkSize <<<"$UPLOAD")

if [ "$(jq -r .status <<<"$UPLOAD")" != "complete" ]; then
  WORK=$(mktemp -d)
  trap 'rm -rf "$WORK"' EXIT
  split -b "$CHUNK_SIZE" -a 6 "$FILE" "$WORK/chunk."
  RECEIVED=$(curl -sS --fail-with-body -H "$AUTH" "$BASE/api/v1/uploads/$UPLOAD_ID" | jq -c .received)
  n=0
  for part in "$WORK"/chunk.*; do
    if ! jq -e --argjson n "$n" 'any(.[]; . == $n)' <<<"$RECEIVED" >/dev/null; then
      curl -sS --fail-with-body -X PUT "$BASE/api/v1/uploads/$UPLOAD_ID/chunks/$n" \
        -H "$AUTH" -H "Content-Type: application/octet-stream" \
        -H "X-Chunk-Sha256: $(sha256sum "$part" | cut -d" " -f1)" \
        --data-binary "@$part" >/dev/null
    fi
    n=$((n + 1))
  done
  curl -sS --fail-with-body -X POST "$BASE/api/v1/uploads/$UPLOAD_ID/complete" -H "$AUTH" >/dev/null
fi

jq -n --arg channel "$CHANNEL" --argjson versionCode "$VERSION_CODE" --arg versionName "$VERSION_NAME" \
      --arg notes "$NOTES" --arg platform "$PLATFORM" --arg name "$NAME" --arg uploadId "$UPLOAD_ID" \
  '{channel:$channel, versionCode:$versionCode, versionName:$versionName, notes:$notes, metadata:{},
    artifacts:[{platform:$platform, name:$name, uploadId:$uploadId}]}' |
  curl -sS --fail-with-body -X POST "$BASE/api/v1/projects/$SLUG/releases" \
    -H "$AUTH" -H "Content-Type: application/json" --data-binary @- | jq '{versionCode: .release.versionCode, versionName: .release.versionName, manifestUrl}'

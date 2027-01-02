#!/bin/bash
# Called by bundle.sh for builds that publish a signed HTTPS appcast.
set -euo pipefail
app=$1
identity=$2
cache=$3/sparkle-2.11.2
feed=${INTERLINKED_UPDATE_FEED:?Set the HTTPS appcast URL}
key=${INTERLINKED_UPDATE_PUBLIC_KEY:?Set the Sparkle EdDSA public key}
build=${INTERLINKED_BUILD_NUMBER:?Set a monotonically increasing release number}
[[ $feed =~ ^https://[^[:space:]/]+/[^[:space:]]+$ && $key =~ ^[A-Za-z0-9+/]{43}=$ && $build =~ ^[1-9][0-9]*$ ]] || {
  echo "Invalid HTTPS feed, EdDSA public key or build number" >&2
  exit 1
}
mkdir -p "$cache"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
archive="$cache/dist.tar.xz"
if [[ ! -f $archive ]]; then
  curl --proto '=https' --proto-redir '=https' -fsSL --retry 2 \
    https://github.com/sparkle-project/Sparkle/releases/download/2.11.2/Sparkle-2.11.2.tar.xz -o "$scratch/download"
  mv "$scratch/download" "$archive"
fi
echo "5bf1bedbee125ed4de7fa2499969976ba5bd8e2a5bd0c2e3a6ad8757178ac528  $archive" | shasum -a 256 -c -
tar -xf "$archive" -C "$scratch"
framework="$app/Contents/Frameworks/Sparkle.framework"
mkdir -p "$app/Contents/Frameworks"
ditto "$scratch/Sparkle.framework" "$framework"
cp "$scratch/LICENSE" "$app/Contents/Resources/Sparkle-LICENSE"
codesign --force --sign "$identity" "$framework"
plist="$app/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$build" "$plist"
plutil -insert SUFeedURL -string "$feed" "$plist"
plutil -insert SUPublicEDKey -string "$key" "$plist"
plutil -insert SUAllowsAutomaticUpdates -bool NO "$plist"
plutil -insert SUEnableAutomaticChecks -bool YES "$plist"

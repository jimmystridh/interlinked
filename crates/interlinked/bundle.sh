#!/usr/bin/env bash
# Usage: crates/interlinked/bundle.sh [--debug | --preview] [--target <triple>] [--ad-hoc] [--install]
set -euo pipefail

crate_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
workspace_dir="$(cd "$crate_dir/../.." && pwd)"
profile=release
arch="$(uname -m)"
name=Interlinked
identifier=dev.interlinked.desktop
target=
adhoc=false
install=false
while (( $# )); do
  case "$1" in
    --debug|--preview)
      [[ $name == Interlinked ]] || { echo "Choose one bundle variant" >&2; exit 1; }
      if [[ $1 == --debug ]]; then
        profile=debug
        name="Interlinked Debug"
        identifier+=.debug
      else
        name="Interlinked Mobile Preview"
        identifier+=.preview
      fi ;;
    --target) target=${2:?Missing target triple}; shift ;;
    --ad-hoc) adhoc=true ;;
    --install) install=true ;;
    *) echo "Unknown option: $1" >&2; exit 1 ;;
  esac
  shift
done
if $adhoc; then
  identity=-
  identifier+=.adhoc
  name+=" Ad Hoc"
else
  identity=$("$crate_dir/local-signing.sh")
fi
build_args=(--locked -p interlinked --manifest-path "$workspace_dir/Cargo.toml")
if [[ "$profile" == release ]]; then
  build_args+=(--release)
fi
target_dir="${CARGO_TARGET_DIR:-$workspace_dir/target}"
if [[ -n $target ]]; then
  arch="${target%%-*}"
  if [[ "$arch" == aarch64 ]]; then arch=arm64; fi
  build_args+=(--target "$target")
  target_dir="$target_dir/$target"
fi

cargo build "${build_args[@]}"

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$crate_dir/Cargo.toml" | head -1)"
app="$target_dir/$profile/bundle/$name.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$target_dir/$profile/interlinked" "$app/Contents/MacOS/"
xcrun swiftc -O -target "$arch-apple-macosx13.0" "$crate_dir/suggest.swift" \
  -o "$app/Contents/MacOS/interlinked-suggest"
cp "$crate_dir/assets/AppIcon.icns" "$app/Contents/Resources/"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$name</string>
  <key>CFBundleDisplayName</key><string>$name</string>
  <key>CFBundleIdentifier</key><string>$identifier</string>
  <key>CFBundleExecutable</key><string>interlinked</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSLocalNetworkUsageDescription</key><string>Reach your paired phones and other computers over Tailscale.</string>
  <key>NSDocumentsFolderUsageDescription</key><string>Open the project folder in Documents so your selected agent can continue working there.</string>
  <key>NSMicrophoneUsageDescription</key><string>Record a spoken draft when you choose Dictate.</string>
  <key>NSSpeechRecognitionUsageDescription</key><string>Transcribe your spoken draft so you can review it before sending.</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict>
</plist>
PLIST
codesign --force --sign "$identity" --identifier "$identifier.suggest" "$app/Contents/MacOS/interlinked-suggest"
codesign --force --sign "$identity" "$app"
codesign --verify --deep --strict "$app"
echo "$app"
if $install; then
  "$app/Contents/MacOS/interlinked" --install-bundle "$app" "/Applications/$name.app"
fi

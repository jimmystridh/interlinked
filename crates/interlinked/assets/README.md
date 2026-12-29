The repository README uses [the full-width logo](../../../docs/images/logo.svg). The app icon comes from `icon.png`. Run these commands here on macOS to rebuild the bundle icon, disk access illustration and phone icon.

```sh
set=$(mktemp -d)/AppIcon.iconset && mkdir -p "$set"
for s in 16 32 128 256 512; do
  magick icon.png -resize "$s" -strip "PNG32:$set/icon_${s}x${s}.png"
  magick icon.png -resize "$((s*2))" -strip "PNG32:$set/icon_${s}x${s}@2x.png"
done
iconutil -c icns "$set" -o AppIcon.icns
cp "$set/icon_256x256.png" ../../../docs/images/icon.png
cp "$set/icon_512x512.png" ../src/remote/mobile/icon.png
```

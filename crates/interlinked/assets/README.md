`icon.svg` is the source of the app icon. Run these commands from this directory after editing the icon to update the app bundle and README.

```sh
set=$(mktemp -d)/AppIcon.iconset && mkdir -p "$set"
for s in 16 32 128 256 512; do
  rsvg-convert -w $s -h $s icon.svg -o "$set/icon_${s}x${s}.png"
  rsvg-convert -w $((s*2)) -h $((s*2)) icon.svg -o "$set/icon_${s}x${s}@2x.png"
done
iconutil -c icns "$set" -o AppIcon.icns
cp "$set/icon_256x256.png" ../../../docs/images/icon.png
```

#!/bin/bash
# Собирает dist/tinylis.dmg. Запускать на Маке: bash installer/mac.sh
set -euo pipefail
cd "$(dirname "$0")/.."

identity=${TINYLIS_SIGN_IDENTITY:-}
profile=${TINYLIS_NOTARY_PROFILE:-}
if [[ -n "$identity" && -z "$profile" || -z "$identity" && -n "$profile" ]]; then
  echo "Для выпуска укажи и TINYLIS_SIGN_IDENTITY, и TINYLIS_NOTARY_PROFILE." >&2
  exit 1
fi

if ! xcode-select -p >/dev/null 2>&1; then
  echo "Нужны инструменты Apple. Сейчас откроется окно установки: дождись конца и запусти сборку снова."
  xcode-select --install
  exit 1
fi
[ -f "$HOME/.cargo/env" ] && source "$HOME/.cargo/env"
if ! command -v rustup >/dev/null; then
  echo "Нужен Rust. Поставь его с https://rustup.rs и запусти сборку снова."
  exit 1
fi

if [ ! -f models/en-ru-uk.tzf ] || [ ! -f models/silero_vad.onnx ]; then
  from=https://raw.githubusercontent.com/dkaraush/tinyasr/c2e03f26442ab2e4b9e14c3919a85eede2f86d84/models
  mkdir -p models
  for file in en-ru-uk.tzf silero_vad.onnx; do
    curl -fL "$from/$file.gz" | gzip -d > "models/$file.part"
    mv "models/$file.part" "models/$file"
  done
fi

export MACOSX_DEPLOYMENT_TARGET=12.0
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --release --target aarch64-apple-darwin --target x86_64-apple-darwin

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
stage=target/dmg
app=$stage/tinylis.app
rm -rf "$stage"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" dist
lipo -create -output "$app/Contents/MacOS/tinylis" target/{aarch64,x86_64}-apple-darwin/release/tinylis
cp installer/licenses.txt "$app/Contents/Resources/"

icons=target/tinylis.iconset
rm -rf "$icons"
mkdir -p "$icons"
for size in 16 32 128 256 512; do
  sips -z $size $size installer/tinylis.png --out "$icons/icon_${size}x${size}.png" >/dev/null
  sips -z $((size * 2)) $((size * 2)) installer/tinylis.png --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/tinylis.icns"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.tinylis.app</string>
<key>CFBundleName</key><string>tinylis</string>
<key>CFBundleExecutable</key><string>tinylis</string>
<key>CFBundleIconFile</key><string>tinylis</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>CFBundleDevelopmentRegion</key><string>ru</string>
<key>CFBundleLocalizations</key><array><string>ru</string><string>en</string></array>
<key>LSMinimumSystemVersion</key><string>12.0</string>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
<key>NSMicrophoneUsageDescription</key><string>Чтобы превращать речь в текст. Звук не покидает компьютер.</string>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist"

if [ -n "$identity" ]; then
  cat > target/entitlements.plist <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>com.apple.security.device.audio-input</key><true/>
</dict></plist>
PLIST
  codesign --force --sign "$identity" --timestamp --options runtime --entitlements target/entitlements.plist "$app"
else
  echo "Локальная сборка без Developer ID. При первом запуске macOS может запросить подтверждение."
  codesign --force --sign - "$app"
fi
codesign --verify --strict "$app"

ln -s /Applications "$stage/Applications"
# размер с запасом: сам hdiutil его занижает, и файлы не помещаются. Готовый образ сжат, пустое место в нём ничего не весит
dmg=target/tinylis.dmg
hdiutil create -volname tinylis -srcfolder "$stage" -fs HFS+ -size 400m -ov -format UDZO "$dmg"
if [ -n "$identity" ]; then
  codesign --sign "$identity" --timestamp "$dmg"
  xcrun notarytool submit "$dmg" --keychain-profile "$profile" --wait --output-format plist > target/notary.plist
  if [ "$(plutil -extract status raw target/notary.plist)" != Accepted ]; then
    plutil -p target/notary.plist >&2
    exit 1
  fi
  xcrun stapler staple "$dmg"
  xcrun stapler validate "$dmg"
  spctl --assess --type open --context context:primary-signature --verbose "$dmg"
fi
mv "$dmg" dist/tinylis.dmg
echo "Готово: dist/tinylis.dmg"
[ -n "${CI:-}" ] || open dist/tinylis.dmg

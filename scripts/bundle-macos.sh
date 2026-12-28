#!/bin/sh
# 將圖形介面包成 DEID.app，雙擊啟動時不會開啟終端機
set -eu
cd "$(dirname "$0")/.."

cargo build --release --locked -p deid-gui

version=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/deid-gui/Cargo.toml)
app=target/release/DEID.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/lang"
cp target/release/deid "$app/Contents/MacOS/"
cp lang/*.toml "$app/Contents/Resources/lang/"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>DEID</string>
    <key>CFBundleIdentifier</key><string>app.deid.gui</string>
    <key>CFBundleExecutable</key><string>deid</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# 僅做本機用的臨時簽章，發給他人需改用開發者憑證並公證
codesign --force --sign - "$app"
echo "$app"

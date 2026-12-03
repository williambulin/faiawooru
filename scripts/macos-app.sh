#!/bin/sh
# Builds Faiawooru.app (Rust frontend + daemon, the launcher and the content filter system extension) and installs
# it to /Applications, where macOS requires it to be to activate the extension.
#
#     scripts/macos-app.sh            build and install
#     scripts/macos-app.sh --no-install
#
# Needs Xcode signed in to the team in macos/project.yml (Xcode → Settings → Accounts) and xcodegen
# (brew install xcodegen). The first build registers the App IDs and development profiles for this Mac.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)

cargo build --release --manifest-path "$root/Cargo.toml"
# The app icon, from the same drawing as the tray icon.
icon="$root/macos/build/icon"
mkdir -p "$icon"
rustc -O --edition 2024 "$root/macos/app-icon.rs" -o "$icon/app-icon"
rm -rf "$icon/AppIcon.iconset"
"$icon/app-icon" "$icon/AppIcon.iconset"
iconutil -c icns "$icon/AppIcon.iconset" -o "$icon/AppIcon.icns"
(cd "$root/macos" && xcodegen generate --quiet)
xcodebuild -project "$root/macos/Faiawooru.xcodeproj" -scheme Faiawooru -configuration Release \
    -derivedDataPath "$root/macos/build" -allowProvisioningUpdates -allowProvisioningDeviceRegistration \
    -quiet build
app="$root/macos/build/Build/Products/Release/Faiawooru.app"
codesign --verify --deep --strict "$app"
echo "built $app"

if [ "${1:-}" != "--no-install" ]; then
    rm -rf /Applications/Faiawooru.app
    ditto "$app" /Applications/Faiawooru.app
    echo "installed /Applications/Faiawooru.app: open it, then allow the filter in System Settings"
fi

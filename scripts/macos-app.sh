#!/bin/bash
# Builds Faiawooru.app (Rust frontend + daemon, the launcher and the content filter system extension) and installs
# it to /Applications, where macOS requires it to be to activate the extension.
#
#     scripts/macos-app.sh            build and install
#     scripts/macos-app.sh --no-install
#
# Development signing (the default) needs Xcode signed in to the team in macos/project.yml (Xcode → Settings →
# Accounts); the first build registers the App IDs and development profiles for this Mac. The app then only runs
# on Macs registered to the team.
#
# SIGNING=developer-id signs for distribution instead (the release workflow): the "Developer ID Application"
# certificate in a keychain, and two Developer ID provisioning profiles installed, named by
#     APP_PROFILE      for com.williambulin.faiawooru
#     FILTER_PROFILE   for com.williambulin.faiawooru.filter
# The result still has to be notarized (scripts/macos-notarize.sh).
#
# Needs xcodegen (brew install xcodegen).
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$root/Cargo.toml")

cargo build --release --manifest-path "$root/Cargo.toml"
# The app icon, from the same drawing as the tray icon.
icon="$root/macos/build/icon"
mkdir -p "$icon"
rustc -O --edition 2024 "$root/macos/app-icon.rs" -o "$icon/app-icon"
rm -rf "$icon/AppIcon.iconset"
"$icon/app-icon" "$icon/AppIcon.iconset"
iconutil -c icns "$icon/AppIcon.iconset" -o "$icon/AppIcon.icns"
(cd "$root/macos" && xcodegen generate --quiet)

signing=(-allowProvisioningUpdates -allowProvisioningDeviceRegistration)
if [ "${SIGNING:-development}" = developer-id ]; then
    signing=(
        CODE_SIGN_STYLE=Manual
        "CODE_SIGN_IDENTITY=Developer ID Application"
        "FAIAWOORU_APP_PROFILE=${APP_PROFILE:?APP_PROFILE: the app's Developer ID profile name}"
        "FAIAWOORU_FILTER_PROFILE=${FILTER_PROFILE:?FILTER_PROFILE: the filter's Developer ID profile name}"
        NE_ENTITLEMENT_SUFFIX=-systemextension
        OTHER_CODE_SIGN_FLAGS=--timestamp
    )
fi
xcodebuild -project "$root/macos/Faiawooru.xcodeproj" -scheme Faiawooru -configuration Release \
    -derivedDataPath "$root/macos/build" "${signing[@]}" MARKETING_VERSION="$version" -quiet build
app="$root/macos/build/Build/Products/Release/Faiawooru.app"
codesign --verify --deep --strict "$app"
echo "built $app"

if [ "${1:-}" != "--no-install" ]; then
    rm -rf /Applications/Faiawooru.app
    ditto "$app" /Applications/Faiawooru.app
    echo "installed /Applications/Faiawooru.app: open it, then allow the filter in System Settings"
fi

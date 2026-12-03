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
# certificate in a keychain, and the two Developer ID provisioning profiles, as paths to the files:
#     APP_PROFILE      for com.williambulin.faiawooru
#     FILTER_PROFILE   for com.williambulin.faiawooru.filter
# Xcode builds it unsigned and this script signs it: Xcode refuses a Developer ID profile for a system extension
# ("requires a provisioning profile with the Network Extensions feature"). The result still has to be notarized
# (scripts/macos-notarize.sh).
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

app="$root/macos/build/Build/Products/Release/Faiawooru.app"
build=(xcodebuild -project "$root/macos/Faiawooru.xcodeproj" -scheme Faiawooru -configuration Release
    -derivedDataPath "$root/macos/build" MARKETING_VERSION="$version" -quiet build)
if [ "${SIGNING:-development}" = developer-id ]; then
    app_profile=${APP_PROFILE:?APP_PROFILE: path to the app Developer ID profile}
    filter_profile=${FILTER_PROFILE:?FILTER_PROFILE: path to the filter Developer ID profile}
    identity="Developer ID Application"
    rm -rf "$app"
    "${build[@]}" CODE_SIGNING_ALLOWED=NO

    # Signs a bundle with its profile and entitlements file, as Xcode would: the Network Extension value takes
    # its Developer ID form, and the profile's application and team identifiers are added.
    sign() {
        local bundle=$1 profile=$2 entitlements=$3 plist id team signed
        plist=$(security cms -D -i "$profile")
        id=$(plutil -extract 'Entitlements.com\.apple\.application-identifier' raw - <<<"$plist")
        team=$(plutil -extract 'Entitlements.com\.apple\.developer\.team-identifier' raw - <<<"$plist")
        signed=$(mktemp)
        sed 's|<string>content-filter-provider</string>|<string>content-filter-provider-systemextension</string>|' \
            "$entitlements" > "$signed"
        plutil -insert 'com\.apple\.application-identifier' -string "$id" "$signed"
        plutil -insert 'com\.apple\.developer\.team-identifier' -string "$team" "$signed"
        cp "$profile" "$bundle/Contents/embedded.provisionprofile"
        codesign --force --options runtime --timestamp --sign "$identity" --entitlements "$signed" "$bundle"
        rm "$signed"
    }
    for binary in faiawooru faiawooru-daemon; do
        codesign --force --options runtime --timestamp --sign "$identity" \
            --identifier "com.williambulin.$binary" "$app/Contents/MacOS/$binary"
    done
    sign "$app/Contents/Library/SystemExtensions/com.williambulin.faiawooru.filter.systemextension" \
        "$filter_profile" "$root/macos/Filter/FaiawooruFilter.entitlements"
    sign "$app" "$app_profile" "$root/macos/App/Faiawooru.entitlements"
else
    "${build[@]}" -allowProvisioningUpdates -allowProvisioningDeviceRegistration
fi
codesign --verify --deep --strict "$app"
echo "built $app"

if [ "${1:-}" != "--no-install" ]; then
    rm -rf /Applications/Faiawooru.app
    ditto "$app" /Applications/Faiawooru.app
    echo "installed /Applications/Faiawooru.app: open it, then allow the filter in System Settings"
fi

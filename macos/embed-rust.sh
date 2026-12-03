#!/bin/sh
# Xcode build phase: copies the Rust binaries (cargo build --release) into Faiawooru.app/Contents/MacOS and
# signs them with the app's identity, and puts in the app icon (macos/build/icon/AppIcon.icns, made by
# scripts/macos-app.sh). The daemon keeps its identifier: the filter extension only accepts
# com.williambulin.faiawooru-daemon signed by our team.
set -eu
release="$SRCROOT/../target/release"
destination="$TARGET_BUILD_DIR/$EXECUTABLE_FOLDER_PATH"
# Notarization (Developer ID) wants a secure timestamp; development builds skip the round trip to Apple.
case "${EXPANDED_CODE_SIGN_IDENTITY_NAME:-}" in
    "Developer ID"*) timestamp=--timestamp ;;
    *) timestamp=--timestamp=none ;;
esac
for binary in faiawooru faiawooru-daemon; do
    if [ ! -f "$release/$binary" ]; then
        echo "error: $release/$binary is missing: run cargo build --release first" >&2
        exit 1
    fi
    cp -f "$release/$binary" "$destination/$binary"
    codesign --force --options runtime "$timestamp" \
        --sign "${EXPANDED_CODE_SIGN_IDENTITY:-$CODE_SIGN_IDENTITY}" \
        --identifier "com.williambulin.$binary" "$destination/$binary"
done

icon="$SRCROOT/build/icon/AppIcon.icns"
if [ -f "$icon" ]; then
    cp -f "$icon" "$TARGET_BUILD_DIR/$UNLOCALIZED_RESOURCES_FOLDER_PATH/AppIcon.icns"
else
    echo "warning: $icon is missing (scripts/macos-app.sh makes it): no app icon" >&2
fi

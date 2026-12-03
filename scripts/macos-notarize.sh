#!/bin/bash
# Notarizes a Developer ID signed Faiawooru.app and packages it as a disk image for download:
#
#     scripts/macos-notarize.sh <Faiawooru.app> <out.dmg>
#
# The app is notarized and stapled first, then put in the disk image next to a link to /Applications (macOS only
# activates the filter from there), and the disk image is signed, notarized and stapled in turn: both open without
# a network connection.
#
# Authenticates with an App Store Connect API key: NOTARY_KEY (path to the .p8), NOTARY_KEY_ID, NOTARY_ISSUER.
set -euo pipefail
app=${1:?usage: macos-notarize.sh <Faiawooru.app> <out.dmg>}
out=${2:?usage: macos-notarize.sh <Faiawooru.app> <out.dmg>}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Submits a file (zip or dmg) and waits for the verdict; prints Apple's log when it is rejected.
notarize() {
    local result id
    result=$(xcrun notarytool submit "$1" --wait --output-format json \
        --key "${NOTARY_KEY:?}" --key-id "${NOTARY_KEY_ID:?}" --issuer "${NOTARY_ISSUER:?}")
    echo "$result"
    id=$(plutil -extract id raw - <<<"$result")
    if [ "$(plutil -extract status raw - <<<"$result")" != Accepted ]; then
        xcrun notarytool log "$id" --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" || true
        echo "error: notarization of $1 failed" >&2
        exit 1
    fi
}

ditto -c -k --keepParent "$app" "$work/Faiawooru.zip"
notarize "$work/Faiawooru.zip"
xcrun stapler staple "$app"
spctl --assess --type execute -vv "$app"

mkdir "$work/image"
ditto "$app" "$work/image/Faiawooru.app"
ln -s /Applications "$work/image/Applications"
rm -f "$out"
hdiutil create -quiet -volname Faiawooru -srcfolder "$work/image" -fs HFS+ -format UDZO "$out"
codesign --force --timestamp --sign "Developer ID Application" "$out"
notarize "$out"
xcrun stapler staple "$out"
spctl --assess --type open --context context:primary-signature -vv "$out"
echo "notarized $out"

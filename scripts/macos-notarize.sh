#!/bin/bash
# Notarizes a Developer ID signed Faiawooru.app, staples the ticket and zips it for download:
#
#     scripts/macos-notarize.sh <Faiawooru.app> <out.zip>
#
# Authenticates with an App Store Connect API key: NOTARY_KEY (path to the .p8), NOTARY_KEY_ID, NOTARY_ISSUER.
set -euo pipefail
app=${1:?usage: macos-notarize.sh <Faiawooru.app> <out.zip>}
out=${2:?usage: macos-notarize.sh <Faiawooru.app> <out.zip>}
upload=$(mktemp -d)/Faiawooru.zip

ditto -c -k --keepParent "$app" "$upload"
result=$(xcrun notarytool submit "$upload" --wait --output-format json \
    --key "${NOTARY_KEY:?}" --key-id "${NOTARY_KEY_ID:?}" --issuer "${NOTARY_ISSUER:?}")
echo "$result"
id=$(plutil -extract id raw - <<<"$result")
if [ "$(plutil -extract status raw - <<<"$result")" != Accepted ]; then
    xcrun notarytool log "$id" --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" || true
    echo "error: notarization failed" >&2
    exit 1
fi

xcrun stapler staple "$app"
spctl --assess --type execute -vv "$app"
ditto -c -k --keepParent "$app" "$out"
echo "notarized $out"

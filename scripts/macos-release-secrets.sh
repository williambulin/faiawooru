#!/bin/bash
# Stores what the release workflow needs to sign and notarize Faiawooru.app as GitHub repository secrets
# (see "Releases" in the README for where each file comes from):
#
#     scripts/macos-release-secrets.sh <certificate.p12> <app.provisionprofile> <filter.provisionprofile> \
#         <AuthKey_XXXX.p8> <key id> <issuer id>
#
# Asks for the .p12's password. Needs gh, logged in with access to the repository's secrets.
set -euo pipefail
if [ $# -ne 6 ]; then
    sed -n '2,8p' "$0" | sed 's/^# \{0,1\}//'
    exit 1
fi
p12=$1 app_profile=$2 filter_profile=$3 key=$4 key_id=$5 issuer=$6

for file in "$p12" "$app_profile" "$filter_profile" "$key"; do
    [ -f "$file" ] || { echo "error: $file not found" >&2; exit 1; }
done
check_profile() {
    local plist
    plist=$(security cms -D -i "$1")
    local id
    id=$(plutil -extract Entitlements.com\\.apple\\.application-identifier raw - <<<"$plist")
    [ "$id" = "6GNA923MZR.$2" ] || { echo "error: $1 is for $id, not 6GNA923MZR.$2" >&2; exit 1; }
    plutil -extract ProvisionsAllDevices raw - <<<"$plist" > /dev/null 2>&1 \
        || { echo "error: $1 isn't a Developer ID profile" >&2; exit 1; }
}
check_profile "$app_profile" com.williambulin.faiawooru
check_profile "$filter_profile" com.williambulin.faiawooru.filter

read -rsp "Password of $p12: " password
echo
openssl pkcs12 -in "$p12" -passin "pass:$password" -noout -legacy 2>/dev/null \
    || openssl pkcs12 -in "$p12" -passin "pass:$password" -noout \
    || { echo "error: wrong password for $p12" >&2; exit 1; }

base64 < "$p12" | gh secret set MACOS_CERTIFICATE_P12
printf '%s' "$password" | gh secret set MACOS_CERTIFICATE_PASSWORD
base64 < "$app_profile" | gh secret set MACOS_APP_PROFILE
base64 < "$filter_profile" | gh secret set MACOS_FILTER_PROFILE
base64 < "$key" | gh secret set NOTARY_KEY_P8
printf '%s' "$key_id" | gh secret set NOTARY_KEY_ID
printf '%s' "$issuer" | gh secret set NOTARY_ISSUER
echo "done: the next release builds a signed, notarized Faiawooru.app"

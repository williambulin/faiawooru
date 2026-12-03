#!/bin/bash
# Stores what the release workflow needs to sign and notarize Faiawooru.app as GitHub repository secrets
# (see "Releases" in the README for where each file comes from):
#
#     scripts/macos-release-secrets.sh <certificate.p12> <AuthKey_XXXX.p8> <key id> <issuer id>
#
# Asks for the .p12's password. Needs gh, logged in with access to the repository's secrets. The provisioning
# profiles aren't secrets: they're in macos/profiles.
set -euo pipefail
if [ $# -ne 4 ]; then
    sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'
    exit 1
fi
p12=$1 key=$2 key_id=$3 issuer=$4

for file in "$p12" "$key"; do
    [ -f "$file" ] || { echo "error: $file not found" >&2; exit 1; }
done

read -rsp "Password of $p12: " password
echo
openssl pkcs12 -in "$p12" -passin "pass:$password" -noout -legacy 2>/dev/null \
    || openssl pkcs12 -in "$p12" -passin "pass:$password" -noout \
    || { echo "error: wrong password for $p12" >&2; exit 1; }

base64 < "$p12" | gh secret set MACOS_CERTIFICATE_P12
printf '%s' "$password" | gh secret set MACOS_CERTIFICATE_PASSWORD
base64 < "$key" | gh secret set NOTARY_KEY_P8
printf '%s' "$key_id" | gh secret set NOTARY_KEY_ID
printf '%s' "$issuer" | gh secret set NOTARY_ISSUER
echo "done: the next release builds a signed, notarized Faiawooru.app"

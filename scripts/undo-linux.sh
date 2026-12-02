#!/bin/sh
# faiawooru emergency undo (Linux): stop the backend and remove its nftables table.
# The queue rule already lets packets through when no daemon listens, so this is belt and braces.
[ "$(id -u)" -eq 0 ] || exec sudo "$0" "$@"
pkill -x faiawooru-daemon 2>/dev/null && echo "stopped faiawooru-daemon"
sleep 0.5
if nft list table inet faiawooru >/dev/null 2>&1; then
    nft delete table inet faiawooru && echo "removed nftables table inet faiawooru"
else
    echo "no faiawooru nftables table (good)"
fi
echo "done"

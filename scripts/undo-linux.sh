#!/bin/sh
# faiawooru emergency undo (Linux): stop the backend and remove its nftables table.
# The queue rule already lets packets through when no daemon listens, so this is belt and braces.
[ "$(id -u)" -eq 0 ] || exec sudo "$0" "$@"
# "Start at login" would bring the backend (and its rules) back at the next boot.
if [ -f /etc/systemd/system/faiawooru-daemon.service ]; then
    systemctl disable --now faiawooru-daemon.service 2>/dev/null
    rm -f /etc/systemd/system/faiawooru-daemon.service && systemctl daemon-reload
    echo "removed faiawooru-daemon.service (start at login)"
fi
pkill -x faiawooru-daemon 2>/dev/null && echo "stopped faiawooru-daemon"
sleep 0.5
if nft list table inet faiawooru >/dev/null 2>&1; then
    nft delete table inet faiawooru && echo "removed nftables table inet faiawooru"
else
    echo "no faiawooru nftables table (good)"
fi
echo "done"

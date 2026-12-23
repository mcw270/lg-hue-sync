#!/bin/sh
# Safely update or roll back the daemon on a TV that is already paired.
#
#   scripts/update.sh <tv-ip> install <binary> <sha256>
#   scripts/update.sh <tv-ip> rollback            (returns to the first version backed up)
#
# Only the daemon binary changes. Configuration, pairing, the systemd unit and boot hooks stay.
# An install that does not return to its previous sync state is undone on the TV itself.
set -eu

usage() {
    sed -n '4,5p' "$0" | sed 's/^# *//' >&2
    exit 2
}

[ $# -ge 2 ] || usage
host="root@$1"
action=$2
dir=/var/home/root/lg-hue-sync

# Runs on the TV, ahead of the action-specific steps.
remote_functions='
set -eu
trap "" HUP
umask 077
original=$dir/backups/original

sync_state() {
    curl -s -m 3 http://127.0.0.1:8088/api/status |
        sed -n "s/.*\"pipeline_state\":\"\([a-z_]*\)\".*/\1/p"
}

swap_binary() {
    systemctl stop lg-hue-sync
    mv -f "$1" "$dir/lg-hue-sync"
    systemctl start lg-hue-sync
}

wait_for_state() {
    tries=0
    while [ $tries -lt 30 ]; do
        sleep 2
        if [ "$(sync_state)" = "$1" ]; then return 0; fi
        tries=$((tries + 1))
    done
    return 1
}
'

install_steps='
new=$dir/lg-hue-sync.new
echo "$expected  $new" | sha256sum -c - >/dev/null
chmod 755 "$new"
if ! "$new" --help >/dev/null; then
    echo "This binary cannot run on this TV. Nothing changed." >&2
    rm -f "$new"
    exit 1
fi

if [ ! -d "$original" ]; then
    mkdir -p "$original.partial"
    cp -p "$dir/lg-hue-sync" "$dir/config.json" "$dir/lg-hue-sync.service" "$original.partial/"
    mv "$original.partial" "$original"
fi
cp -p "$dir/lg-hue-sync" "$dir/lg-hue-sync.previous"
cp -p "$dir/config.json" "$dir/backups/config.previous.json"

before=$(sync_state)
echo "Sync state before the update: ${before:-unreachable}"
swap_binary "$new"
if wait_for_state "${before:-running}"; then
    echo "Updated. Sync state: $(sync_state)"
else
    echo "Sync did not recover (state: $(sync_state)). Restoring the previous version." >&2
    cp -p "$dir/lg-hue-sync.previous" "$dir/lg-hue-sync.restore"
    swap_binary "$dir/lg-hue-sync.restore"
    exit 1
fi
'

rollback_steps='
[ -d "$original" ] || { echo "No backup found. Nothing changed." >&2; exit 1; }
cp -p "$original/lg-hue-sync" "$dir/lg-hue-sync.restore"
systemctl stop lg-hue-sync
cp -p "$original/config.json" "$dir/config.json"
swap_binary "$dir/lg-hue-sync.restore"
sleep 5
echo "Original version and settings restored. Sync state: $(sync_state)"
'

case $action in
install)
    [ $# -eq 4 ] || usage
    binary=$3
    expected=$4
    actual=$(shasum -a 256 "$binary" | cut -d' ' -f1)
    if [ "$actual" != "$expected" ]; then
        echo "Checksum mismatch: $binary is $actual" >&2
        exit 1
    fi
    scp -O -q "$binary" "$host:$dir/lg-hue-sync.new"
    printf '%s\n' "$remote_functions" "$install_steps" |
        ssh "$host" "dir=$dir expected=$expected sh -s"
    ;;
rollback)
    printf '%s\n' "$remote_functions" "$rollback_steps" | ssh "$host" "dir=$dir sh -s"
    ;;
*) usage ;;
esac

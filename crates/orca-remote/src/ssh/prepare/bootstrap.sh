# Fixed GNU/Linux bootstrap for a login that does not yet have a Ruca tool.
# OpenSSH supplies one authenticated stdin/stdout channel through the user's shell.
set -eu
PATH=/usr/bin:/bin
LC_ALL=C
export PATH LC_ALL
unset CDPATH
umask 077
[ "$(uname -s)" = Linux ]
safe_tmp() {
    [ ! -L /tmp ] && [ -d /tmp ] && [ "$(stat -c %u -- /tmp)" = 0 ] || return 1
    bits=$(stat -c %a -- /tmp)
    [ "$((0$bits & 022))" -eq 0 ] || [ "$((0$bits & 01000))" -ne 0 ]
}
if ! safe_tmp; then printf 'RUCA-SSH-UNSAFE-STAGING\n'; exit 1; fi
printf 'RUCA-SSH-PREPARE/1 %s\n' "$(uname -m)"
IFS=' ' read -r mode name manifest_len key_len updater_len archive_len updater_sha publisher rest
start=no
enroll=no
case $mode in
    install|update) ;;
    install-enroll) start=yes; enroll=yes; mode=install ;;
    install-run|update-run) start=yes; mode=${mode%-run} ;;
    *) exit 1 ;;
esac
case $name in ruca-backend-*-linux-arm64.tar.gz|ruca-backend-*-linux-x64.tar.gz) ;; *) exit 1 ;; esac
case $name in *[!A-Za-z0-9._+-]*) exit 1 ;; esac
[ "${#name}" -le 200 ] && [ -z "$rest" ] || exit 1
for h in "$updater_sha" "$publisher"; do
    case $h in *[!a-f0-9]*) exit 1 ;; esac
    [ "${#h}" -eq 64 ]
done
size_ok() {
    case $1 in ''|*[!0-9]*) return 1 ;; esac
    [ "${#1}" -le 10 ] && [ "$1" -gt 0 ] && [ "$1" -le "$2" ]
}
size_ok "$manifest_len" 131072 && size_ok "$key_len" 1024 && size_ok "$updater_len" 268435456 && size_ok "$archive_len" 2147483648 || exit 1
stage=$(mktemp -d /tmp/ruca-ssh-guest.XXXXXXXXXX)
pin_tmp=
cleanup() {
    if [ -n "$pin_tmp" ]; then rm -f -- "$pin_tmp"; fi
    rm -f -- "$stage/release.json" "$stage/publisher.pub" "$stage/ruca-update" "$stage/$name"
    rmdir -- "$stage"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
receive() {
    head -c "$1" > "$stage/$2"
    [ "$(stat -c %s -- "$stage/$2")" = "$1" ]
}
receive "$manifest_len" release.json
receive "$key_len" publisher.pub
receive "$updater_len" ruca-update
receive "$archive_len" "$name"
got=$(sha256sum -- "$stage/ruca-update")
[ "${got%% *}" = "$updater_sha" ]
printf 'RUCA-SSH-READY/1\n'
IFS= read -r commit
[ "$commit" = APPLY ]
uid=$(id -u)
account_home=$(getent passwd "$uid" | cut -d: -f6)
case $account_home in /*) ;; *) exit 1 ;; esac
cd -P -- "$account_home"
home=$(pwd -P)
[ "$home" = "$account_home" ]
case $home in *[[:cntrl:]]*|/|/mnt|/mnt/*|/proc|/proc/*|/dev|/dev/*|/sys|/sys/*|/run|/run/*|/tmp|/tmp/*) exit 1 ;; esac
[ "$(stat -c %u -- .)" = "$uid" ]
parent=$home
while :; do
    owner=$(stat -c %u -- "$parent")
    [ "$owner" = 0 ] || [ "$owner" = "$uid" ]
    mode_bits=$(stat -c %a -- "$parent")
    [ "$((0$mode_bits & 022))" -eq 0 ]
    [ "$parent" != / ] || break
    parent=$(dirname -- "$parent")
done
root=$home/.ruca-ssh-runtime
if ! mkdir -m 700 -- "$root" 2>/dev/null; then
    [ ! -L "$root" ] && [ -d "$root" ] && [ "$(stat -c %u:%a -- "$root")" = "$uid:700" ] || exit 1
fi
# The directory handle serializes preparations without following a lock-file link.
exec 9<"$root"
flock -x -w 15 9
pin=$root/ssh-publisher.sha256
if [ -e "$pin" ] || [ -L "$pin" ]; then
    [ ! -L "$pin" ] && [ -f "$pin" ] && [ "$(stat -c %s -- "$pin")" = 65 ] || exit 1
    IFS= read -r pinned < "$pin"
    [ "$pinned" = "$publisher" ] || { printf 'RUCA-SSH-PUBLISHER-MISMATCH\n'; exit 1; }
else
    # An existing independent installation needs an explicit owner migration.
    [ "$mode" = install ] && [ ! -e "$root/runtime.json" ] || exit 1
    pin_tmp=$(mktemp "$root/.ssh-publisher.XXXXXXXXXX")
    printf '%s\n' "$publisher" > "$pin_tmp"
    ln -- "$pin_tmp" "$pin"
    rm -f -- "$pin_tmp"
    pin_tmp=
fi
chmod 700 -- "$stage/ruca-update"
"$stage/ruca-update" runtime --root "$root" "$mode" --feed "$stage/release.json" --public-key "$stage/publisher.pub"

if [ "$start" = yes ]; then
    IFS=' ' read -r run slot host_sha key addr rest
    [ "$run" = RUN ] && [ -z "$rest" ] && [ "${#slot}" = 36 ] && [ "${#host_sha}" = 64 ] || exit 1
    if [ "$enroll" = yes ]; then [ "$key" = NEW ]; else [ "${#key}" = 44 ]; fi
    case $slot in *[!a-f0-9-]*) exit 1 ;; esac
    case $host_sha in *[!a-f0-9]*) exit 1 ;; esac
    case $key in *[!A-Za-z0-9/+=]*) exit 1 ;; esac
    case $addr in 127.*:*|'[::1]:'*) ;; *) exit 1 ;; esac
    host=$("$stage/ruca-update" runtime --root "$root" path ruca-host)
    [ "$host" = "$root/versions/$slot/ruca-host" ]
    got=$(sha256sum -- "$host")
    [ "${got%% *}" = "$host_sha" ]
    identity_dir=$home/.ruca-host
    identity=$identity_dir/host.db
    if [ "$enroll" = yes ] && [ ! -d "$identity_dir" ]; then mkdir -m 700 -- "$identity_dir"; fi
    [ ! -L "$identity_dir" ] && [ -d "$identity_dir" ] && [ "$(stat -c %u:%a -- "$identity_dir")" = "$uid:700" ] || exit 1
    if [ "$enroll" = yes ] && [ ! -e "$identity" ] && [ ! -L "$identity" ]; then
        "$host" --identity-file "$identity" relay-identity >/dev/null
    fi
    [ ! -L "$identity" ] && [ -f "$identity" ] && [ "$(stat -c %u:%h -- "$identity")" = "$uid:1" ] || exit 1
    bits=$(stat -c %a -- "$identity")
    [ "$((0$bits & 077))" -eq 0 ]
    if [ "$enroll" = yes ]; then
        "$host" --identity-file "$identity" relay-identity
        IFS=' ' read -r confirm key rest
        [ "$confirm" = PIN ] && [ -z "$rest" ] && [ "${#key}" = 44 ] || exit 1
        case $key in *[!A-Za-z0-9/+=]*) exit 1 ;; esac
    fi
    cleanup
    trap - EXIT HUP INT TERM
    exec 9<&-
    exec "$host" --identity-file "$identity" --listen "$addr" --ssh-foreground-owner-key "$key"
fi

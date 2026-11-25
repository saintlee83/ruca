# Read the running host's private access link from this GNU/Linux login.
set -eu
PATH=/usr/bin:/bin
LC_ALL=C
export PATH LC_ALL
uid=$(id -u)
home=$(getent passwd "$uid" | cut -d: -f6)
case $home in /*) ;; *) exit 1 ;; esac
cd -P -- "$home/.ruca-host"
[ "$(pwd -P)" = "$home/.ruca-host" ] && [ "$(stat -c %u:%a .)" = "$uid:700" ] || exit 1
parent=$home
while :; do
    owner=$(stat -c %u -- "$parent")
    [ "$owner" = 0 ] || [ "$owner" = "$uid" ]
    bits=$(stat -c %a -- "$parent")
    [ "$((0$bits & 022))" -eq 0 ]
    [ "$parent" != / ] || break
    parent=$(dirname -- "$parent")
done
[ -f runtime.link ] && [ ! -L runtime.link ] || exit 1
exec 3<runtime.link
fd=/proc/self/fd/3
[ -f "$fd" ] && [ "$(stat -Lc %d:%i "$fd")" = "$(stat -c %d:%i runtime.link)" ] || exit 1
[ "$(stat -Lc %u:%h "$fd")" = "$uid:1" ] || exit 1
bits=$(stat -Lc %a "$fd")
[ "$((0$bits & 077))" -eq 0 ] && [ "$(stat -Lc %s "$fd")" -le 16384 ] || exit 1
printf 'RUCA-SSH-ATTACH/1 '
head -c 16385 <&3

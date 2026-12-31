# $UID, $EUID, $PPID, $SECONDS and $SHLVL are set (#367).
[ "$UID" -eq "$(id -u)" ] && echo uid
[ "$EUID" -eq "$(id -u)" ] && echo euid
[ "$PPID" -ge 0 ] && echo ppid
[ "$SECONDS" -lt 5 ] && echo seconds
SECONDS=100
[ "$SECONDS" -ge 100 ] && [ "$SECONDS" -lt 105 ] && echo assigned
echo "shlvl=$SHLVL"
env | grep -c '^SHLVL='
env | grep -c 'UID='

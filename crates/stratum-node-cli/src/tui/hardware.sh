# Fixed read-only transport. No host name, path or command comes from the UI.
# Open frames only on demand. Bound each read even if a file grows mid-poll.
export LC_ALL=C
dir=/var/lib/stratum-telemetry
[ -d /run/telemetry ] && dir=/run/telemetry
if [ "$activity" = 1 ] && [ -f "$dir/.activity" ] && [ ! -L "$dir/.activity" ]; then
    dd if="$dir/.activity" iflag=nofollow,nonblock bs=1 count=1 status=none >/dev/null
fi
n=0
for frame in "$dir"/*.json; do
    [ -f "$frame" ] && [ ! -L "$frame" ] || continue
    name=${frame##*/}
    name=${name%.json}
    case "$name" in ""|.*|*[!A-Za-z0-9._-]*) continue;; esac
    [ "${#name}" -le 16 ] || continue
    stamp=$(stat -c %Y "$frame" 2>/dev/null) || continue
    printf '%s\0%s\0' "$name" "$stamp"
    dd if="$frame" iflag=nofollow,nonblock bs=32768 count=1 status=none
    printf '\0'
    history="$dir/$name.history.jsonl"
    if [ -f "$history" ] && [ ! -L "$history" ]; then
        size=$(stat -c %s "$history") || size=0
        offset=$((size > 16384 ? size - 16384 : 0))
        dd if="$history" iflag=nofollow,nonblock,skip_bytes skip="$offset" bs=16384 count=1 status=none
    fi
    printf '\0'
    n=$((n+1))
    [ "$n" -lt 16 ] || break
done
[ "$n" = 0 ] || exit 0

# A Linux installation without a receiver can still show this host.
# Read aggregate counters only, with no process, login or interface names.
[ -r /proc/stat ] && [ -r /proc/meminfo ] || exit 0
sample() {
    awk '
        BEGIN {free=-1}
        FILENAME=="/proc/uptime" {t=$1}
        $1=="cpu" {for(i=2;i<=9;i++) ticks+=$i; idle=$5+$6}
        $1=="MemTotal:" {total=$2}
        $1=="MemAvailable:" {free=$2}
        FILENAME=="/proc/net/dev" && $1 ~ /:$/ && $1!="lo:" {has_net=1; net+=$2+$10}
        FILENAME=="/proc/diskstats" && $3 ~ /^(sd[a-z]+|vd[a-z]+|xvd[a-z]+|nvme[0-9]+n[0-9]+|mmcblk[0-9]+)$/ {has_disk=1; disk+=($6+$10)*512}
        END {printf "%.2f %.0f %.0f %.0f %.0f %.0f %.0f\n",t,ticks,idle,total,free,(has_disk?disk:-1),(has_net?net:-1)}
    ' /proc/uptime /proc/stat /proc/meminfo /proc/net/dev /proc/diskstats
}
printf '@linux\0%s\0' "$(date +%s)"
sample && sleep 0.25 && sample || exit 1
printf '\0\0'

#!/usr/bin/env bash
# Exercise real chooser input in an isolated terminal with no member keys.
set -euo pipefail
cd "$(dirname "$0")"
tmp=$(mktemp -d)
t() { tmux -S "$tmp/test" -f /dev/null "$@"; }
trap 't kill-server 2>/dev/null || true; rm -r -- "$tmp"' EXIT
export STRATUM_FLEET_DIR="$tmp"
for name in one two three; do
    cat > "$tmp/$name" <<'PROFILE'
#!/usr/bin/env bash
set -eu
stty raw -echo
echo "live-${0##*/}"
while IFS= read -r -N2 key; do
    case $key in
        $'\002d') echo "${0##*/}" >> "$STRATUM_FLEET_DIR/closed"; exit ;;
        $'\0023') echo "tab-three" ;;
        *) echo "bad-key"; exit 1 ;;
    esac
done
PROFILE
    chmod 700 "$tmp/$name"
done
wait_for() {
    for _ in {1..100}; do
        if t capture-pane -p | grep -F "$1" >/dev/null; then return; fi
        sleep .05
    done
    t capture-pane -p
    exit 1
}
t new-session -d -x 120 -y 30 -s test "$PWD/stratum-fleet" one two three
wait_for live-one
t send-keys C-b 3
wait_for tab-three
for pair in 1:two 2:three 0:one; do
    t send-keys C-b s
    wait_for '(2)'
    t send-keys "${pair%:*}"
    wait_for "live-${pair#*:}"
done
t send-keys C-b d
for _ in {1..100}; do
    if ! t has-session 2>/dev/null; then break; fi
    sleep .05
done
[[ $(cat "$tmp/closed") == "$(printf "one\ntwo\nthree\none")" ]] || { cat "$tmp/closed"; exit 1; }
echo 'Node picker, forwarded tab shortcut and clean detaches passed.'

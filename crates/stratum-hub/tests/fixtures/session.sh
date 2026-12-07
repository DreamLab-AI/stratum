#!/bin/sh
# A per-connection fixture: announces its own pid and that of a background
# process (in the same process group), then echoes its input.
sleep 300 </dev/null >/dev/null 2>&1 &
printf 'PIDS %s %s\n' "$$" "$!"
exec cat

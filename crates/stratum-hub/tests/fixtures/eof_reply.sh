#!/bin/sh
# A per-connection fixture that speaks only after its input ends: it reads to
# end of input, then writes one line and exits.
cat >/dev/null
printf 'bye\n'

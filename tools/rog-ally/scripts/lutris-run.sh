#!/usr/bin/env bash
# Lutris entry point for test runs: runs the package's run.sh with the same
# arguments, while memwatch.sh samples memory and save-run.sh saves the run
# afterwards. Both run in their own systemd user unit, outside the game's
# scope, so an OOM kill of the scope (systemd kills all of it) loses nothing.
# Lutris: set this as the Executable (arguments unchanged), and optionally
# LARP_RUN_LABEL=<label> in System options > Environment variables.
set -u
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
RUN_SH="${LARP_RUN_SH:-$HOME/Downloads/Larp/linux/run.sh}"
label="${LARP_RUN_LABEL:-run}"
interval="${LARP_MEMWATCH_INTERVAL:-15}"

# The watcher: sample until larp.exe is gone and this script has exited, then save.
watcher="$HERE/memwatch.sh $interval 2>/dev/null & mw=\$!; \
while kill -0 $$ 2>/dev/null; do sleep 2; done; \
for _ in \$(seq 20); do kill -0 \$mw 2>/dev/null || break; sleep 1; done; kill \$mw 2>/dev/null; \
'$HERE/save-run.sh' '$label' > '$HERE/last-save.txt' 2>&1"
if ! systemd-run --user --quiet --collect --unit "larp-memwatch-$$" /usr/bin/bash -c "$watcher" 2>/dev/null; then
  # No user systemd: run it here (lost if the scope is OOM-killed).
  bash -c "$watcher" &
fi

"$RUN_SH" "$@"

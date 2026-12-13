#!/usr/bin/env bash
# How a run of ally/run.sh ended, from what it left behind; and, for one the
# player stopped, a note of that in larp's crash marker, so that the next
# start is no safe mode (larp reads `ended=stopped`, apps/larp safe_mode.rs).
# Usage: how-ended.sh <start> [returned]
#   start     when the run started, in seconds since 1970
#   returned  what linux/run.sh returned; nothing if ally/run.sh was killed
#
# Steam and Lutris end the game's whole process tree, hard where it does not
# go within milliseconds: nothing in it is left to say so, larp least of all
# (under Wine the signal ends it unseen). A crash ends larp alone, and the
# scripts around it go on. So a stop is: the scripts were killed too, with
# no word of a crash from larp and none of the kernel's doing. All else
# counts as a crash.
set -u
start="${1:?usage: how-ended.sh <start> [returned]}"
returned="${2:-}"
log="${LARP_LINUX_LOG:?}"
marker="${LARP_LINUX_CACHE:?}/safe-mode.marker"

from_log() { sed 's/\x1b\[[0-9;]*m//g' "$log" 2>/dev/null | grep -aoE "$1" | tail -n 1; }

code="$(from_log '^\[larp exited with code -?[0-9]+' | grep -oE -- '-?[0-9]+$')"
crash="$(from_log 'unhandled exception.{0,60}|host GPU failure: .{0,80}|panicked at .{0,80}')"
kernel="$(journalctl -k --no-pager -o cat --since "@$start" 2>/dev/null |
  grep -E 'Killed process|amdgpu.*(GPU reset|ring .* timeout|Not enough memory for command submission)' | head -n 1)"

if [[ "$code" == 0 ]]; then
  echo 'closed in order'
elif [[ -n "$crash" ]]; then
  echo "crashed: $crash"
elif [[ -n "$code" ]]; then
  echo "crashed: exit code $code"
elif [[ -n "$kernel" ]]; then
  echo "ended by the kernel: $kernel"
else
  case "$returned" in
    # 128 + the signal from the shell, 256 - it from umu-run: 1, 2, 9, 15.
    ''|129|130|137|143|255|254|247|241)
      echo 'stopped from outside (Steam, Lutris, the end of the session)'
      if [[ "$(head -n 1 "$marker" 2>/dev/null)" == larp-safe-mode-marker=1 &&
            "$(stat -c %Y "$marker")" -ge "$start" ]] && ! grep -q '^ended=' "$marker"; then
        { cat "$marker"; echo 'ended=stopped'; } > "$marker.new" && mv "$marker.new" "$marker"
      fi
      ;;
    *) echo "failed: larp left no exit code, and linux/run.sh returned $returned" ;;
  esac
fi

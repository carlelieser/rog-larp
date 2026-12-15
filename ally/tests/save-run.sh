#!/usr/bin/env bash
# ally/tools/save-run.sh on a stand-in run: vkd3d-proton's log is kept beside
# play.log, and the card's fault it reports is in summary.txt. No game.
#
#   ./ally/tests/save-run.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
WORK="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$WORK"' EXIT

FAILED=0
check() {
  if [[ "$2" -eq 0 ]]; then printf 'ok: %s\n' "$1"; else printf 'FAIL: %s\n' "$1" >&2; FAILED=1; fi
}

printf '2026-12-15T05:04:28.2Z INFO start\n2026-12-15T05:15:31.4Z ERROR removed\n[larp exited with code -2005270523]\n' \
  > "$WORK/play.log"
printf '%s\n' '0108:err:d3d12_device_report_fault: Device lost observed, reporting faults.' \
  '0108:err:vkd3d_address_binding_tracker_check_va: Received fault in address 8002e0907000 @ 600.1 s. Scanning through address log ...' \
  > "$WORK/vkd3d.log"
LARP_LINUX_DATA="$WORK" ALLY_RUNS_DIR="$WORK/runs" "$REPO/ally/tools/save-run.sh" > /dev/null 2>&1
run="$(ls -d "$WORK"/runs/*/ | head -1)"
cmp -s "$WORK/vkd3d.log" "$run/vkd3d.log"
check "vkd3d's log is kept with the run" $?
grep -q 'Received fault in address 8002e0907000' "$run/summary.txt"
check "the card's fault is in the summary" $?

rm -rf "$WORK/runs" "$WORK/vkd3d.log"
LARP_LINUX_DATA="$WORK" ALLY_RUNS_DIR="$WORK/runs" "$REPO/ally/tools/save-run.sh" > /dev/null 2>&1
run="$(ls -d "$WORK"/runs/*/ | head -1)"
[[ ! -e "$run/vkd3d.log" ]] && ! grep -q "card's fault" "$run/summary.txt"
check "no vkd3d log, nothing of it" $?

exit "$FAILED"

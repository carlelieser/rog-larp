#!/usr/bin/env bash
# Saves a run: play.log, the memory over time (ally/tools/memwatch.sh), the kernel's
# kills for memory, and summary.txt of them.
# Usage: save-run.sh --watch <pid>    watch the run of that ally/run.sh, note how it
#                                     ended (how-ended.sh), then save it
#                                     (ALLY_RECORD=0: only the note)
#        save-run.sh [memwatch.tsv]   save the last run
set -u
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
data="${LARP_LINUX_DATA:-${XDG_DATA_HOME:-$HOME/.local/share}/larp}"
log="${LARP_LINUX_LOG:-$data/play.log}"
runs="${ALLY_RUNS_DIR:-$data/runs}"
mw="${1:-}"
ended=""
if [[ "$mw" == --watch ]]; then
  run="${2:?usage: save-run.sh --watch <pid>}"
  begun="$(date +%s)"
  mkdir -p "$runs"
  # ally/run.sh waits for this lock before it starts the next run.
  exec 9>> "${LARP_LINUX_CACHE:?}/ally-run.lock"
  flock 9
  watcher=""
  if [[ "${ALLY_RECORD:-1}" -ne 0 ]]; then
    mw="$runs/.memwatch-$run.tsv"
    "$HERE/memwatch.sh" "$mw" 2>/dev/null 9>&- &
    watcher=$!
  fi
  # The session ends (a shutdown, a logout): the run is being ended with it.
  leaving=0
  trap 'leaving=1' TERM
  # (By its command line: the process has its first thread's name, "main".)
  while kill -0 "$run" 2>/dev/null || pgrep -f '^"?[A-Z]:\\.*larp\.exe"? +run ' >/dev/null; do
    [[ "$leaving" -eq 0 || "$((leaving++))" -lt 25 ]] || break
    sleep 0.2
  done
  ended="$("$HERE/how-ended.sh" "$begun" "$(cat "$runs/.returned-$run" 2>/dev/null)")"
  rm -f "$runs/.returned-$run"
  echo "$ended"
  # (The next run starts this log anew.)
  kept="$runs/.play-$run.log"
  cp "$log" "$kept"
  log="$kept"
  exec 9>&-
  if [[ -z "$watcher" ]]; then
    rm "$kept"
    exit 0
  fi
  # (It ends by itself once larp.exe is gone.)
  for _ in $(seq 20); do kill -0 "$watcher" 2>/dev/null || break; sleep 1; done
  kill "$watcher" 2>/dev/null
fi
out="$runs/$(date +%Y%m%d-%H%M%S)"
mkdir -p "$out"
cp "$log" "$out/play.log"
# vkd3d-proton's own log (ally/common.sh ally_defaults): where the card faulted,
# what it read. The next run starts it anew.
vkd3d="$data/vkd3d.log"
[[ -s "$vkd3d" ]] && cp "$vkd3d" "$out/vkd3d.log"
if [[ -n "$ended" ]]; then
  rm "$log"
  log="$out/play.log"
fi
strip() { sed 's/\x1b\[[0-9;]*m//g' "$1"; }

start=$(strip "$log" | grep -m1 -oE '^[0-9T:-]+\.[0-9]+Z' || true)
end=$(strip "$log" | grep -oE '^[0-9T:-]+\.[0-9]+Z' | tail -1 || true)
# Kernel OOM kills from the run's time window (play.log times are UTC).
if [[ -n "$start" ]]; then
  journalctl -k --no-pager --since "$(date -u -d "${start%%.*}Z" '+%F %T') UTC" --until "$(date -u -d "${end%%.*}Z + 2 min" '+%F %T') UTC" 2>/dev/null \
    | grep -E 'Killed process|Free swap|global_oom' > "$out/oom.txt" || true
fi

{
  echo "== $start .. $end"
  strip "$log" | grep -E '^(larp|exe) '
  strip "$log" | grep -qE '^SAFE MODE' && echo "SAFE MODE: streaming held at 2000 MB; not comparable with a normal run"
  strip "$log" | grep -E '^launch' | cut -c1-400
  strip "$log" | grep -oE 'memory architecture uma=[a-z]+.*source="[^"]+"' | head -1
  strip "$log" | grep -oE 'dstorage: workers.*|host copy: single-copy UMA mode active' | sort -u
  echo "-- time      private MB  host copies MB   system commit"
  strip "$log" | grep 'larp_gpu::shadow: memory: process' \
    | sed -E 's/^[0-9-]+T([0-9:]+)\..*process ([0-9]+) MB private.*host copies of title memory [0-9]+ alive ([0-9]+) MB.*system commit ([0-9]+ of [0-9]+ MB).*/\1  \2  \3  \4/' \
    | awk '{printf "   %s  %8s  %13s     %s %s %s\n",$1,$2,$3,$4,$5,$6}'
  echo "-- title memory vs process (MB):"
  strip "$log" | grep "title memory: the title's own beside" \
    | sed -E 's/^[0-9-]+T([0-9:]+)\..*title_mb=([0-9]+) reservations_mb=([0-9]+) heap_mb=([0-9]+) physical_mb=([0-9]+) process_mb=([0-9]+) not_title_mb=([0-9]+) resident_mb=([0-9]+).*/   \1  title \2 (reserv \3, heap \4, phys \5)  process \6  not-title \7  resident \8/'
  echo "-- streaming refusals (per 60 s):"
  strip "$log" | grep -oE 'streamed memory: [0-9]+ refusals of [0-9.]+ MB' | tail -3 | sed 's/^/   /'
  echo "-- fps (last 3 reports):"
  strip "$log" | grep -oE 'INFO larp_gpu::host: [0-9.]+ fps' | tail -3 | sed 's/^.*: /   /'
  echo "-- ending: $ended"
  strip "$log" | grep -E 'unhandled exception|larp exited' | sort -u | sed 's/^/   /'
  [[ -s "$out/oom.txt" ]] && sed 's/^/   /' "$out/oom.txt"
  [[ -s "$out/oom.txt" ]] || strip "$log" | grep -qE 'larp exited|unhandled' || echo "   log ends with no exit line (killed? check journalctl -k)"
  if [[ -s "$out/vkd3d.log" ]] && grep -qiE 'fault|device lost' "$out/vkd3d.log"; then
    echo "-- the card's fault (vkd3d.log):"
    grep -iE -A12 'Received fault|Reporting faults|device lost' "$out/vkd3d.log" | head -60 | sed 's/^/   /'
  fi
  if [[ -s "$mw" ]]; then
    mv "$mw" "$out/memwatch.tsv"
    echo "-- memwatch (MB; first, then every 4th sample, then last):"
    awk 'NR==1 || NR==2 || (NR-2)%4==0 {print; last=NR; next} {l=$0} END{if (l) print l}' "$out/memwatch.tsv" | column -t | sed 's/^/   /'
  fi
} | tee "$out/summary.txt"
echo "saved to $out"

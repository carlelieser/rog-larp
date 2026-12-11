#!/usr/bin/env bash
# Sample where memory goes while larp runs: larp.exe's mappings by kind
# (/proc/<pid>/smaps), the GPU's carve-out and GTT use (amdgpu sysfs), and
# system RAM/swap. One line every INTERVAL seconds until larp.exe exits.
# Usage: memwatch.sh [interval_s]   (start before or after launching the game)
# Output: ~/src/larp-testing/memwatch-<time>.tsv  (save-run.sh picks up the newest)
set -u
interval="${1:-15}"
out="$HOME/src/larp-testing/memwatch-$(date +%Y%m%d-%H%M%S).tsv"
dev="$(ls -d /sys/class/drm/card*/device 2>/dev/null | while read -r d; do [[ -f $d/mem_info_gtt_used ]] && echo "$d" && break; done)"
mb() { echo $(( $1 >> 20 )); }

find_pid() {  # the larp.exe process with the most resident memory
  local best="" bestrss=0 p rss
  for p in $(pgrep -f 'larp\.exe' 2>/dev/null); do
    rss=$(awk '/^VmRSS/{print $2}' /proc/$p/status 2>/dev/null) || continue
    [[ -n "$rss" && "$rss" -gt "$bestrss" ]] && best=$p && bestrss=$rss
  done
  echo "$best"
}

printf 'time\tpid\tanon_rss\tanon_swap\tgpu_map_rss\tshmem_rss\tshmem_swap\tfile_rss\ttotal_rss\ttotal_swap\tvram_used\tgtt_used\tmem_avail\tswap_free\tshmem_sys\n' > "$out"
echo "memwatch: waiting for larp.exe; writing $out" >&2
seen=0
while :; do
  pid="${MEMWATCH_PID:-$(find_pid)}"
  if [[ -z "$pid" ]]; then
    [[ $seen -eq 1 ]] && { echo "memwatch: larp.exe gone; $out" >&2; exit 0; }
    sleep 2; continue
  fi
  seen=1
  # Classify each mapping by its header line; sum Rss and Swap (kB) per class.
  line="$(awk '
    /^[0-9a-f]+-[0-9a-f]+ / { path = (NF >= 6) ? $6 : "";
      if (path == "" || path ~ /^\[(heap|stack|anon)/) cls = "anon";
      else if (path ~ /^\/dev\/dri\// || path ~ /^anon_inode:(drm|dmabuf|i915|amdgpu)/ || path ~ /dmabuf/) cls = "gpu";
      else if (path ~ /^\/memfd:|^\/dev\/shm\/|^\/SYSV|\(deleted\)$|^\/dev\/zero/) cls = "shm";
      else cls = "file"; next }
    /^Rss:/  { rss[cls] += $2 }
    /^Swap:/ { swp[cls] += $2 }
    END { tr = rss["anon"]+rss["gpu"]+rss["shm"]+rss["file"]; ts = swp["anon"]+swp["gpu"]+swp["shm"]+swp["file"];
      printf "%d\t%d\t%d\t%d\t%d\t%d\t%d\t%d", rss["anon"]/1024, swp["anon"]/1024, rss["gpu"]/1024, rss["shm"]/1024, swp["shm"]/1024, rss["file"]/1024, tr/1024, ts/1024 }
  ' /proc/$pid/smaps 2>/dev/null)" || { sleep 1; continue; }
  [[ -n "$line" ]] || { sleep 1; continue; }
  vram=$(mb "$(cat $dev/mem_info_vram_used 2>/dev/null || echo 0)")
  gtt=$(mb "$(cat $dev/mem_info_gtt_used 2>/dev/null || echo 0)")
  read -r avail sfree shm < <(awk '/^MemAvailable/{a=$2}/^SwapFree/{s=$2}/^Shmem:/{h=$2}END{print int(a/1024), int(s/1024), int(h/1024)}' /proc/meminfo)
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$(date -u +%H:%M:%S)" "$pid" "$line" "$vram" "$gtt" "$avail" "$sfree" "$shm" >> "$out"
  sleep "$interval"
done

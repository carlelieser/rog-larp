# shellcheck shell=bash
# shellcheck disable=SC2034 # (used by the scripts that source this)
# The ROG Ally's part of the scripts (RC71L: Z1 Extreme, Radeon 780M, 16 GB
# shared by the CPU and the card), on top of linux/common.sh. Sourced by
# ally/build.sh, ally/setup.sh and ally/run.sh.
#
# The scripts' own variables are named ALLY_, not LARP_: larp counts every
# LARP_ variable it does not know into the identity of its pipeline list, and
# a new one makes it build that list again.

ALLY_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
LINUX_DIR="$(cd "$ALLY_DIR/../linux" && pwd -P)"
# shellcheck source=/dev/null
source "$LINUX_DIR/common.sh"

# Swap on disk behind Bazzite's zram, which holds at most half of the memory:
# in the world the game and the system take about 19.5 GB, zram alone ends at
# about 17.4, and there the kernel kills the game.
ALLY_SWAPFILE="${ALLY_SWAPFILE:-/var/swap/swapfile}"
ALLY_SWAP_GB=8
# Below zram's 100: the disk takes only what zram has no room for.
ALLY_SWAP_PRIORITY=10

# The card's own share of the memory (the UMA frame buffer, in the BIOS). With 6
# or 8 GB the rest is too little for the game.
ALLY_VRAM_MB=4096

# What each run is saved under: its log, its memory by the quarter minute.
ally_runs_dir() {
  printf '%s\n' "${ALLY_RUNS_DIR:-$LARP_LINUX_DATA/runs}"
}

ally_is_ally() {
  grep -q 'RC71L' "${ALLY_DMI:-/sys/class/dmi/id}/product_name" 2>/dev/null
}

# The card's own memory in MB; nothing where no card says.
ally_vram_mb() {
  local f
  for f in "${ALLY_DRM:-/sys/class/drm}"/card*/device/mem_info_vram_total; do
    [[ -r "$f" ]] || continue
    printf '%s\n' "$(( $(<"$f") >> 20 ))"
    return 0
  done
}

ally_swap_active() {
  awk -v f="$ALLY_SWAPFILE" '$1 == f { found = 1 } END { exit !found }' "${ALLY_PROC_SWAPS:-/proc/swaps}"
}

# The environment larp runs with on the Ally, for what neither the caller nor
# linux.env set (call after larp_load_config).
ally_defaults() {
  # The card shares the PC's memory; larp does not see it by itself under
  # Proton. Turns on one copy of streamed data, allocators that give their
  # memory back, and a streaming budget that follows the free memory.
  export LARP_UMA="${LARP_UMA:-1}"
  # Small copies share heaps (the default with LARP_UMA). Apart, they grew
  # the card's shared memory by about 60 MB a minute until the session ended.
  export LARP_PACK_COPIES="${LARP_PACK_COPIES:-1}"
  # The title is told its own memory, not all that larp has.
  export LARP_TITLE_MEMORY="${LARP_TITLE_MEMORY:-title}"
  # linux/run.sh goes by the CPU's 16 threads: 10 workers and 128 MB.
  export LARP_DSTORAGE_WORKERS="${LARP_DSTORAGE_WORKERS:-4}"
  export LARP_DSTORAGE_STAGING_MB="${LARP_DSTORAGE_STAGING_MB:-32}"
  # The screen's 1080p out of 960x544, by the lighter model of FSR 4.
  export LARP_RESOLUTION="${LARP_RESOLUTION:-1080p}"
  export LARP_UPSCALER_SCALE="${LARP_UPSCALER_SCALE:-performance}"
  export LARP_FSR_MODEL="${LARP_FSR_MODEL:-lite}"
  # The memory of each pool in the log. The card's times stay off: taking
  # them costs the card time of its own.
  export LARP_MEMORY_LINE="${LARP_MEMORY_LINE:-1}"
  export LARP_CARD_TIMES="${LARP_CARD_TIMES:-0}"
}

# options.ini in the package folder, read as bin/launch.ps1 reads it on Windows:
# `key = value` lines, `;` or `#` starts a comment, keys and values are
# case-insensitive. Known keys: frame_rate (30, 40 or 60) and stream_budget
# (default or a number of MB). A key this version does not know is skipped
# with a warning, as on Windows; a bad value is an error.
# Sets LARP_OPT_FRAME_RATE and LARP_OPT_STREAM_BUDGET ("" when the file does
# not set them). Returns 1 on a bad value.
larp_read_options() {
  local ini="$1" line t k v
  LARP_OPT_FRAME_RATE=""
  LARP_OPT_STREAM_BUDGET=""
  [[ -f "$ini" ]] || return 0
  while IFS= read -r line || [[ -n "$line" ]]; do
    line="${line%$'\r'}"
    t="${line%%[;#]*}"
    t="$(printf '%s' "$t" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')"
    [[ -n "$t" ]] || continue
    if [[ "$t" != *=* ]]; then
      printf 'warning: %s: skipped, not an option of this version: %s\n' "$ini" "$line" >&2
      continue
    fi
    k="$(printf '%s' "${t%%=*}" | sed -e 's/[[:space:]]*$//' | tr '[:upper:]' '[:lower:]')"
    v="$(printf '%s' "${t#*=}" | sed -e 's/^[[:space:]]*//' | tr '[:upper:]' '[:lower:]')"
    case "$k" in
      frame_rate) LARP_OPT_FRAME_RATE="$v" ;;
      stream_budget) LARP_OPT_STREAM_BUDGET="$v" ;;
      *) printf 'warning: %s: skipped, not an option of this version: %s\n' "$ini" "$line" >&2 ;;
    esac
  done < "$ini"
  if [[ -n "$LARP_OPT_FRAME_RATE" && ! "$LARP_OPT_FRAME_RATE" =~ ^(30|40|60)$ ]]; then
    printf 'error: %s: frame_rate is 30, 40 or 60, not %s\n' "$ini" "$LARP_OPT_FRAME_RATE" >&2
    return 1
  fi
  if [[ -n "$LARP_OPT_STREAM_BUDGET" && ! "$LARP_OPT_STREAM_BUDGET" =~ ^(default|[1-9][0-9]{0,6})$ ]]; then
    printf 'error: %s: stream_budget is default or a number of MB (as 2000), not %s\n' "$ini" "$LARP_OPT_STREAM_BUDGET" >&2
    return 1
  fi
  [[ "$LARP_OPT_STREAM_BUDGET" == "default" ]] && LARP_OPT_STREAM_BUDGET=""
  return 0
}

# Whether the larp arguments "$@" give `name`, as `name value` or `name=value`.
ally_args_have() {
  local name="$1" a
  shift
  for a in "$@"; do
    [[ "$a" == "$name" || "$a" == "$name="* ]] && return 0
  done
  return 1
}

# Where larp looks for the user's own Lossless.dll (the frame generator LSFG).
ally_lsfg_dll() {
  printf '%s/bin/lsfg/Lossless.dll\n' "$(larp_repo_root)"
}

# Steam's folder of Lossless Scaling in any of its libraries; "" without one.
ally_steam_lossless() {
  local vdf library
  for vdf in "$HOME/.local/share/Steam" "$HOME/.steam/steam" "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam"; do
    vdf="$vdf/steamapps/libraryfolders.vdf"
    [[ -f "$vdf" ]] || continue
    while IFS= read -r library; do
      if [[ -f "$library/steamapps/common/Lossless Scaling/Lossless.dll" ]]; then
        printf '%s\n' "$library/steamapps/common/Lossless Scaling"
        return 0
      fi
    done < <(sed -n 's/^[[:space:]]*"path"[[:space:]]*"\(.*\)"[[:space:]]*$/\1/p' "$vdf")
  done
}

# Copies Lossless.dll out of `from` (the folder, the zip or the file itself) to
# where larp looks for it. Nothing of it is run.
ally_copy_lossless() {
  local from="$1" to entry
  to="$(ally_lsfg_dll)"
  if [[ ! -f "${to%/lsfg/*}/larp.exe" ]]; then
    printf 'error: no larp.exe in %s to put Lossless.dll beside.\n' "${to%/lsfg/*}" >&2
    return 1
  fi
  [[ -d "$from" ]] && from="$from/Lossless.dll"
  if [[ ! -f "$from" ]]; then
    printf 'error: no such file: %s\n' "$from" >&2
    return 1
  fi
  mkdir -p "${to%/*}"
  case "${from,,}" in
    *.zip)
      entry="$(unzip -Z1 "$from" | grep -m1 -E '(^|/)Lossless\.dll$' || true)"
      if [[ -z "$entry" ]]; then
        printf 'error: no Lossless.dll in %s\n' "$from" >&2
        return 1
      fi
      unzip -p "$from" "$entry" > "$to.part"
      ;;
    *) cp "$from" "$to.part" ;;
  esac
  mv "$to.part" "$to"
}

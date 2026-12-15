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

# The Proton the Ally is played with, fetched where there is none that fits.
ALLY_PROTON='GE-Proton11-17-x86_64'
ALLY_PROTON_URL="https://github.com/GloriousEggroll/proton-ge-custom/releases/download/GE-Proton11-17/$ALLY_PROTON.tar.gz"
ALLY_PROTON_SHA256='2ea856b78585da26858095001c2f41daae4b418c024d26aa752e7b260fe94c78'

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
  # ALLY_VKD3D_FAULT=1: when the card faults, vkd3d-proton names the memory
  # it read and when that was freed (`fault`: the driver's fault report and a
  # log of the memory bound and freed, kept all session), in its own log,
  # which each saved run keeps (tools/save-run.sh); play.log has the removal
  # alone. Off by default: the log costs each binding and freeing of memory,
  # for an event that is rare, and the option changes vkd3d-proton's shader
  # interface key: the pipelines' blobs are another folder's, compiled again
  # (measured: blobs-d598... before, blobs-2c0e5... with it, a cold start). Beside what linux/run.sh would set (the
  # pipeline library, unless LARP_PIPELINE_BLOBS turns the blobs off); a
  # VKD3D_CONFIG of the caller's is left as it is.
  if [[ "${ALLY_VKD3D_FAULT:-0}" == 1 ]]; then
    if [[ -z "${VKD3D_CONFIG:-}" ]]; then
      local blobs="${LARP_PIPELINE_BLOBS:-1}"
      if [[ "${blobs,,}" == 0 || "${blobs,,}" == off ]]; then
        export VKD3D_CONFIG=fault
      else
        export VKD3D_CONFIG=pipeline_library_app_cache,fault
      fi
    fi
    export VKD3D_DEBUG="${VKD3D_DEBUG:-err}"
    if [[ -z "${VKD3D_LOG_FILE:-}" ]]; then
      export VKD3D_LOG_FILE
      VKD3D_LOG_FILE="$(larp_to_wine_path "$(ally_vkd3d_log)")"
    fi
  fi
}

# vkd3d-proton's log of the run (ally_defaults), a new one at each start.
ally_vkd3d_log() {
  printf '%s\n' "${LARP_LINUX_DATA:?}/vkd3d.log"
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

# The larp.exe linux/run.sh starts: the checkout's own build, else the package's.
# Where there is neither, the one a build makes.
ally_larp_exe() {
  local root built
  root="$(larp_repo_root)"
  built="$root/target/x86_64-pc-windows-msvc/release/larp.exe"
  if [[ ! -f "$built" && -f "$root/bin/larp.exe" ]]; then
    built="$root/bin/larp.exe"
  fi
  printf '%s\n' "$built"
}

# Where larp looks for the user's own Lossless.dll (the frame generator LSFG).
ally_lsfg_dll() {
  local exe
  exe="$(ally_larp_exe)"
  printf '%s/lsfg/Lossless.dll\n' "${exe%/*}"
}

# The game's settings, which F10 changes.
ally_settings_file() {
  printf '%s/data/7952987A/settings.ini\n' "$LARP_LINUX_DATA"
}

# The Proton linux/run.sh takes, where it is one for the Ally: with FSR 4, and
# with the shader translation the game needs. Fails, with nothing, on another.
ally_proton() {
  local dir
  dir="$(larp_find_proton 2>/dev/null)" || return 1
  if [[ -z "${PROTONPATH:-}" ]] && ! larp_proton_has_fsr4 "$dir"; then
    return 1
  fi
  printf '%s\n' "$dir"
}

ally_fetch_proton() {
  local tools="$HOME/.local/share/Steam/compatibilitytools.d" tmp
  mkdir -p "$tools"
  tmp="$(mktemp -d "$tools/.larp-XXXXXX")"
  if curl -fL --retry 3 --progress-bar "$ALLY_PROTON_URL" -o "$tmp/proton.tar.gz" &&
    printf '%s  %s\n' "$ALLY_PROTON_SHA256" "$tmp/proton.tar.gz" | sha256sum -c --quiet - &&
    tar -xzf "$tmp/proton.tar.gz" -C "$tmp" &&
    mv -T "$tmp/$ALLY_PROTON" "$tools/$ALLY_PROTON"; then
    rm -rf "$tmp"
    return 0
  fi
  rm -rf "$tmp"
  printf 'error: could not fetch %s.\n' "$ALLY_PROTON" >&2
  return 1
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

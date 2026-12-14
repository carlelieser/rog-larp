#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
# shellcheck source=/dev/null
source "$SCRIPT_DIR/common.sh"

usage() {
  cat <<'EOF'
Usage: ally/setup.sh [options]

Prepares a ROG Ally (RC71L) for larp, start to end:
  - 8 GB of swap on disk, kept across restarts (asks for your password once)
  - larp.exe, built here where there is none (ally/build.sh)
  - a Proton that runs the game, fetched where there is none (600 MB)
  - the settings the Ally is played with (ally/settings.ini), where larp has
    none yet
  - where you have Lossless Scaling, its Lossless.dll beside larp.exe, for the
    frame generator LSFG
  - what linux/setup.sh does, but for the native d3dcompiler_47.dll: it
    switches on larp's own ray tracing passes, which the Ally runs without.
    --force-d3dcompiler installs it.
Safe to run again: what is in place already stays as it is.

Options:
  --check                  Say what is in place, change nothing
  --skip-swap              Leave the swap alone
  --skip-build             Do not build larp.exe
  --skip-proton            Do not fetch a Proton
  --lossless-scaling PATH  Your Lossless Scaling, for the frame generator LSFG:
                           its folder, its zip or its Lossless.dll. Without
                           this, Steam's own copy where it is installed
  --any-device             Go on where the hardware is not an RC71L
  -h, --help               Show this help message
All others are linux/setup.sh's (linux/setup.sh --help).
EOF
}

CHECK=0
SKIP_SWAP=0
SKIP_BUILD=0
SKIP_PROTON=0
ANY_DEVICE=0
LOSSLESS=""
ARGS=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --check) CHECK=1; ARGS+=("$1") ;;
    --skip-swap) SKIP_SWAP=1 ;;
    --skip-build) SKIP_BUILD=1 ;;
    --skip-proton) SKIP_PROTON=1 ;;
    --lossless-scaling)
      if [[ -z "${2:-}" ]]; then printf 'error: --lossless-scaling needs a path.\n' >&2; exit 1; fi
      LOSSLESS="$2"
      shift
      ;;
    --any-device) ANY_DEVICE=1 ;;
    -h|--help) usage; exit 0 ;;
    *) ARGS+=("$1") ;;
  esac
  shift
done

larp_load_config "$(larp_repo_root)"
unit="$(systemd-escape --path --suffix=swap "$ALLY_SWAPFILE")"
unit_file="${ALLY_UNIT_DIR:-/etc/systemd/system}/$unit"
vram="$(ally_vram_mb)"

swap_kept() {
  [[ -f "$unit_file" ]] && systemctl is-enabled --quiet "$unit"
}

if [[ "$CHECK" -eq 1 ]]; then
  printf 'ROG Ally setup check\n'
  printf '  device:      %s\n' "$(ally_is_ally && echo 'ROG Ally RC71L' || echo 'NOT an RC71L')"
  printf '  card memory: %s MB (BIOS, UMA frame buffer; wanted: %s)\n' "${vram:-unknown}" "$ALLY_VRAM_MB"
  printf '  disk swap:   %s, %s\n' \
    "$(ally_swap_active && echo "on ($ALLY_SWAPFILE)" || echo 'OFF')" \
    "$(swap_kept && echo 'comes back after a restart' || echo 'GONE after a restart')"
  exe="$(ally_larp_exe)"
  printf '  larp.exe:    %s\n' "$([[ -f "$exe" ]] && echo "$exe" || echo 'MISSING (setup builds it)')"
  printf '  Proton:      %s\n' "$(ally_proton || echo "NONE THAT FITS (setup fetches $ALLY_PROTON)")"
  printf '  settings:    %s\n' "$([[ -f "$(ally_settings_file)" ]] && echo 'your own (F10)' || echo "NONE YET (setup puts the Ally's)")"
  marker="$LARP_LINUX_CACHE/safe-mode.marker"
  if [[ -f "$marker" ]] && ! grep -qx 'ended=stopped' "$marker"; then
    printf '  next start:  SAFE MODE (the last run crashed): streaming held at 2000 MB\n'
  else
    printf '  next start:  normal\n'
  fi
  printf '  LSFG:        %s\n' "$([[ -f "$(ally_lsfg_dll)" ]] && echo 'Lossless.dll in place' || echo 'no Lossless.dll (see --lossless-scaling)')"
  exec "$LINUX_DIR/setup.sh" "${ARGS[@]}"
fi

if ! ally_is_ally && [[ "$ANY_DEVICE" -eq 0 ]]; then
  printf 'error: this is not a ROG Ally RC71L; use linux/setup.sh, or pass --any-device.\n' >&2
  exit 1
fi

if [[ -n "$vram" && "$vram" -ne "$ALLY_VRAM_MB" ]]; then
  printf 'warning: the card has %s MB to itself; set the UMA frame buffer to 4G in the BIOS (volume down while switching on).\n' "$vram" >&2
fi

# As root: the swap file, its SELinux label (systemd may not switch on a file
# labelled otherwise) and the unit that switches it on at every start.
make_swap() {
  sudo bash -s -- "$ALLY_SWAPFILE" "$ALLY_SWAP_GB" "$ALLY_SWAP_PRIORITY" "$unit" "$unit_file" <<'EOF'
set -euo pipefail
file="$1" gb="$2" priority="$3" unit="$4" unit_file="$5"
dir="$(dirname "$file")"
mkdir -p "$dir"
if [[ ! -e "$file" ]]; then
  echo "Making $gb GB of swap at $file..."
  if [[ "$(stat -f -c %T "$dir")" == btrfs ]]; then
    btrfs filesystem mkswapfile --size "${gb}g" "$file"
  else
    (umask 077 && dd if=/dev/zero of="$file" bs=1M count="$((gb * 1024))" status=none)
    mkswap "$file" >/dev/null
  fi
elif [[ "$(blkid -p -s TYPE -o value "$file")" != swap ]]; then
  echo "error: $file is there and is no swap file; it is left as it is." >&2
  exit 1
fi
if command -v selinuxenabled >/dev/null && selinuxenabled; then
  semanage fcontext -a -t swapfile_t "$file" 2>/dev/null || semanage fcontext -m -t swapfile_t "$file"
  restorecon -F "$file"
fi
cat > "$unit_file" <<UNIT
[Unit]
Description=Swap on disk for larp (ally/setup.sh)

[Swap]
What=$file
Priority=$priority

[Install]
WantedBy=swap.target
UNIT
systemctl daemon-reload
systemctl enable --now "$unit"
EOF
}

if [[ "$SKIP_SWAP" -eq 0 ]]; then
  if ally_swap_active && swap_kept; then
    printf 'Swap on disk: in place (%s).\n' "$ALLY_SWAPFILE"
  else
    printf 'Swap on disk: %s, switched on at every start. This needs your password.\n' "$ALLY_SWAPFILE"
    make_swap
    ally_swap_active || { printf 'error: %s is not on after its setup; see: systemctl status %s\n' "$ALLY_SWAPFILE" "$unit" >&2; exit 1; }
    printf 'Swap on disk: on.\n'
  fi
fi

if [[ ! -f "$(ally_larp_exe)" ]]; then
  if [[ "$SKIP_BUILD" -eq 1 ]]; then
    printf 'warning: no larp.exe; build it with %s/build.sh, then run this again.\n' "$SCRIPT_DIR" >&2
  else
    printf 'larp.exe: building it, with the tools for it first.\n'
    "$SCRIPT_DIR/build.sh" --make-box --check-deps
    "$SCRIPT_DIR/build.sh"
  fi
fi

if [[ "$SKIP_PROTON" -eq 0 ]] && ! ally_proton > /dev/null; then
  printf 'Proton: fetching %s...\n' "$ALLY_PROTON"
  ally_fetch_proton
fi

settings="$(ally_settings_file)"
if [[ ! -e "$settings" ]]; then
  mkdir -p "${settings%/*}"
  cp "$SCRIPT_DIR/settings.ini" "$settings"
  printf "Settings: the Ally's, in %s.\\n" "$settings"
fi

if [[ -z "$LOSSLESS" && -f "$(ally_larp_exe)" && ! -f "$(ally_lsfg_dll)" ]]; then
  LOSSLESS="$(ally_steam_lossless)"
fi
if [[ -n "$LOSSLESS" ]]; then
  ally_copy_lossless "$LOSSLESS"
  printf 'LSFG: %s in place.\n' "$(ally_lsfg_dll)"
fi

if ! ally_args_have --force-d3dcompiler "${ARGS[@]}"; then
  ARGS+=(--skip-d3dcompiler)
fi

exec "$LINUX_DIR/setup.sh" "${ARGS[@]}"

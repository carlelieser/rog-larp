#!/usr/bin/env bash
# ally/setup.sh's swap on disk, with stand-ins for sudo and what it runs: made
# once, kept over restarts, left alone where it is in place, and a file that
# is no swap never written over. Nothing of the system is touched.
#
#   ./ally/tests/setup-swap.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
WORK="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$WORK"' EXIT

FAILED=0
ok() {
  local what="$1"
  shift
  if "$@" >/dev/null 2>&1; then
    printf 'ok: %s\n' "$what"
  else
    printf 'FAIL: %s\n%s\n' "$what" "${out:-}" >&2
    FAILED=1
  fi
}
# shellcheck disable=SC2329 # (called through ok)
no() { ! "$@"; }

mkdir -p "$WORK/pkg/linux" "$WORK/pkg/bin" "$WORK/bin" "$WORK/units" "$WORK/dmi" "$WORK/drm/card1/device" "$WORK/home"
cp -r "$REPO/ally" "$WORK/pkg/"
cp "$REPO/linux/common.sh" "$WORK/pkg/linux/"
printf '#!/bin/sh\necho "linux setup: $*"\n' > "$WORK/pkg/linux/setup.sh"
touch "$WORK/pkg/bin/larp.exe"
echo 'ROG Ally RC71L' > "$WORK/dmi/product_name"
echo 4294967296 > "$WORK/drm/card1/device/mem_info_vram_total"
SWAP="$WORK/swap/swapfile"
UNIT="$WORK/units/$(systemd-escape --path --suffix=swap "$SWAP")"

# The stand-ins note their calls in $WORK/calls; `systemctl enable --now`
# switches the swap on.
stub() { printf '#!/usr/bin/env bash\necho "%s $*" >> "%s/calls"\n%s\n' "$1" "$WORK" "$2" > "$WORK/bin/$1"; }
stub sudo 'exec "$@"'
stub stat 'echo btrfs'
# shellcheck disable=SC2016 # (the stand-in's own arguments)
stub btrfs 'echo swap > "${@: -1}"'
# shellcheck disable=SC2016
stub blkid 'cat "${@: -1}"'
stub selinuxenabled ''
stub semanage ''
stub restorecon ''
# shellcheck disable=SC2016
stub systemctl 'case "$1" in
  is-enabled) [[ -f "'"$WORK"'/enabled" ]] ;;
  enable) touch "'"$WORK"'/enabled"; echo "'"$SWAP"' file 8388604 0 10" >> "'"$WORK"'/swaps" ;;
esac'
chmod +x "$WORK"/bin/* "$WORK/pkg/linux/setup.sh"
zram() { echo '/dev/zram0 partition 5958140 0 100' > "$WORK/swaps"; }

setup() {
  : > "$WORK/calls"
  out="$(env -i PATH="$WORK/bin:$PATH" HOME="$WORK/home" LARP_LINUX_CONFIG=/dev/null ALLY_SWAPFILE="$SWAP" \
    ALLY_UNIT_DIR="$WORK/units" ALLY_DMI="$WORK/dmi" ALLY_DRM="$WORK/drm" ALLY_PROC_SWAPS="$WORK/swaps" \
    "$WORK/pkg/ally/setup.sh" --skip-build --skip-proton "$@" 2>&1)"
}

zram
setup --check
ok "--check says it is off" grep -q 'disk swap: *OFF, GONE after a restart' <<<"$out"
ok "--check changes nothing" no grep -q '^sudo' "$WORK/calls"

setup --skip-fsr
ok "8 GB made" grep -q "^btrfs filesystem mkswapfile --size 8g $SWAP" "$WORK/calls"
ok "labelled for SELinux" grep -q "^restorecon -F $SWAP" "$WORK/calls"
ok "the unit names it, below zram" grep -qx "What=$SWAP" "$UNIT"
ok "the unit's priority" grep -qx 'Priority=10' "$UNIT"
ok "on at every start" grep -q '^systemctl enable --now' "$WORK/calls"
ok "then linux/setup.sh, with its options" grep -q '^linux setup: --skip-fsr --skip-d3dcompiler$' <<<"$out"

setup
ok "in place: not touched again" no grep -q '^sudo' "$WORK/calls"
setup --check
ok "--check says it is on and stays" grep -q 'disk swap: *on (.*), comes back after a restart' <<<"$out"

# After a restart without the unit (the file made by hand before).
zram
rm "$WORK/enabled" "$UNIT"
setup
ok "a swap file there is kept" no grep -q '^btrfs' "$WORK/calls"
ok "and switched on" grep -q '^systemctl enable --now' "$WORK/calls"

zram
rm "$WORK/enabled" "$UNIT"
echo 'holiday pictures' > "$SWAP"
setup
ok "a file that is no swap is refused" grep -q 'is no swap file' <<<"$out"
ok "and left as it is" grep -qx 'holiday pictures' "$SWAP"
ok "with no unit for it" no test -e "$UNIT"

setup --skip-swap
ok "--skip-swap goes on without" grep -q '^linux setup:' <<<"$out"
setup --skip-swap --force-d3dcompiler
ok "--force-d3dcompiler is kept" grep -q '^linux setup: --force-d3dcompiler$' <<<"$out"
echo 'Other device' > "$WORK/dmi/product_name"
setup --skip-swap
ok "another device is refused" grep -q 'not a ROG Ally' <<<"$out"

exit "$FAILED"

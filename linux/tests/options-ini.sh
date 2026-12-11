#!/usr/bin/env bash
# Tests that linux/run.sh reads the package's options.ini as bin/launch.ps1
# does on Windows (linux/common.sh: larp_read_options): stream_budget becomes
# --stream-budget, frame_rate sets LARP_FRAME_RATE, and what the user passes
# or sets in the environment still wins. Runs run.sh --print-env on a fake
# package: no Proton launch, no game.
#
#   ./linux/tests/options-ini.sh
#
# LINUX_SRC=<dir with run.sh and common.sh> tests another copy of the scripts.
set -uo pipefail

TESTS_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
LINUX_SRC="${LINUX_SRC:-$TESTS_DIR/..}"

WORK="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$WORK"' EXIT

FAILED=0
check() {
  local what="$1" pattern="$2" output="$3"
  if grep -qE -- "$pattern" <<<"$output"; then
    printf 'ok: %s\n' "$what"
  else
    printf 'FAIL: %s\n  wanted: %s\n  output:\n%s\n' "$what" "$pattern" "$output" >&2
    FAILED=1
  fi
}

PKG="$WORK/Larp"
mkdir -p "$PKG/bin" "$PKG/game" "$PKG/linux" "$WORK/home" "$WORK/proton"
cp "$LINUX_SRC/run.sh" "$LINUX_SRC/common.sh" "$PKG/linux/"
touch "$PKG/bin/larp.exe" "$PKG/game/game_scarlett_master.exe" "$WORK/proton/proton"

launch() {
  env -i PATH="$PATH" HOME="$WORK/home" LARP_LINUX_CONFIG=/dev/null LARP_NO_NIX_AUTO=1 \
    PROTONPATH="$WORK/proton" LARP_LINUX_GPU=amd "$@" 2>&1
}
args_line() { grep -E '^larp arguments:' <<<"$1"; }

printf '; comment\nframe_rate = 40\nStream_Budget = 3000 ; trailing comment\r\n' > "$PKG/options.ini"
out="$(launch "$PKG/linux/run.sh" --print-env "$PKG/game" -- --console series-s)"
check "stream_budget becomes --stream-budget" '--stream-budget 3000 --console series-s$' "$(args_line "$out")"
check "frame_rate sets LARP_FRAME_RATE" '^LARP_FRAME_RATE: +40$' "$out"

out="$(launch "$PKG/linux/run.sh" --print-env "$PKG/game" -- --stream-budget 2500)"
check "a passed --stream-budget wins" '--execute --stream-budget 2500$' "$(args_line "$out")"
out="$(launch "$PKG/linux/run.sh" --print-env "$PKG/game" -- --stream-budget=2500)"
check "a passed --stream-budget=N wins" '--execute --stream-budget=2500$' "$(args_line "$out")"

out="$(launch LARP_FRAME_RATE=60 "$PKG/linux/run.sh" --print-env "$PKG/game")"
check "the environment's LARP_FRAME_RATE wins" '^LARP_FRAME_RATE: +60$' "$out"

printf 'stream_budget = default\nwave_lanes = 32\n' > "$PKG/options.ini"
out="$(launch "$PKG/linux/run.sh" --print-env "$PKG/game")"
check "stream_budget = default passes nothing" '--execute$' "$(args_line "$out")"
check "an unknown key is skipped with a warning" 'skipped, not an option of this version: wave_lanes' "$out"

rm "$PKG/options.ini"
out="$(launch "$PKG/linux/run.sh" --print-env "$PKG/game")"
check "no options.ini: frame rate 60, no budget" '^LARP_FRAME_RATE: +60$' "$out"
check "no options.ini: no --stream-budget" '--execute$' "$(args_line "$out")"

for bad in 'stream_budget = lots' 'stream_budget = 0' 'frame_rate = 45'; do
  printf '%s\n' "$bad" > "$PKG/options.ini"
  launch "$PKG/linux/run.sh" --print-env "$PKG/game" >/dev/null
  if [[ $? -ne 0 ]]; then printf 'ok: refused: %s\n' "$bad"; else printf 'FAIL: accepted: %s\n' "$bad" >&2; FAILED=1; fi
done

exit "$FAILED"

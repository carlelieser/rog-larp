#!/usr/bin/env bash
# ally/run.sh on a stand-in package and a stand-in umu-run, which notes the
# environment and the command larp would get: what the Ally needs is set, what
# the user sets wins, options.ini is read, the run is recorded. No Proton, no
# game.
#
#   ./ally/tests/run-env.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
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

PKG="$WORK/My Larp"
GAME="$PKG/my game/game_scarlett_master.exe"
mkdir -p "$PKG/bin" "$PKG/my game" "$WORK/home" "$WORK/proton"
cp -r "$REPO/linux" "$REPO/ally" "$PKG/"
touch "$PKG/bin/larp.exe" "$GAME" "$WORK/proton/proton"
printf 'Filename Type Size Used Priority\n/var/swap/swapfile file 8388604 0 10\n' > "$WORK/swaps"

mkdir "$WORK/bin"
cat > "$WORK/bin/umu-run" <<'EOF'
#!/usr/bin/env bash
env | grep '^LARP_'
path="${!##Z:}"
sed -n 's/^".*larp\.exe" /larp arguments: /p' "${path//\\//}"
EOF
cat > "$WORK/bin/systemd-run" <<'EOF'
#!/usr/bin/env bash
for arg in "$@"; do
  if [[ "$arg" == */save-run.sh && ! -x "$arg" ]]; then echo "no such recorder: $arg"; exit 1; fi
done
echo "systemd-run $*"
EOF
chmod +x "$WORK/bin"/*

launch() {
  env -i PATH="$WORK/bin:$PATH" HOME="$WORK/home" LARP_LINUX_CONFIG=/dev/null LARP_NO_NIX_AUTO=1 \
    LARP_LINUX_INHIBIT_IDLE=0 LARP_WIN11=0 PROTONPATH="$WORK/proton" LARP_LINUX_GPU=amd \
    ALLY_PROC_SWAPS="$WORK/swaps" "$@" 2>&1
}
# The larp arguments, without the log they go to.
args_line() { sed -n 's/ > "Z:.*//; /^larp arguments:/p' <<<"$1"; }
RUN="$PKG/ally/run.sh"

out="$(launch "$RUN" --no-tail "$GAME")"
for want in "LARP_UPSCALER_SCALE:performance" LARP_UMA:1 LARP_PACK_COPIES:1 LARP_TITLE_MEMORY:title LARP_DSTORAGE_WORKERS:4 \
  LARP_DSTORAGE_STAGING_MB:32 LARP_RESOLUTION:1080p LARP_FSR_MODEL:lite \
  LARP_MEMORY_LINE:1 LARP_CARD_TIMES:0 LARP_FRAME_RATE:60; do
  check "${want%%:*} by default" "^${want%%:*}=${want#*:}\$" "$out"
done
# larp ignores a name it does not know and says so only in its log.
scale="$(sed -n 's/^LARP_UPSCALER_SCALE=//p' <<<"$out")"
check "larp knows the upscaler scale '$scale'" "^ +c\\(\"$scale\", " \
  "$(sed -n '/key: "upscaler_mode"/,/env:/p' "$REPO/crates/larp-game/src/settings.rs")"
check "the Series S by default, a path with spaces whole" 'my game\\game_scarlett_master.exe" --execute --console series-s$' "$(args_line "$out")"
if grep -q 'no swap on disk' <<<"$out"; then
  printf 'FAIL: warned about a swap that is on\n' >&2
  FAILED=1
fi

# (The stand-in umu-run shows LARP_ variables only: the environment is read here.)
cat > "$WORK/bin/umu-run" <<'EOF'
#!/usr/bin/env bash
env | grep -E '^(LARP_|VKD3D_)'
path="${!##Z:}"
sed -n 's/^".*larp\.exe" /larp arguments: /p' "${path//\\//}"
EOF
out="$(launch "$RUN" --no-tail "$GAME")"
if grep -qE '^VKD3D_(CONFIG=.*fault|DEBUG=|LOG_FILE=)' <<<"$out"; then
  printf "FAIL: vkd3d's fault report is on by default\n" >&2
  FAILED=1
else
  printf "ok: vkd3d's fault report is off by default\n"
fi
out="$(launch env ALLY_VKD3D_FAULT=1 "$RUN" --no-tail "$GAME")"
check "ALLY_VKD3D_FAULT=1: vkd3d reports a fault of the card, beside the pipeline library" '^VKD3D_CONFIG=pipeline_library_app_cache,fault$' "$out"
check "vkd3d's errors go to a log of its own" '^VKD3D_DEBUG=err$' "$out"
check "vkd3d's log is in the data folder, as Wine names it" '^VKD3D_LOG_FILE=Z:.*\\vkd3d\.log$' "$out"
out="$(launch env ALLY_VKD3D_FAULT=1 LARP_PIPELINE_BLOBS=0 "$RUN" --no-tail "$GAME")"
check "with the blobs off, the fault report alone" '^VKD3D_CONFIG=fault$' "$out"
out="$(launch env ALLY_VKD3D_FAULT=1 VKD3D_CONFIG=dxr12 "$RUN" --no-tail "$GAME")"
check "a VKD3D_CONFIG of the caller's is left as it is" '^VKD3D_CONFIG=dxr12$' "$out"
out="$(launch "$RUN" --no-tail "$GAME")"

check "the run is recorded, outside the game's scope" '^systemd-run --user .*ally/tools/save-run.sh --watch [0-9]+$' "$out"
out="$(launch "$RUN" --no-tail --no-record "$GAME")"
check "--no-record: its end is noted, nothing saved" '^systemd-run --user .*--setenv=ALLY_RECORD=0 .*save-run.sh --watch [0-9]+$' "$out"
if launch "$RUN" --dry-run --no-tail "$GAME" | grep -q '^systemd-run'; then
  printf 'FAIL: a dry run is watched\n' >&2
  FAILED=1
fi

out="$(launch "$RUN" --no-tail "$GAME" -- --console series-x --flag)"
check "a passed console wins" '--execute --console series-x --flag$' "$(args_line "$out")"
out="$(launch "$RUN" --dry-run "$GAME" -- --console=series-x)"
check "linux/run.sh's own options pass" 'master.exe" --console=series-x$' "$(args_line "$out")"

out="$(launch LARP_DSTORAGE_WORKERS=6 "$RUN" --no-tail "$GAME")"
check "the environment wins" '^LARP_DSTORAGE_WORKERS=6$' "$out"
printf 'LARP_UPSCALER_SCALE=balanced\nLARP_FRAME_RATE=30\n' > "$WORK/linux.env"
printf 'frame_rate = 40\n' > "$PKG/options.ini"
out="$(launch LARP_LINUX_CONFIG="$WORK/linux.env" "$RUN" --no-tail "$GAME")"
check "linux.env wins over the Ally's" '^LARP_UPSCALER_SCALE=balanced$' "$out"
check "linux.env wins over options.ini" '^LARP_FRAME_RATE=30$' "$out"

printf '; comment\nframe_rate = 40\nStream_Budget = 3000 ; trailing comment\r\n' > "$PKG/options.ini"
out="$(launch "$RUN" --no-tail "$GAME")"
check "stream_budget becomes --stream-budget" '--console series-s --stream-budget 3000$' "$(args_line "$out")"
check "frame_rate sets LARP_FRAME_RATE" '^LARP_FRAME_RATE=40$' "$out"
out="$(launch "$RUN" --no-tail "$GAME" -- --stream-budget=2500)"
check "a passed --stream-budget wins" '--execute --stream-budget=2500 --console series-s$' "$(args_line "$out")"
printf 'stream_budget = default\nwave_lanes = 32\n' > "$PKG/options.ini"
out="$(launch "$RUN" --no-tail "$GAME")"
check "stream_budget = default passes nothing" '--execute --console series-s$' "$(args_line "$out")"
check "an unknown key is skipped with a warning" 'skipped, not an option of this version: wave_lanes' "$out"
for bad in 'stream_budget = lots' 'stream_budget = 0' 'frame_rate = 45'; do
  printf '%s\n' "$bad" > "$PKG/options.ini"
  if launch "$RUN" --no-tail "$GAME" >/dev/null; then
    printf 'FAIL: accepted: %s\n' "$bad" >&2
    FAILED=1
  else
    printf 'ok: refused: %s\n' "$bad"
  fi
done
rm "$PKG/options.ini"

out="$(launch "$RUN" --print-env "$GAME")"
check "--print-env shows the Ally's settings too" '^LARP_UMA: +1$' "$out"

printf 'Filename Type Size Used Priority\n/dev/zram0 partition 5958140 0 100\n' > "$WORK/swaps"
out="$(launch "$RUN" --no-tail "$GAME")"
check "says that the swap on disk is off" 'warning: no swap on disk' "$out"

exit "$FAILED"

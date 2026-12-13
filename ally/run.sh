#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
# shellcheck source=/dev/null
source "$SCRIPT_DIR/common.sh"

usage() {
  cat <<'EOF'
Usage: ally/run.sh [options] [game_exe_or_dir] [-- extra larp args...]

linux/run.sh with what a ROG Ally needs: the settings of ally/common.sh, the
Series S console, frame_rate and stream_budget of the package's options.ini,
and every run saved with its memory over time (ally/tools/save-run.sh).

Options:
  --no-record              Do not watch the memory nor save the run (how it ended
                           is still noted, see ally/tools/how-ended.sh)
  --setup                  Run ally/setup.sh before launching
  -h, --help               Show this help message
All others are linux/run.sh's (linux/run.sh --help).

What you set yourself wins: the environment, then linux.env, then options.ini.
EOF
}

RECORD=1
WATCH=1
PRINT_ENV=0
ARGS=()
LARP_ARGS=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --no-record) RECORD=0 ;;
    --setup) "$SCRIPT_DIR/setup.sh" ;;
    -h|--help) usage; exit 0 ;;
    --print-env) PRINT_ENV=1; WATCH=0; ARGS+=("$1") ;;
    --dry-run|--zip-logs) WATCH=0; ARGS+=("$1") ;;
    --) shift; LARP_ARGS=("$@"); break ;;
    *) ARGS+=("$1") ;;
  esac
  shift
done

REPO_ROOT="$(larp_repo_root)"
larp_load_config "$REPO_ROOT"
larp_read_options "$REPO_ROOT/options.ini"
if [[ -n "$LARP_OPT_FRAME_RATE" ]]; then
  export LARP_FRAME_RATE="${LARP_FRAME_RATE:-$LARP_OPT_FRAME_RATE}"
fi
ally_defaults

if ! ally_args_have --console "${ARGS[@]}" "${LARP_ARGS[@]}"; then
  LARP_ARGS+=(--console series-s)
fi
if [[ -n "$LARP_OPT_STREAM_BUDGET" ]] && ! ally_args_have --stream-budget "${ARGS[@]}" "${LARP_ARGS[@]}"; then
  LARP_ARGS+=(--stream-budget "$LARP_OPT_STREAM_BUDGET")
fi

if ! ally_swap_active; then
  printf 'warning: no swap on disk (%s): the game can run out of memory in the world. Run %s/setup.sh once.\n' \
    "$ALLY_SWAPFILE" "$SCRIPT_DIR" >&2
fi

if [[ "$PRINT_ENV" -eq 1 ]]; then
  for name in LARP_UMA LARP_PACK_COPIES LARP_TITLE_MEMORY LARP_DSTORAGE_STAGING_MB LARP_RESOLUTION LARP_FSR_MODEL \
    LARP_MEMORY_LINE LARP_CARD_TIMES; do
    printf '%-30s%s\n' "$name:" "${!name}"
  done
fi

if [[ "$WATCH" -eq 0 ]]; then
  exec "$LINUX_DIR/run.sh" "${ARGS[@]}" -- "${LARP_ARGS[@]}"
fi

runs="$(ally_runs_dir)"
mkdir -p "$runs" "$LARP_LINUX_CACHE"
# How the last run ended is noted before this one reads it; the watcher holds
# the lock until then.
(flock -w 10 9 || true) 9>> "$LARP_LINUX_CACHE/ally-run.lock"

# In a user unit of its own, outside the game's scope: the kernel, Steam and
# Lutris end that scope whole, and what is left to tell is out here.
systemd-run --user --quiet --collect --unit "larp-record-$$" \
  --setenv=ALLY_RUNS_DIR="$runs" --setenv=LARP_LINUX_LOG="$LARP_LINUX_LOG" \
  --setenv=LARP_LINUX_CACHE="$LARP_LINUX_CACHE" --setenv=ALLY_RECORD="$RECORD" \
  "$SCRIPT_DIR/tools/save-run.sh" --watch "$$" ||
  printf 'warning: no systemd user session: this run is not watched.\n' >&2

# Not exec: that this script goes on after it tells an end of larp's own
# from a stop.
returned=0
"$LINUX_DIR/run.sh" "${ARGS[@]}" -- "${LARP_ARGS[@]}" || returned=$?
echo "$returned" > "$runs/.returned-$$"
exit "$returned"

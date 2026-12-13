#!/usr/bin/env bash
# What is noted of a run's end: a stop by Steam or Lutris (the whole process
# tree killed) as one, in larp's crash marker; every crash as a crash, with
# the marker left as it is. The real ally/run.sh and linux/run.sh, with
# stand-ins for umu-run, systemd-run and the kernel's log. No Proton, no game.
#
#   ./ally/tests/run-end.sh
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
WORK="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$WORK"' EXIT
FAILED=0

PKG="$WORK/pkg"
CACHE="$WORK/cache"
LOG="$WORK/play.log"
MARKER="$CACHE/safe-mode.marker"
mkdir -p "$PKG/bin" "$WORK/home" "$WORK/proton" "$WORK/bin" "$CACHE"
cp -r "$REPO/linux" "$REPO/ally" "$PKG/"
touch "$PKG/bin/larp.exe" "$WORK/game.exe" "$WORK/proton/proton"
echo '/var/swap/swapfile file 8388604 0 10' > "$WORK/swaps"

# larp under Proton: arms its marker, then does what $END says.
cat > "$WORK/bin/umu-run" <<EOF
#!/usr/bin/env bash
printf 'larp-safe-mode-marker=1\npath=x\nsize=1\nmodified=1\n' > '$MARKER'
echo '2026-12-13T06:53:39.957727Z  INFO larp_gpu::host: 23.9 fps' >> '$LOG'
touch '$WORK/running'
case "\$END" in
  close) rm '$MARKER'; echo '[larp exited with code 0] ' >> '$LOG'; exit 0 ;;
  crash) echo 'larp: unhandled exception 0xc0000005' >> '$LOG'
         echo '[larp exited with code -1073741819] ' >> '$LOG'; exit 5 ;;
  code)  echo '[larp exited with code -2005270523] ' >> '$LOG'; exit 5 ;;
  frozen) echo 'larp: unhandled exception 0xc0000005' >> '$LOG' ;;
  nothing) exit 1 ;;
  outlives) (exec -a 'Z:\\pkg\\larp.exe run game' setsid sleep 3 < /dev/null > /dev/null 2>&1 &) ;;
esac
exec sleep 60
EOF
# The user's systemd: what it runs is no child of the game's tree.
cat > "$WORK/bin/systemd-run" <<'EOF'
#!/usr/bin/env bash
while [[ "$1" == -* ]]; do
  case "$1" in
    --setenv=*) export "${1#--setenv=}" ;;
    --unit) shift ;;
  esac
  shift
done
setsid "$@" > "$NOTED" 2>&1 < /dev/null &
echo "$!" > "$NOTED.pid"
EOF
printf '#!/bin/sh\ncat "%s/kernel" 2>/dev/null\n' "$WORK" > "$WORK/bin/journalctl"
chmod +x "$WORK/bin"/*

tree() {
  local p
  for p in $(pgrep -P "$1"); do
    echo "$p"
    tree "$p"
  done
}

# run <end> <how it is stopped: -, or the signals for the whole tree>
run() {
  local pid pids s
  rm -f "$WORK/running" "$MARKER" "$WORK/noted" "$WORK/noted.pid"
  setsid env -i PATH="$WORK/bin:$PATH" HOME="$WORK/home" LARP_LINUX_CONFIG=/dev/null LARP_NO_NIX_AUTO=1 \
    LARP_LINUX_INHIBIT_IDLE=0 LARP_WIN11=0 PROTONPATH="$WORK/proton" LARP_LINUX_GPU=amd \
    LARP_LINUX_CACHE="$CACHE" LARP_LINUX_LOG="$LOG" ALLY_PROC_SWAPS="$WORK/swaps" ALLY_RUNS_DIR="$WORK/runs" \
    END="$1" NOTED="$WORK/noted" "$PKG/ally/run.sh" --no-tail --no-record "$WORK/game.exe" > /dev/null 2>&1 &
  pid=$!
  for _ in $(seq 100); do [[ -e "$WORK/running" ]] && break; sleep 0.1; done
  sleep 0.5
  case "$2" in
    -) ;;
    session)
      kill -TERM "$(<"$WORK/noted.pid")"
      sleep 0.3
      # shellcheck disable=SC2046 # (a list)
      kill -KILL "$pid" $(tree "$pid") 2>/dev/null
      ;;
    *)
      pids="$pid $(tree "$pid")"
      for s in $2; do
        # shellcheck disable=SC2086 # (a list)
        kill "-$s" $pids 2>/dev/null
        sleep 0.012
      done
      ;;
  esac
  wait "$pid" 2>/dev/null
  # (Noted once the watcher lets go of the lock.)
  for _ in $(seq 100); do [[ -s "$WORK/noted" ]] && break; sleep 0.1; done
  flock -w 5 "$CACHE/ally-run.lock" true
}

# is <what> <the note> <whether the marker says stopped: yes, no or gone>
is() {
  local marker=no
  [[ -e "$MARKER" ]] || marker=gone
  grep -qsx 'ended=stopped' "$MARKER" && marker=yes
  if grep -qE "^$2" "$WORK/noted" && [[ "$marker" == "$3" ]]; then
    printf 'ok: %s\n' "$1"
  else
    printf 'FAIL: %s\n  noted: %s\n  marker: %s\n' "$1" "$(cat "$WORK/noted")" "$marker" >&2
    FAILED=1
  fi
}

run hold 'TERM KILL'; is 'Steam and Lutris: asked, then killed at once' 'stopped from outside' yes
run hold 'KILL';      is 'killed at once' 'stopped from outside' yes
run hold 'TERM';      is 'asked only' 'stopped from outside' yes
run hold 'INT TERM';  is 'Ctrl+C' 'stopped from outside' yes
run hold session;     is 'the session ends' 'stopped from outside' yes
run outlives KILL;    is 'noted once larp itself is gone' 'stopped from outside' yes
if pgrep -f '^Z:.pkg.larp.exe run game' > /dev/null; then
  printf 'FAIL: noted while larp still ran\n' >&2
  FAILED=1
fi
run close -;          is 'closed in order' 'closed in order' gone
run crash -;          is 'an exception' 'crashed: unhandled exception' no
run code -;           is 'the card lost' 'crashed: exit code -2005270523' no
run frozen 'TERM KILL'; is 'a crash that froze, then stopped' 'crashed: unhandled exception' no
run nothing -;        is 'Proton itself fails' 'failed: larp left no exit code' no
echo 'Out of memory: Killed process 4711 (larp.exe)' > "$WORK/kernel"
run hold KILL;        is 'killed by the kernel for its memory' 'ended by the kernel' no
echo 'amdgpu 0000:64:00.0: GPU reset begin!' > "$WORK/kernel"
run hold KILL;        is 'the card reset' 'ended by the kernel' no
rm "$WORK/kernel"
# The note is of this run alone: an older marker stays as it was.
run hold 'TERM KILL'
printf 'larp-safe-mode-marker=1\npath=x\nsize=1\nmodified=1\n' > "$MARKER"
touch -d '1 hour ago' "$MARKER"
LARP_LINUX_LOG=/dev/null LARP_LINUX_CACHE="$CACHE" PATH="$WORK/bin:$PATH" "$PKG/ally/tools/how-ended.sh" "$(date +%s)" > "$WORK/noted"
is "an older run's marker is left alone" 'stopped from outside' no

exit "$FAILED"

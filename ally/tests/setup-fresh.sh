#!/usr/bin/env bash
# ally/setup.sh in a checkout where nothing is in place yet: larp.exe is
# built, a Proton that fits is fetched, the Ally's settings and the user's
# Lossless.dll are put where larp looks; what is there is left alone. The
# build and the download are stand-ins.
#
#   ./ally/tests/setup-fresh.sh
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

PKG="$WORK/larp"
STEAM="$WORK/home/.local/share/Steam"
TOOLS="$STEAM/compatibilitytools.d"
BUILT="$PKG/target/x86_64-pc-windows-msvc/release"
SETTINGS="$WORK/home/.local/share/larp/data/7952987A/settings.ini"
mkdir -p "$PKG/linux" "$WORK/bin" "$STEAM/steamapps/common/Lossless Scaling"
cp -r "$REPO/ally" "$PKG/"
cp "$REPO/linux/common.sh" "$PKG/linux/"
printf '#!/bin/sh\necho "linux setup: $*"\n' > "$PKG/linux/setup.sh"
# The build, with the box it makes first.
cat > "$PKG/ally/build.sh" <<EOF
#!/bin/sh
echo "build: \$*" >> "$WORK/calls"
[ "\$1" = --make-box ] || { mkdir -p "$BUILT" && echo built > "$BUILT/larp.exe"; }
EOF
chmod +x "$PKG/linux/setup.sh" "$PKG/ally/build.sh"
echo dll > "$STEAM/steamapps/common/Lossless Scaling/Lossless.dll"
printf '"libraryfolders"\n{\n\t"0"\n\t{\n\t\t"path"\t\t"%s"\n\t}\n}\n' "$STEAM" > "$STEAM/steamapps/libraryfolders.vdf"

# The download: a small Proton with the two marks of FSR 4.
proton() {
  mkdir -p "$1/files/lib/wine/x86_64-windows"
  echo PROTON_FSR4_UPGRADE > "$1/proton"
  echo UpdateFfxApiProviderEx > "$1/files/lib/wine/x86_64-windows/amdxc64.dll"
}
NAME="$(sed -n "s/^ALLY_PROTON='\(.*\)'$/\1/p" "$REPO/ally/common.sh")"
proton "$WORK/fetch/$NAME"
tar -czf "$WORK/proton.tar.gz" -C "$WORK/fetch" "$NAME"
SUM="$(sha256sum "$WORK/proton.tar.gz" | cut -d' ' -f1)"
sed -i "s/^ALLY_PROTON_SHA256=.*/ALLY_PROTON_SHA256='$SUM'/" "$PKG/ally/common.sh"
cat > "$WORK/bin/curl" <<EOF
#!/bin/sh
echo "curl \$*" >> "$WORK/calls"
while [ "\$1" != -o ]; do shift; done
cp "$WORK/proton.tar.gz" "\$2"
EOF
chmod +x "$WORK/bin/curl"

setup() {
  : > "$WORK/calls"
  out="$(env -i PATH="$WORK/bin:$PATH" HOME="$WORK/home" LARP_LINUX_CONFIG=/dev/null LARP_LINUX_GPU=amd \
    LARP_SYSTEM_COMPAT_TOOLS="$WORK/none" "$PKG/ally/setup.sh" --any-device --skip-swap "$@" 2>&1)"
}

setup --check
ok "--check names what is missing" test "$(grep -cE 'MISSING \(setup|NONE THAT FITS|NONE YET' <<<"$out")" = 3
ok "--check makes nothing" no test -e "$SETTINGS"

setup --skip-build --skip-proton
ok "without a build the setup goes on" grep -q '^linux setup: --skip-d3dcompiler$' <<<"$out"
ok "and says so" grep -q 'warning: no larp.exe' <<<"$out"
ok "nothing is built or fetched" no test -s "$WORK/calls"
rm "$SETTINGS"

# A Proton the game cannot run on is no reason not to fetch one.
proton "$TOOLS/GE-Proton11-3"
mkdir -p "$STEAM/steamapps/common/Proton - Experimental"
touch "$STEAM/steamapps/common/Proton - Experimental/proton"
setup
ok "larp.exe is built, its box first" test "$(grep -c '^build: --make-box' "$WORK/calls")/$(grep -c '^build: $' "$WORK/calls")" = 1/1
ok "the Proton is fetched" test -f "$TOOLS/$NAME/proton"
ok "and nothing of the download stays" no compgen -G "$TOOLS/.larp-*"
ok "the settings are the Ally's" cmp "$REPO/ally/settings.ini" "$SETTINGS"
ok "Lossless.dll is beside the larp.exe that was built" grep -qx dll "$BUILT/lsfg/Lossless.dll"
ok "linux/setup.sh runs last" grep -q '^linux setup: --skip-d3dcompiler$' <<<"$(tail -1 <<<"$out")"

echo 'mine' > "$SETTINGS"
setup
ok "a second time nothing is built or fetched" no test -s "$WORK/calls"
ok "and the user's settings stay" grep -qx mine "$SETTINGS"

rm -r "${TOOLS:?}/$NAME"
echo other >> "$WORK/proton.tar.gz"
setup
ok "a download that differs is an error" no grep -q '^linux setup' <<<"$out"
ok "and is not kept" no compgen -G "$TOOLS/*$NAME*"

exit "$FAILED"

#!/usr/bin/env bash
# ally/setup.sh's copy of the user's Lossless.dll: out of the folder, the zip,
# the file itself or Steam's library, beside larp.exe; nothing is copied where
# there is none, and a failure leaves what is there. The file is a stand-in.
#
#   ./ally/tests/setup-lossless.sh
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

PKG="$WORK/My Larp"
DLL="$PKG/bin/lsfg/Lossless.dll"
mkdir -p "$PKG/linux" "$PKG/bin" "$WORK/home" "$WORK/Lossless Scaling"
cp -r "$REPO/ally" "$PKG/"
cp "$REPO/linux/common.sh" "$PKG/linux/"
printf '#!/bin/sh\necho "linux setup: $*"\n' > "$PKG/linux/setup.sh"
chmod +x "$PKG/linux/setup.sh"
touch "$PKG/bin/larp.exe"
echo one > "$WORK/Lossless Scaling/Lossless.dll"
(cd "$WORK" && python3 -I -c 'import zipfile
with zipfile.ZipFile("ls.zip", "w") as z:
    z.writestr("Lossless Scaling/Other.dll", "other")
    z.writestr("Lossless Scaling/Lossless.dll", "two\n")
with zipfile.ZipFile("empty.zip", "w") as z:
    z.writestr("readme.txt", "none")')

setup() {
  out="$(env -i PATH="$PATH" HOME="$WORK/home" LARP_LINUX_CONFIG=/dev/null "$PKG/ally/setup.sh" --any-device --skip-swap --skip-build --skip-proton "$@" 2>&1)"
}

setup
ok "without one nothing is copied, and the setup goes on" grep -q '^linux setup: --skip-d3dcompiler$' <<<"$out"
ok "no file made" no test -e "$DLL"
setup --lossless-scaling "$WORK/Lossless Scaling"
ok "out of the folder" grep -qx one "$DLL"
ok "the option is not passed on" grep -q '^linux setup: --skip-d3dcompiler$' <<<"$out"
setup --lossless-scaling "$WORK/ls.zip"
ok "out of the zip" grep -qx two "$DLL"
setup --lossless-scaling "$WORK/empty.zip"
ok "a zip without it is an error" no grep -q '^linux setup' <<<"$out"
ok "and leaves the one there" grep -qx two "$DLL"
setup --lossless-scaling "$WORK/Lossless Scaling/Lossless.dll"
ok "the file itself" grep -qx one "$DLL"
setup --lossless-scaling "$WORK/nowhere"
ok "a wrong path is an error" no grep -q '^linux setup' <<<"$out"

rm -r "$PKG/bin/lsfg"
LIBRARY="$WORK/card/Steam Library"
mkdir -p "$LIBRARY/steamapps/common" "$WORK/home/.local/share/Steam/steamapps"
cp -r "$WORK/Lossless Scaling" "$LIBRARY/steamapps/common/"
printf '"libraryfolders"\n{\n\t"0"\n\t{\n\t\t"path"\t\t"%s"\n\t}\n}\n' "$LIBRARY" > "$WORK/home/.local/share/Steam/steamapps/libraryfolders.vdf"
setup
ok "Steam's own copy without being told" grep -qx one "$DLL"

exit "$FAILED"

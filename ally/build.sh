#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
# shellcheck source=/dev/null
source "$SCRIPT_DIR/common.sh"

# Bazzite's system is read-only and has no compiler: the build runs in a
# distrobox, which shares the home folder with it.
BOX="${ALLY_BOX:-larp-build}"
BOX_IMAGE='registry.fedoraproject.org/fedora-toolbox:45'
# Fedora packages neither cargo-xwin nor the shader compiler.
XWIN_VERSION='0.24.2'
DXC_VERSION='1.10.2611'
DXC_URL="https://github.com/microsoft/DirectXShaderCompiler/releases/download/v$DXC_VERSION/linux_dxc_2026_11_25.x86_x64.tar.gz"
DXC_SHA256='71ee050836a94a9086dd8dfae37c7aa82e7bec55743f4601c3c38d6fb648f005'
DXC_DIR="$HOME/.local/opt/dxc-$DXC_VERSION"

usage() {
  cat <<'EOF'
Usage: ally/build.sh [options] [-- cargo-args...]

linux/build.sh inside a distrobox, as Bazzite has no compiler of its own.

Options:
  --make-box               Make the distrobox and fetch the build tools (once)
  -h, --help               Show this help message
All others are linux/build.sh's (linux/build.sh --help).
EOF
}

# In the box: the tools that are not there yet.
install_tools() {
  local toolchain tmp
  toolchain="$(larp_toolchain_channel "$(larp_repo_root)")"
  sudo dnf install -y clang lld llvm rustup
  export PATH="$HOME/.cargo/bin:$PATH"
  if [[ ! -x "$HOME/.cargo/bin/rustup" ]]; then
    rustup-init -y --no-modify-path --profile minimal --default-toolchain "$toolchain"
  fi
  rustup toolchain install "$toolchain" --profile minimal --target x86_64-pc-windows-msvc
  if ! command -v cargo-xwin >/dev/null 2>&1; then
    cargo "+$toolchain" install --locked "cargo-xwin@$XWIN_VERSION"
  fi
  if [[ ! -x "$DXC_DIR/bin/dxc" ]]; then
    tmp="$(mktemp -d)"
    curl -fsSL --retry 3 "$DXC_URL" -o "$tmp/dxc.tar.gz"
    printf '%s  %s\n' "$DXC_SHA256" "$tmp/dxc.tar.gz" | sha256sum -c --quiet -
    mkdir -p "$DXC_DIR"
    tar -xzf "$tmp/dxc.tar.gz" -C "$DXC_DIR"
    rm -r "$tmp"
  fi
}

MAKE_BOX=0
ARGS=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --in-box) # ally/build.sh itself, entered again in the box
      shift
      if [[ "${1:-}" == --install-tools ]]; then
        install_tools
        exit 0
      fi
      export PATH="$HOME/.cargo/bin:$DXC_DIR/bin:$PATH"
      # Half of the threads: each job takes memory, and there are 16 GB.
      export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}"
      exec "$LINUX_DIR/build.sh" "$@"
      ;;
    --make-box) MAKE_BOX=1 ;;
    -h|--help) usage; exit 0 ;;
    --) ARGS+=("$@"); break ;;
    *) ARGS+=("$1") ;;
  esac
  shift
done

if [[ "$MAKE_BOX" -eq 1 ]]; then
  if ! podman container exists "$BOX"; then
    distrobox create --yes --name "$BOX" --image "$BOX_IMAGE"
  fi
  distrobox enter "$BOX" -- "$SCRIPT_DIR/build.sh" --in-box --install-tools
  if [[ "${#ARGS[@]}" -eq 0 ]]; then
    ARGS=(--check-deps)
  fi
elif ! podman container exists "$BOX"; then
  printf 'error: no distrobox named %s. Make it once with: %s/build.sh --make-box\n' "$BOX" "$SCRIPT_DIR" >&2
  exit 1
fi

exec distrobox enter "$BOX" -- "$SCRIPT_DIR/build.sh" --in-box "${ARGS[@]}"

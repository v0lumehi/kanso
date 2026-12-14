#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
IMAGE="${KANSO_DOCKER_IMAGE:-kanso-switch2-builder:latest}"
DOCKERFILE="$ROOT/docker/switch2-builder.Dockerfile"

DOCKER_ONLY=0
REBUILD_IMAGE=0
CLEAN=0

usage() {
  cat <<EOF
Usage: $(basename "$0") [options]

Build Kanso Switch 2 binaries (build/kanso.nro and build/kanso-loader.nro).

Options:
  --docker-only     Build Rust staticlibs inside Docker too (no host Rust needed)
  --rebuild-image   Rebuild the Docker builder image from docker/switch2-builder.Dockerfile
  --clean           Clean Switch 2 link intermediates and NRO outputs before rebuilding
  -h, --help        Show this help message

Environment:
  KANSO_DOCKER_IMAGE  Override the Docker image tag (default: kanso-switch2-builder:latest)
EOF
}

for arg in "$@"; do
  case "$arg" in
    --docker-only) DOCKER_ONLY=1 ;;
    --rebuild-image) REBUILD_IMAGE=1 ;;
    --clean) CLEAN=1 ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      usage >&2
      exit 1
      ;;
  esac
done

if [ -d "$HOME/.cargo/bin" ]; then
  export PATH="$HOME/.cargo/bin:$PATH"
fi
if command -v rustup >/dev/null 2>&1; then
  RUSTUP_RUSTC="$(rustup which rustc 2>/dev/null || true)"
  if [ -n "$RUSTUP_RUSTC" ] && [ -x "$RUSTUP_RUSTC" ]; then
    export PATH="$(dirname "$RUSTUP_RUSTC"):$PATH"
  fi
fi

ensure_image() {
  if [ "$REBUILD_IMAGE" -eq 1 ] || ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
    if [ ! -f "$DOCKERFILE" ]; then
      echo "Error: Dockerfile not found at $DOCKERFILE" >&2
      exit 1
    fi
    echo "==> Building Switch 2 Docker builder image ($IMAGE)..."
    docker build -f "$DOCKERFILE" -t "$IMAGE" "$ROOT/docker"
  fi
}

has_host_aarch64_target() {
  command -v cargo >/dev/null 2>&1 || return 1
  command -v rustc >/dev/null 2>&1 || return 1
  local sysroot
  sysroot="$(rustc --print sysroot 2>/dev/null || true)"
  [ -n "$sysroot" ] && [ -d "$sysroot/lib/rustlib/aarch64-unknown-none" ]
}

ensure_image

if [ "$CLEAN" -eq 1 ]; then
  echo "==> Cleaning Switch 2 link intermediates and NRO outputs..."
  rm -rf \
    "$ROOT/target/switch2-link" \
    "$ROOT/build/kanso.nro" \
    "$ROOT/build/kanso-loader.nro" \
    "$ROOT/target/aarch64-unknown-none/release/libkanso_switch.a" \
    "$ROOT/target/aarch64-unknown-none/release/libkanso_loader.a"
fi

if [ "$DOCKER_ONLY" -eq 0 ] && has_host_aarch64_target; then
  echo "==> Building libkanso_switch.a and libkanso_loader.a on host (aarch64-unknown-none, Cortex-A78C)..."
  RUSTFLAGS="-C target-cpu=cortex-a78c -C relocation-model=pic" \
    cargo build --manifest-path "$ROOT/Cargo.toml" \
    --release -p kanso-switch -p kanso-loader --target aarch64-unknown-none
else
  if [ "$DOCKER_ONLY" -eq 1 ]; then
    echo "==> Building libkanso_switch.a and libkanso_loader.a inside Docker (--docker-only)..."
  else
    echo "==> Host Rust with target aarch64-unknown-none not found; building Rust staticlibs inside Docker..."
  fi
  docker run --rm \
    -v "$ROOT:/work" \
    -v kanso-cargo-registry:/usr/local/cargo/registry \
    -v kanso-cargo-git:/usr/local/cargo/git \
    -w /work \
    -e RUSTFLAGS="-C target-cpu=cortex-a78c -C relocation-model=pic" \
    "$IMAGE" \
    cargo build --manifest-path /work/Cargo.toml \
      --release -p kanso-switch -p kanso-loader --target aarch64-unknown-none
fi

echo "==> Linking build/kanso.nro and build/kanso-loader.nro inside Docker ($IMAGE)..."
docker run --rm \
  -v "$ROOT:/work" \
  -w /work \
  "$IMAGE" \
  sh -lc '
    set -eu
    export PATH="/opt/devkitpro/devkitA64/bin:/opt/devkitpro/tools/bin:$PATH"
    mkdir -p /work/build /work/target/switch2-link

    aarch64-none-elf-gcc \
      -specs=/opt/devkitpro/libounce/switch.specs \
      -mcpu=cortex-a78c+crypto -mtp=soft -fPIE \
      -Wl,--gc-sections -Wl,-u,userAppExit \
      -Wl,-Map,/work/target/switch2-link/kanso.map \
      -Wl,-u,memcpy -Wl,-u,memmove -Wl,-u,memset -Wl,-u,memcmp -lc \
      /work/target/aarch64-unknown-none/release/libkanso_switch.a \
      -L/opt/devkitpro/portlibs/switch2/lib \
      -L/opt/devkitpro/libounce/lib \
      -L/opt/devkitpro/portlibs/switch/lib \
      -lEGL -lGLESv2 -lglapi -ldrm_nouveau -lzstd -lounce -lm \
      -o /work/target/switch2-link/kanso.elf
    nacptool --create "Kanso" "Kanso Contributors" "0.2.18" /work/target/switch2-link/kanso.nacp
    elf2nro /work/target/switch2-link/kanso.elf /work/build/kanso.nro \
      --icon=/work/assets/icon.jpg --nacp=/work/target/switch2-link/kanso.nacp

    rm -rf /tmp/libc-mem && mkdir -p /tmp/libc-mem
    (cd /tmp/libc-mem && aarch64-none-elf-ar x /opt/devkitpro/devkitA64/aarch64-none-elf/lib/libc.a libc_a-memcpy.o libc_a-memmove.o libc_a-memset.o libc_a-memcmp.o)

    aarch64-none-elf-gcc \
      -specs=/opt/devkitpro/libounce/switch_shared.specs \
      -mcpu=cortex-a78c+crypto -mtp=soft -fPIC -ftls-model=initial-exec \
      -Wl,--gc-sections \
      -Wl,-u,userAppInit -Wl,-u,__libnx_initheap -Wl,-u,__libnx_exception_handler \
      -Wl,-u,diagAbortWithResult -Wl,-u,abort \
      -Wl,-Map,/work/target/switch2-link/kanso-loader.map \
      /tmp/libc-mem/libc_a-memcpy.o /tmp/libc-mem/libc_a-memmove.o /tmp/libc-mem/libc_a-memset.o /tmp/libc-mem/libc_a-memcmp.o \
      /work/target/aarch64-unknown-none/release/libkanso_loader.a \
      -L/opt/devkitpro/portlibs/switch2/lib/shared \
      -Wl,-rpath-link,/opt/devkitpro/portlibs/switch2/lib/shared \
      -L/opt/devkitpro/libounce/lib/shared \
      -L/opt/devkitpro/portlibs/switch2/lib \
      -L/opt/devkitpro/libounce/lib \
      -L/opt/devkitpro/portlibs/switch/lib \
      -lvulkan -lzstd -lm \
      -o /work/target/switch2-link/kanso-loader.elf
    nacptool --create "Kanso Loader" "Kanso Contributors" "0.2.18" /work/target/switch2-link/kanso-loader.nacp
    elf2nro /work/target/switch2-link/kanso-loader.elf /work/build/kanso-loader.nro \
      --icon=/work/assets/icon.jpg --nacp=/work/target/switch2-link/kanso-loader.nacp
  '

echo "==> Built:"
ls -lh "$ROOT/build/kanso.nro" "$ROOT/build/kanso-loader.nro"

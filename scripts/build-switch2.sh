#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"

echo "==> Building libkanso_switch.a and libkanso_loader.a (aarch64-unknown-none, Cortex-A78C)..."
RUSTFLAGS="-C target-cpu=cortex-a78c -C relocation-model=pic" \
  cargo build --manifest-path "$ROOT/Cargo.toml" \
  --release -p kanso-switch -p kanso-loader --target aarch64-unknown-none

echo "==> Linking build/kanso.nro and build/kanso-loader.nro with libounce inside Docker..."
docker run --rm \
  -v "$ROOT:/work" \
  -w /work/platform/switch2 \
  emerald-nx-switch2-builder:latest \
  make

echo "==> Built:"
ls -lh "$ROOT/build/kanso.nro" "$ROOT/build/kanso-loader.nro"

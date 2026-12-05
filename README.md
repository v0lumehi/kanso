# Kanso (簡素)

A minimalist, GPU-rendered Nintendo Switch 2 homebrew game launcher written in Rust (`#![no_std]` + `alloc`), modeled on the NX2Apple Console & Cover Flow design system.

## Features
- **Console Home & Cover Flow**: Toggle seamlessly (`L` / `R` or Top Bar pill) between the flat PS5-style hero + `1.8:1` home shelf and the 3D perspective Cover Flow with GPU-blurred backdrop.
- **NX2Apple Design System**: `#0E0E0F` obsidian canvas, `#1A1A1C` surfaces, `#FFF0D6` warm cream focus accents, `#40D678` ready status indicators, and embedded `Manrope` typography.
- **Switch 2 Native + macOS Live Preview**: Shared Rust `no_std` core + OpenGL ES 2.0 / GL 3.2 Core SDF renderer builds both `kanso.nro` (`libounce` + `libkaihen` LayeredFS) and a native macOS preview / headless snapshot binary (`kanso-preview`).

## Building

### macOS Preview & Headless Snapshots
```sh
rustup run stable cargo run -p kanso-preview -- --snap /tmp/home.png --view home
rustup run stable cargo run -p kanso-preview
```

### Switch 2 (`.nro`)
```sh
./scripts/build-switch2.sh
```
Output: `build/kanso.nro`.

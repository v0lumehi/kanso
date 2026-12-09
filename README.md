<p align="center">
  <img src="assets/icon.png" width="96" alt="Kanso app icon" />
</p>

<h1 align="center">Kanso (簡素)</h1>

<p align="center">
  A minimalist, GPU-rendered Nintendo Switch 2 homebrew game launcher written in Rust (<code>#![no_std]</code> + <code>alloc</code>).
</p>

---

## Screenshots

*(Captured directly on Nintendo Switch 2 hardware)*

### Console Home
![Kanso Console Home on Switch 2](docs/screenshots/console-home.jpg)

### 3D Cover Flow
![Kanso Cover Flow on Switch 2](docs/screenshots/cover-flow.jpg)

### Apps & Emulators
![Kanso Apps and Emulators grid on Switch 2](docs/screenshots/apps.jpg)

### On-Console NSP / NSZ / BKTR Unpacker
![Kanso on-console NSZ decompression progress modal](docs/screenshots/unpack-progress.jpg)

---

## Key Features

- **Console Home & 3D Cover Flow:** Switch cleanly (`L`/`R`/`ZL`/`ZR`) between the hero shelf and 3D perspective carousel with GPU-blurred backdrops and smooth cubic-out transitions.
- **Instant Startup & Background Cover Decode:** Shows the splash immediately on Frame 0 while a dedicated worker thread decodes covers off the render loop.
- **On-Console Unpacker (`kanso_unpack`):** Streams `.nsp`, `.nsz` (`NCZBLOCK` + Solid Zstd), and Base + Update BKTR merges on Switch 2 using `/switch/prod.keys` with live progress, safe cancel rollback, and optional source cleanup.
- **kaiHEN LayeredFS & Mod Manager:** Auto-selects compatible donors (`01...` / `04...`), stages `romfs`, `exefs/subsdk*`, and direct `.ips`/`.ips32` NSO patches with per-mod ON/OFF toggles, friendly `mods.ini` names, and automatic restore on startup.
- **Unified Library & Touch UI:** Scans `.nup`, `.nsp`, `.nsz`, extracted folders, `.gba`/`.gbc`/`.gb`/`.nds`/`.psp` ROMs, GameCube images (`.iso`/`.gcm`/`.rvz`/`.gcz`), and `/switch/*.nro` tools (`mGBA`, `melonDS`, `PPSSPP`, `Dolphin`, `RetroArch`, `hbmenu`). Full gamepad + native swipe/drag touch gestures, SDF + RCAS up-to-4K rendering, built-in **USB 3.0 SuperSpeed MTP**, and optional `/hbmenu.nro` default-launcher sync.
- **Kanso Companion (macOS, Windows & Linux):** Native Rust desktop companion with a guided **Setup New Switch** wizard, live USB 3.0 MTP transfers with HD cover syncing, NACP version & GitHub update detection, and arbitrary `.nro` homebrew installation.

---

## Downloads

Download `kanso-switch2.zip` (the menu `kanso.nro` and the loader `kanso-loader.nro`, unpacked to the SD card root) and **Kanso Companion** for macOS (Apple Silicon), Windows (x86_64), and Linux (x86_64) from [GitHub Releases](https://github.com/v0lumehi/kanso/releases). The Companion installs and updates both files together.

---

## Controls

| Input | Action |
|---|---|
| **D-Pad / Left Stick** | Navigate cards, lists & menus (hold to fast-scroll) |
| **A / B / Y** | Play or Unpack / Back / Game Details & Mods (`Overview`, `Mods`, `Launch`) |
| **L / R / ZL / ZR** | Toggle `Console Home ↔ Cover Flow` or `All ↔ Emulators` |
| **− / +** | Open Apps & Emulators / Open Settings |
| **Touch** | Tap, drag/flick carousel or lists, swipe tabs, left-edge swipe back |

---

## SD Card Layout

```text
sdmc:/
├── switch/kanso/kanso.nro      # Kanso launcher (+ /switch/prod.keys for NSP/NSZ unpack)
├── switch/kanso/kanso-loader.nro  # Starts every game folder; same version as kanso.nro
├── games/                      # Extracted folders, .nup, .nsp, .nsz
├── roms/{gba,gbc,nds,psp,gc}/  # Retro ROMs for standalone emulators / RetroArch
└── kanso/
    ├── covers/                 # Game artwork (<tid>.jpg / <slug>.jpg) & settings.ini
    ├── reports/                # Console error reports, copied at menu start (reports.txt: time, code, meaning)
    └── <title_id>/             # Per-game mods (mods/romfs, exefs, exefs_patches, mods.ini)
```

---

## Cover Sync & Building

```sh
# Sync 1920x1080 covers & kanso.nro via USB MTP (NS2xUSBDirect) or mounted SD
cargo run --manifest-path companion/Cargo.toml --release --bin kanso-sync-covers -- --usb --deploy-nro
cargo run --manifest-path companion/Cargo.toml --release --bin kanso-sync-covers -- --sd /Volumes/SWITCHSD --deploy-nro

# Build Switch 2 .nro files (auto-builds docker/switch2-builder.Dockerfile on first run;
# uses host Rust aarch64-unknown-none when available, or --docker-only with Docker alone;
# override image tag via KANSO_DOCKER_IMAGE=...)
./scripts/build-switch2.sh
./scripts/build-switch2.sh --docker-only

# Pack build/kanso.nro and build/kanso-loader.nro into build/kanso-switch2.zip + build/SHA256SUMS
# for a GitHub release (both NROs must carry the same NACP version), then upload both files
cargo run -p xtask -- kanso-release
gh release upload v<version> build/kanso-switch2.zip build/SHA256SUMS

# Run Rust tests, C unpacker tests (ASan+UBSan), or macOS preview
cargo test -p kanso-core
clang -std=c11 -O2 -DKANSO_UNPACK_TEST -fsanitize=address,undefined -Iplatform/common platform/common/kanso_unpack.c tests/test_unpack.c -lzstd -o /tmp/test_unpack && /tmp/test_unpack
cargo run -p kanso-preview
```

## License

MIT — see [LICENSE](LICENSE).

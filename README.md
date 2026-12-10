<p align="center">
  <img src="assets/icon.png" width="96" alt="Kanso app icon" />
</p>

<h1 align="center">Kanso (簡素)</h1>

<p align="center">
  A minimalist, GPU-rendered Nintendo Switch 2 homebrew launcher and a runtime that starts Switch 1 and Switch 2 games, written in Rust (<code>#![no_std]</code> + <code>alloc</code>).
</p>

<p align="center">
  <a href="docs/compatibility.md">Compatibility</a> ·
  <a href="docs/architecture.md">Architecture</a> ·
  <a href="docs/bring-up.md">Bring-up guide</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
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
- **On-Console Unpacker (`kanso_unpack`):** Streams `.nup`, `.nsp`, `.nsz` (`NCZBLOCK` + Solid Zstd), and Base + Update BKTR merges on Switch 2 using `/switch/prod.keys` with live progress, safe cancel rollback, and optional source cleanup.
- **Game Runtime (`kanso-loader`):** Starts unpacked Switch 1 and Switch 2 games directly, the way Proton starts Windows games: the game's own SDK runs unchanged, Kanso answers at the kernel (SVC) and service (IPC) boundary and translates the Switch 1 GPU API NVN to Vulkan on the console's Mesa/NVK driver. Video playback uses the Switch 2 hardware video decoder. See the [compatibility list](docs/compatibility.md).
- **Shader Packs & Driver:** Kanso Companion installs `nxb` (`nxbuild`) from [nxkit](https://github.com/v0lumehi/nxkit) on macOS, Windows, and Linux to build Switch 1 NVN shader packs (Kanso only uses the cross-platform `nxb` CLI, not the macOS-only `nxkit-host` runtime). Companion also installs Kanso's Vulkan driver (an OunceVK fork with the cooperative-matrix patch that the tensor upscaler needs).
- **Mods:** The loader mounts `sdmc:/kanso/<title id>/mods/romfs` over the game's RomFS and loads `mods/exefs`; the game page lists them under *Mods & Patches*.
- **Unified Library & Touch UI:** Scans `.nup`, `.nsp`, `.nsz`, extracted folders, `.gba`/`.gbc`/`.gb`/`.nds`/`.psp` ROMs, GameCube images (`.iso`/`.gcm`/`.rvz`/`.gcz`), and `/switch/*.nro` tools (`mGBA`, `melonDS`, `PPSSPP`, `Dolphin`, `RetroArch`, `hbmenu`). Full gamepad + native swipe/drag touch gestures, SDF + RCAS up-to-4K rendering, built-in **USB 3.0 SuperSpeed MTP**, and optional `/hbmenu.nro` default-launcher sync.
- **Kanso Companion (macOS, Windows & Linux):** Native Rust desktop companion with a guided **Setup New Switch** wizard, live USB 3.0 MTP transfers with HD cover syncing, NACP version & GitHub update detection, and arbitrary `.nro` homebrew installation.

---

## Downloads

Download `kanso-switch2.zip` (the menu `kanso.nro` and the loader `kanso-loader.nro`, unpacked to the SD card root) and **Kanso Companion** for macOS (Apple Silicon), Windows (x86_64), and Linux (x86_64) from [GitHub Releases](https://github.com/v0lumehi/kanso/releases). The Companion installs and updates both files together.

## Setup & Troubleshooting

- **Bootstrapping a new microSD card:** Open **Kanso Companion**, click **Setup New Switch**, insert your microSD card into a PC/Mac reader, and pick its root folder via **Select microSD…**. Companion installs `kaiHEN`, `kanso.nro` + `kanso-loader.nro`, `libouncevk.so.1`, folder structure, and optional emulators. You only need to supply `/switch/prod.keys` (for NSP/NSZ/NUP unpacking & shader packs) and an entrypoint title to launch `kaiHEN`.
- **USB 3.0 MTP:** Kanso has USB 3.0 MTP built into the menu (no separate Kai-MTP needed). Companion connects natively on **Windows** (via Windows Portable Devices / WPD — no Zadig driver swap needed), **macOS**, and **Linux**.
- **macOS "App is damaged" warning:** Because release builds are not Apple-notarized yet, run once in Terminal after unzipping:

  ```sh
  xattr -cr "/Applications/Kanso Companion.app"
  ```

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

# Check the repository rules, run the tests, or start the macOS preview of the menu
cargo run -p xtask -- check
cargo test -p kanso-core -p kanso-loader --lib
cargo run -p kanso-preview
```

## Contributing

Game reports, bug reports with logs, and pull requests are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md) and the [bring-up guide](docs/bring-up.md).

## License

MIT — see [LICENSE](LICENSE).

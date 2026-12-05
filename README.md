<p align="center">
  <img src="assets/icon.jpg" width="96" alt="Kanso app icon" />
</p>

<h1 align="center">Kanso (簡素)</h1>

<p align="center">
  A minimalist, GPU-rendered Nintendo Switch 2 homebrew game launcher written in Rust (<code>#![no_std]</code> + <code>alloc</code>), inspired by the NX2Apple Console &amp; Cover Flow design language.
</p>

---

## Screenshots

*(Captured directly on Nintendo Switch 2 hardware)*

### Console Home
![Kanso Console Home on Switch 2](docs/screenshots/console-home.jpg)

### 3D Cover Flow
![Kanso Cover Flow on Switch 2](docs/screenshots/cover-flow.jpg)

### Mixed Switch & ROM Library
![Kanso Cover Flow with Switch titles and ROMs](docs/screenshots/cover-flow-roms.jpg)

### Apps & Emulators Grid
![Kanso Apps and Emulators grid on Switch 2](docs/screenshots/apps.jpg)

### On-Console NSP / NSZ / BKTR Unpacker
![Kanso on-console NSZ decompression progress modal](docs/screenshots/unpack-progress.jpg)

---

## Features

- **Console Home & 3D Cover Flow:** Toggle cleanly (`L`/`R`, `ZL`/`ZR`, or top bar pill) between the full-bleed hero shelf and the 3D perspective carousel with GPU-blurred cover backdrops and smooth cubic-out screen transitions.
- **Instant Startup & Smooth Launching Screens:** Deferred incremental startup draws the Kanso splash immediately on Frame 0 while scanning SD titles and decoding covers in small batches; launching any game, ROM, or app displays a blurred artwork handoff card before transferring control.
- **Built-in Streaming Package Unpacker (`kanso_unpack`):** Extracts and decrypts `.nsp`, `.nsz` (`NCZBLOCK` + Solid Zstd), and Base + Update BKTR merges directly on the Switch 2 using `/switch/prod.keys`, with live byte progress, safe cancel rollback, and optional post-unpack source cleanup.
- **Smart kaiHEN LayeredFS Staging:** Automatically picks a compatible installed donor title (`01...` for Switch 1 titles, `04...` for Switch 2 titles), preserves donor `main.npdm` across mismatched IDs, stages `romfs.replace` / `romfs.whole` + `/mods/`, and automatically restores everything on startup.
- **Unified Switch + ROM + Homebrew Library:** Scans `.nup`, `.nsp`, `.nsz`, extracted `exefs/` folders, `.gba`/`.gbc`/`.gb`/`.nds`/`.psp` ROMs, and `/switch/*.nro` homebrew apps (`hbmenu (Original)` pinned). Native Switch 2 emulators (`mGBA`, `melonDS`, `PPSSPP`, plus `RetroArch` cores) launch directly with quoted `sdmc:` arguments.
- **Controller + Native Touch & Swipe Gestures:** Full gamepad navigation (including held D-Pad and analog stick fast scrolling) alongside 1:1 Cover Flow / Home drag & flick momentum, vertical Apps grid scrolling, tab/filter swipes, and left-edge swipe back.
- **Crisp Up-to-4K Rendering:** Custom GLES 2.0 / GL 3.2 SDF renderer with mipmapping, 5-tap bilinear Catmull-Rom Bicubic upscaling, and adaptive neighborhood-clamped RCAS sharpening.
- **Reversible Default Launcher:** Optional `/hbmenu.nro` integration with original `hbmenu` backup at `/switch/hbmenu/hbmenu.nro` and automatic startup binary sync.

---

## Controls & Gestures

| Input | Action |
|---|---|
| **D-Pad / Left Stick** | Navigate cards, tiles, lists, and hold Left/Right/Up/Down to fast-scroll |
| **A** | Launch / Unpack / Activate focused item |
| **B** | Back / Return to Home |
| **Y** | Open Game Details (`Overview`, `Mods & Patches`, `Launch Options`) |
| **L / R / ZL / ZR** | Toggle `Console Home ↔ Cover Flow` or `All apps ↔ Emulators` |
| **− (Minus)** | Open Apps & Emulators browser |
| **+ (Plus)** | Open Settings |
| **Touch Drag / Flick** | Scrub Cover Flow or Console Home horizontally; scroll Apps vertically |
| **Horizontal Swipe (GamePage / Apps)** | Switch tabs or filter pills |
| **Left-Edge Swipe Right** | Navigate back to Home |

---

## SD Card Layout

Place Kanso on your Switch 2 microSD card alongside your library:

```text
sdmc:/
├── switch/
│   ├── kanso/
│   │   ├── kanso.nro           # Kanso launcher binary
│   │   └── nx2-game.nro        # Optional direct NUP loader
│   ├── prod.keys               # Required for on-console NSP/NSZ unpacking
│   ├── mgba.nro                # Optional standalone GBA / GBC emulator
│   ├── melonds/melonds-switch2.nro
│   └── ppsspp-nx/PPSSPP-switch2.nro
├── games/                      # Extracted game folders, .nup, .nsp, .nsz
├── roms/
│   ├── gba/
│   ├── gbc/
│   ├── nds/
│   └── psp/
└── kanso/
    ├── covers/                 # Normalized 1920x1080 baseline JPEGs (<tid>.jpg or <slug>.jpg)
    └── settings.ini            # Persistent launcher settings
```

> [!NOTE]
> Switch 1 titles (`01...` Title ID) running through kaiHEN LayeredFS require at least one compatible Switch 1 title installed on console/SD as a donor. Switch 2 titles (`04...`) require a Switch 2 donor.

---

## Cover Sync (`scripts/sync-covers.py`)

`scripts/sync-covers.py` is cross-platform (**macOS, Linux, Windows**) and resolves, normalizes (1920×1080 baseline JFIF JPEG), and deploys covers and `build/kanso.nro` across all supported consoles.

Artwork lookup priority:
1. Curated `assets/cover_catalog.json` + Switch Title ID lookups (Nintendo Europe CleanArt, Nintendo US Store, `blawar/titledb` EU/DE/US)
2. **SteamGridDB API v2** (optional `--sgdb-key` / `SGDB_API_KEY`) — ideal for ROM hacks & custom grids
3. **PokéHarbor WP REST API** (zero-key dynamic Pokémon ROM-hack lookup)
4. **Libretro Thumbnails** (`Named_Boxarts` / `Named_Titles` across GBA, GBC, GB, NDS, 3DS, PSP, PS1, SNES, NES, N64, Mega Drive, Dreamcast, GameCube, Wii, Switch)
5. **Nintendo Europe CleanArt** title search

```sh
# Sync covers & kanso.nro directly over USB MTP (NS2xUSBDirect)
python3 scripts/sync-covers.py --usb --deploy-nro

# Sync to a mounted microSD card (macOS / Linux / Windows)
python3 scripts/sync-covers.py --sd /Volumes/SWITCHSD --deploy-nro

# Preview dynamic artwork URLs without downloading
python3 scripts/sync-covers.py --dry-run --platform gba --games "Metroid: Zero Mission" "Pokemon Inclement Emerald"
```

Optional PC dependency: `pip install pillow` (or ImageMagick / `ffmpeg`; macOS also falls back to built-in `AppKit`).

---

## Building & Testing

### Switch 2 (`.nro`)
Requires `rustup` (`aarch64-unknown-none`) and the `libounce` Switch 2 toolchain Docker image (`emerald-nx-switch2-builder:latest`):

```sh
./scripts/build-switch2.sh
# Output: build/kanso.nro
```

### Desktop Live Preview & Unit Tests
```sh
# Run core no_std library, UI state, LayeredFS & gesture tests
cargo test -p kanso-core

# Run on-console C unpacker AES / NSP / NSZ / BKTR tests with ASan + UBSan
clang -std=c11 -O2 -Wall -Wextra -DKANSO_UNPACK_TEST -fsanitize=address,undefined \
  -Iplatform/common platform/common/kanso_unpack.c tests/test_unpack.c -lzstd -o /tmp/test_unpack && /tmp/test_unpack

# Launch interactive macOS GL 3.2 preview or capture a headless PNG
cargo run -p kanso-preview
cargo run -p kanso-preview -- --snap /tmp/home.png --view home
```

---

## Project Structure

- `crates/kanso-core` — `#![no_std]` application state machine, UI views, Manrope font atlas, library/ROM/tool scanner, LayeredFS stager, and JPEG/PNG decoder
- `crates/kanso-gl` — Shared OpenGL ES 2.0 / GL 3.2 SDF renderer with Catmull-Rom bicubic upscaling & adaptive RCAS
- `crates/kanso-switch` — `#![no_std]` C ABI bridge for Switch 2 (`libkanso_switch.a`)
- `crates/kanso-preview` — Desktop SDL2/glutin interactive preview and headless snapshot harness
- `platform/common` — Self-contained streaming C unpacker (`kanso_unpack.{h,c}`) for AES-128 XTS/CTR, PFS0, NCZ (`NCZBLOCK` & solid Zstd), and BKTR merges
- `platform/switch2` — Native `libounce` / EGL / HID / touch / NS / unpack worker host
- `scripts/sync-covers.py` — Cross-platform cover resolver, normalizer, SD deployer, and USB MTP uploader

## License

MIT — see [LICENSE](LICENSE).

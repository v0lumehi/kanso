# Game compatibility

This list shows the games that were started with Kanso on a Switch 2, and how far they get. It is written by hand from
test runs. A game that is not in the list was not tested. To add a game or change a status, open a
[game report](https://github.com/v0lumehi/kanso/issues/new?template=game_report.yml).

Last update: Kanso 0.2.33, 2026-12-19.

## Status levels

| Status | Meaning |
|---|---|
| **Playable** | Starts and reaches gameplay. You can play it without large problems. |
| **In-game** | Reaches gameplay, but has problems with graphics, sound, speed or stability. |
| **Menus** | Reaches menus or an intro, but not gameplay (or stops at the start of gameplay). |
| **Boots** | The game starts, but shows no picture or stops before its first menu. |
| **Not tested** | The game is on a test card, but there is no result for the current version. |

## Switch 1 games

| Game | Title ID | Status | Notes |
|---|---|---|---|
| Celeste | `01002b30028f6000` | Playable | 60 fps. |
| Pokémon Brilliant Diamond | `0100000011d90000` | Playable | |
| Super Mario Galaxy | `010099c022b96000` | Playable | Vulkan title. Its videos use the Switch 2 hardware video decoder. |
| Octopath Traveler II | `0100a3501946e000` | Playable | 30 fps. |
| Super Smash Bros. Ultimate | `01006a800016e000` | Playable | 60 fps. |
| Ori and the Will of the Wisps | `01008dd013200000` | Playable | 60 fps. |
| Animal Crossing: New Horizons | `01006f8002326000` | Playable | 30 fps. |
| Pokémon Scarlet | `0100a3d008c5c000` | Playable | 30–60 fps (49 fps gameplay at 1080p). |
| Castlevania: Belmont's Curse | `0100ba4026e94000` | Playable | 53–60 fps gameplay (Paris docks). |
| Hades | `0100535012974000` | Playable | Vulkan title. 60 fps. |
| Octopath Traveler | `010057d006492000` | Playable | 30 fps. |
| Super Mario Galaxy 2 | `0100fd8022daa000` | Playable | Vulkan title. 60 fps. |
| Minecraft | `0100d71004694000` | Playable | Vulkan title. 60 fps. |
| Pikmin 4 | `0100b7c00933a000` | Playable | 30 fps. |
| Balatro | `0100cd801ce5e000` | Playable | OpenGL/EGL title (via `libouncevk-gl.so.1`). 60 fps. |
| Pokémon Sword | `0100abf008968000` | Playable | 30 fps. |
| Hollow Knight | `0100633007d48000` | Playable | 60 fps. |
| Super Mario Party Jamboree | `0100965017338000` | Playable | 60 fps gameplay (43–44 fps during 1080p video playback). |
| Final Fantasy Resonance | `0100606026f12000` | Playable | 30 fps. |
| Xenoblade Chronicles 3 | `010074f013262000` | Playable | 30 fps. |
| Mario Kart 8 Deluxe | `0100152000022000` | Playable | 60 fps. |

## Switch 2 games

| Game | Title ID | Status | Notes |
|---|---|---|---|
| Mario Kart World | `0400c3f00006e000` | Playable | |
| Super Mario Bros. Wonder – Nintendo Switch 2 Edition | `040015100b514001` | Playable | |
| The Legend of Zelda: Tears of the Kingdom – Nintendo Switch 2 Edition | `0400f2c0115b6001` | Playable | |
| Fire Emblem: Fortune's Weave | `04007ef01f8ae000` | Playable | |
| Pokémon Pokopia | `0400a3a01ee4c000` | Playable | 60 fps. |
| The Legend of Zelda: Ocarina of Time | `0400486024dec000` | Playable | 60 fps. |
| Kirby Air Riders | `040077201be50000` | Playable | 60 fps. |
| Donkey Kong Bananza | `040074a01bf12000` | Playable | |

## What you need for each game

- Your own dump of the game, unpacked on the SD card in `sdmc:/games/` (the menu unpacks `.nsp`, `.nsz` and `.nup`).
- For Switch 1 NVN games: a shader pack built with `nxb` (`nxbuild`) from [nxkit](https://github.com/v0lumehi/nxkit). Kanso only uses the cross-platform `nxb` CLI (not the macOS-only `nxkit-host` runtime). Kanso Companion downloads prebuilt `nxb` releases automatically on macOS (`macos-arm64`), Windows (`windows-x86_64`), and Linux (`linux-x86_64`), and builds the pack.
- The Kanso Vulkan driver (the OunceVK fork). Kanso Companion installs it.

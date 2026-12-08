# Third-Party Notices

## OunceMTP (`platform/switch2/mtp/`)

Kanso's built-in USB 3.0 SuperSpeed MTP responder and Switch 2 `usb:ds` transport are derived from [OunceMTP / NS2xUSBDirect](https://github.com/blueshockz47/NS2xUSBDirect), licensed under the ISC License:

```text
ISC License

Copyright (c) 2026 OunceMTP contributors

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

## `nx2-relink` (`crates/kanso-loader/`, `platform/switch2/loader/`)

Kanso's Switch 2 direct-game loader (`kanso-loader.nro`) adapts the ZBIC-to-Zstd transcoder design and Switch 2 SVC / `appletOE` / heap / PreselectedUser runtime conventions from [Olmectron/nx2-relink](https://github.com/Olmectron/nx2-relink), licensed under the MIT License:

```text
MIT License

Copyright (c) 2026 Olmectron

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## nxnative (`crates/kanso-loader/src/shims/`, `crates/kanso-loader/src/shim_audit.rs`)

Kanso's HLE shims for `nn::friends`, `nn::pctl`, `nn::bcat`, `nn::ssl`, `nn::account`, `nn::aoc`, `nn::fs`, `nn::err` and `nn::diag`, and the reference catalog of the shim audit, follow the HLE behaviour notes of [seedds/nxnative](https://github.com/seedds/nxnative), licensed under the MIT License:

```text
MIT License

Copyright (c) 2026 seedds

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## NVN function names (`crates/kanso-nvn/data/nvn_names.txt`)

The file lists the names of the 743 functions of the NVN API, one per line. It is a copy of
`crates/nxkit-nvn/data/nvn_names.txt` of the nxkit repository (<https://github.com/v0lumehi/nxkit>, same owner),
commit `fa6c203b56aaae2338e52d65d1d602a6064e2bcc`. nxkit is MIT licensed (Copyright (c) 2026 v0lumehi); its
`THIRD_PARTY.md` names no other licence for this file. The file holds only names of functions that a game looks up
by string. Kanso uses it (`kanso_nvn::nvn_names`) to give every name that it does not implement its own stub, and
to report which functions are covered.

## Console logos (`assets/logos/`)

The menu shows the console of a game with the console's logo (`crates/kanso-core/src/logo_glyphs.rs`). The images
are from Wikimedia Commons, downloaded on 2026-12-07 as rendered PNG files. Each was cut to its edges, made one
colour (white with an alpha channel) and made smaller; `gba.png` keeps the letters without their outline, and
`nds.png` and `psp.png` are without the trademark sign (`psp.png` also without the line "PlayStation Portable").
`gbc_0.png` to `gbc_5.png` and `gba_0.png`, `gba_1.png` are the two Game Boy logos cut into one image for each
colour, for the launch screen.

| File | Source |
| --- | --- |
| `switch1.png` | <https://commons.wikimedia.org/wiki/File:Nintendo_Switch_Logo_(without_text).svg> |
| `switch2.png` | <https://commons.wikimedia.org/wiki/File:Nintendo_Switch_2_logo_transparent_without_text.svg> |
| `nds.png` | <https://commons.wikimedia.org/wiki/File:Nintendo_DS_Logo.svg> |
| `gba.png` | <https://commons.wikimedia.org/wiki/File:Game_Boy_Advance_logo.svg> |
| `gbc.png` | <https://commons.wikimedia.org/wiki/File:Game_Boy_Color_logo_horizontal.svg> |
| `psp.png` | <https://commons.wikimedia.org/wiki/File:PSP_Logo.svg> |
| `gamecube.png` | <https://commons.wikimedia.org/wiki/File:Nintendo_GameCube_Official_Logo.svg> |

Wikimedia Commons marks each of these files as in the public domain, because it has only simple shapes and text
and does not meet the threshold of originality for copyright. The logos are trademarks of Nintendo Co., Ltd.
(`psp.png`: Sony Interactive Entertainment Inc.). Kanso uses them only to name the console a game is for. Kanso is
not affiliated with, endorsed by or sponsored by these companies.

`assets/logos/loader/switch1.pgm` and `switch2.pgm` are `switch1.png` and `switch2.png` as small greyscale
pictures (the alpha channel, 37 pixels high). The loader shows them on its loading screen
(`crates/kanso-loader/src/splash.rs`).

## Cover images (`companion/crates/kanso-sync/src/covers/`)

The Companion downloads cover images at run time, when the user starts a cover sync. Kanso does not contain these
images and does not distribute them.

| Source | Use |
| --- | --- |
| Nintendo of Europe game search (`searching.nintendo-europe.com`) | Images for Switch titles, and wide images for GameCube titles, found by title |
| GameTDB (`www.gametdb.com/wiitdb.txt`, `art.gametdb.com`) | The list that gives the title of a GameCube disc ID, and GameCube box art by disc ID when Nintendo has no wide image. No licence text was found for this data |
| libretro-thumbnails (<https://github.com/libretro-thumbnails>) | Title screens and screenshots for PSP games, and box art by name as the last source |

## FFmpeg, dav1d and zlib (linked into `kanso-loader.nro`)

The loader decodes the videos of Switch 1 games in software: the emulated NVIDIA driver service
(`crates/kanso-loader/src/nvdrv/`) gives each frame that a game sends to the video decoder (NVDEC) to FFmpeg's
decoders (`ff_vp9_decoder`, `ff_h264_decoder`, `ff_vp8_decoder`). The libraries are not in this repository. The
build (`scripts/build-switch2.sh`) links them statically from the devkitPro packages in the build image:

| Package | Version | Libraries | Licence |
| --- | --- | --- | --- |
| `switch-ffmpeg` (FFmpeg, <https://ffmpeg.org>) | 7.1-5 | `libavcodec.a`, `libavutil.a`, `libswresample.a` | LGPL-2.1-or-later code, built with `--enable-gpl` (see below) |
| `switch-dav1d` (dav1d, <https://code.videolan.org/videolan/dav1d>) | 1.5.0-1 | `libdav1d.a` (FFmpeg's AV1 decoder needs it) | BSD-2-Clause |
| `switch-zlib` (zlib, <https://zlib.net>) | 1.3.1-1 | `libz.a` | zlib licence |

The `switch-ffmpeg` package is configured with `--enable-gpl` (its configure line is in `libavcodec.a`). Such a
build of FFmpeg is under the GNU General Public License, version 2 or later. A binary linked with it is then under
GPL-2.0-or-later as a whole: **the distributed `kanso-loader.nro` is under GPL-2.0-or-later**, and whoever
distributes it must offer the complete corresponding source code (Kanso's source and the source of these
libraries) under that licence. The source code of Kanso itself stays under the MIT License (`LICENSE`); the MIT
terms let it be combined with GPL code. `kanso.nro` (the menu) does not link FFmpeg and is not affected.

The link keeps all decoders of the library, not only the three that Kanso uses: `avcodec_alloc_context3` refers to
the list of all codecs. Before a release, a build of FFmpeg of Kanso's own may replace the package: configured
without `--enable-gpl` (LGPL-2.1-or-later) and with only the needed decoders (`--disable-everything
--enable-decoder=vp9,h264,vp8`). The loader then stays under the LGPL terms for the FFmpeg part, which ask that
the user can relink the loader with a changed FFmpeg (for example by giving the object files of the loader).

The BSD-2-Clause licence of dav1d asks that its copyright notice and licence text go with a binary
distribution; a release of the loader must include them (they are in the dav1d source, file `COPYING`).

FFmpeg is a trademark of Fabrice Bellard, originator of the FFmpeg project.

## Ryujinx, libdrm and NVIDIA open-gpu-doc (`crates/kanso-nvdrv/`)

The emulated NVIDIA driver service in `crates/kanso-nvdrv` (the `nvdrv` commands, `/dev/nvmap`, `/dev/nvhost-ctrl`, the host1x channels, NVDEC and VIC) is Kanso's own Rust code. Its register numbers, struct layouts and behaviour were taken from these sources, all under the MIT License:

- [Ryujinx](https://github.com/Ryujinx/Ryujinx) (the original repository is gone; read from mirrors): `Ryujinx.HLE/HOS/Services/Nv` (`INvDrvServices`, `NvHostChannelDeviceFile`, `NvHostCtrlDeviceFile`, `NvHostEvent`, `NvMapDeviceFile`), `Ryujinx.Graphics.Host1x` (`Host1xDevice`, `ThiDevice`, `ThiRegisters`, `Host1xClass`, `Host1xClassRegisters`, `OpCode`, `ClassId`), `Ryujinx.Graphics.Nvdec` (`NvdecRegisters`, `ApplicationId`, `NvdecDevice`, the H.264, VP8 and VP9 decoders and their `Types`), `Ryujinx.Graphics.Nvdec.FFmpeg` (`SpsAndPpsReconstruction`, `H264BitStreamWriter`, the H.264 and VP8 decoders), `Ryujinx.Graphics.Nvdec.Vp9` (`Entropy`, the default probability tables), `Ryujinx.Graphics.Vic` (`VicRegisters`, `VicDevice`, `Blender`, `Types`, `Image/SurfaceReader`, `SurfaceWriter`, `SurfaceCommon`).
- [libdrm](https://gitlab.freedesktop.org/mesa/drm): `tests/tegra/vic40.c` and `vic40.h` (VIC 4.0 config struct and rectangle convention).
- [NVIDIA open-gpu-doc](https://github.com/NVIDIA/open-gpu-doc): `classes/video/clc5b0.h`, `nvdec_drv.h` (NVDEC methods and codec ids).

```text
MIT License

Copyright (c) Ryujinx Team and Contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

libdrm's Tegra test files and NVIDIA open-gpu-doc carry the same MIT permission notice with their own copyright lines (NVIDIA Corporation).

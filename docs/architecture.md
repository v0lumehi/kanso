# Kanso architecture

This document describes how Kanso is built: the parts on the SD card and on the desktop, the path from the menu to a
running game, and the rules a contributor must follow. All paths are relative to the repository root. Where the
code does not answer a question, the text says so.

## 1. Overview and design principles

Kanso is a homebrew launcher for the Nintendo Switch 2 and a runtime that starts Switch 1 and Switch 2 games on it.
The model is Proton: the game's own SDK (`nn::`, `nv::`, NVN) runs unchanged inside the Kanso process. Kanso sits at
two narrow boundaries, the kernel calls (SVC) and the service messages (IPC), and it translates the Switch 1 GPU
API NVN to Vulkan on the Switch 2 driver (OunceVK, a Mesa/NVK build). The repository is Rust only. The code that
runs on the console is `no_std` with `alloc`; host tests run the same code with `std`.

The principles:

- **Narrow boundary.** Kanso patches the game's `SVC` instructions and binds a small set of SDK symbols to its own
  shims. Everything else in the SDK runs as shipped and talks to the real Horizon services of the Switch 2. Kanso
  answers a service itself only where the Switch 2 refuses it or where the console cannot provide it (for example
  `nvdrv`, offline network services).
- **The game's SDK runs unchanged.** The loader links the game's own modules (`main`, `subsdk*`, `sdk`) and calls
  `nn::init::Start` or `nnMain`. Kanso does not reimplement the SDK.
- **Thin title layer with evidence.** Facts about a game or an engine live in one crate,
  [`crates/kanso-titles`](../crates/kanso-titles/src/lib.rs). Each value has its evidence (a test, a device log, or
  a note that it is unverified). Every other crate asks the resolved profile a question and never asks "is this
  game X?". The title layer holds no workarounds for core bugs: a core defect is fixed in the core.
  `cargo run -p xtask -- check` enforces this (section 10).
- **Measure before changing the runtime.** A crash or a stall gets a measurement first (a flag file, a lock-free
  counter, a log line). Module docs name the run that proved a behaviour (for example `run 2026-12-08-mario18` in
  [`crates/kanso-svc/src/svc_table.rs`](../crates/kanso-svc/src/svc_table.rs)). Many modules start with
  "Measurement:" and stay in the build behind a flag file (section 8).

## 2. The parts

### On the SD card

| Path | Part | Built from |
| --- | --- | --- |
| `sdmc:/switch/kanso/kanso.nro` | The menu | [`crates/kanso-switch`](../crates/kanso-switch/src/lib.rs) (platform) + [`crates/kanso-core`](../crates/kanso-core/src/lib.rs) (UI, library, launch) + [`crates/kanso-gl`](../crates/kanso-gl/src/lib.rs) (renderer) |
| `sdmc:/switch/kanso/kanso-loader.nro` | The loader ("Kanso Direct") | [`crates/kanso-loader`](../crates/kanso-loader/src/lib.rs) and the domain crates |
| `sdmc:/switch/kanso/libouncevk.so.1` | The Vulkan driver (fork with the cooperative-matrix patch) | not in this repository; installed by the Companion from [`registry/packages.json`](../registry/packages.json) |
| `sdmc:/games/switch1/…`, `sdmc:/games/switch2/…` | Game folders and packages | the menu's unpacker or the Companion |
| `sdmc:/kanso/` | Settings, saves, mods, shader packs, logs | menu, loader, Companion |

The per-title folder `sdmc:/kanso/<title id>/` holds `save/`, `mods/exefs/`, `mods/romfs/`, `exefs_patches/`,
`game.cfg`, the shader pack in `switch2/` (`shaders.spvpack`, `switch2_pack.json`, `skipped.json`), the per-game
settings `switch2/runtime.ini` and `switch2/caps.ini`
([`crates/kanso-core/src/game_settings.rs`](../crates/kanso-core/src/game_settings.rs)), the Vulkan pipeline cache
`vk_pipeline.cache` and `shader_gaps.txt`. Run logs go to `sdmc:/kanso/logs/<title id>/` (section 4.7).

A game folder that the loader starts has `exefs/main.npdm`, `exefs/main`, `exefs/subsdk*`, `exefs/sdk`,
`romfs.bin` (or an extracted `romfs/` tree), `control.nacp` and for add-ons `aoc/<index>.romfs`.

### On the desktop

The Companion is a separate Cargo workspace in [`companion/`](../companion/Cargo.toml):

- [`companion/crates/kanso-companion`](../companion/crates/kanso-companion/src/main.rs): the desktop app (macOS,
  Windows, Linux), built on the `rune` UI toolkit.
- [`companion/crates/kanso-sync`](../companion/crates/kanso-sync/src/lib.rs): the library behind it, plus the
  command line tools `kanso-sd`, `kanso-run` and `kanso-sync-covers` in
  [`companion/crates/kanso-sync/src/bin/`](../companion/crates/kanso-sync/src/bin/kanso-sd.rs).

The Companion depends on `kanso-titles` from the main workspace, so the menu, the loader and the Companion agree on
the graphics API and engine of a title.

### How the menu starts the loader

[`crates/kanso-core/src/launch.rs`](../crates/kanso-core/src/launch.rs) decides how a library entry starts:

- a homebrew `.nro` starts directly;
- a ROM starts through an emulator `.nro` (mGBA, melonDS, PPSSPP, Dolphin, RetroArch cores);
- a `.nup`, `.nsp` or `.nsz` must be unpacked first;
- a game folder starts through the loader. The folder must have `exefs/`. A Switch 1 game must have a shader pack
  in `/kanso/<program id>/switch2/` (`has_shader_pack`); otherwise the menu shows `MISSING_SHADER_PACK`. A save of
  another launcher is imported once ([`crates/kanso-core/src/save_import.rs`](../crates/kanso-core/src/save_import.rs)).

The menu then calls `envSetNextLoad` through `launch_homebrew_impl` in
[`crates/kanso-switch/src/sys.rs`](../crates/kanso-switch/src/sys.rs) with this command line:

```text
"sdmc:/switch/kanso/kanso-loader.nro" "sdmc:<game folder>" menu=sdmc:/switch/kanso/kanso.nro
```

The menu exits, the homebrew loader (hbloader) starts the loader NRO, and the loader sets the next load back to the
menu path, so the menu returns when the game ends. The menu also polls `/kanso/autolaunch.txt`
(`AutolaunchPoller` in `sys.rs`): a line there starts a game folder or an `.nro` without input. `kanso-sd launch`
and `kanso-run` use this.

The loader needs `ldr:ro` (`ldrRoInitialize`). The loader reports "requires kaiHEN" when that call fails.

## 3. Launch path

```mermaid
flowchart TD
    menu["Menu kanso.nro<br/>kanso-core launch.rs"] -->|"envSetNextLoad: loader, game folder, menu="| hbl["hbloader starts kanso-loader.nro"]
    hbl --> heap["entry.rs __libnx_initheap: host heap split"]
    heap --> main["entry.rs run_main: main.npdm, control.nacp, game.cfg, run folder"]
    main --> split{"Switch 1 title and no exact NSO split yet?"}
    split -->|"yes: restart itself with nso_mb=N"| hbl
    split -->|no| shims["register shims: shims/*, ovk_nvn (Switch 1 only)"]
    shims --> nso["nso_loader.rs per module: NSO to NRO0, IPS patches, SVC thunks, inline shims, ldrRoLoadNro"]
    nso --> link["elf_link.rs Linker: relocations, Shim Override Table"]
    link --> vk["Switch 1: kanso_ouncevk_init: Vulkan device, shader pack, pipeline cache"]
    vk --> arm["exc::install, bootwd::start, release hid/time, hand_main_tail_to_game"]
    arm --> sdk["nn::init::Start or nninitStartup + nnMain: the game's SDK starts"]
    sdk --> threads["game threads"]
    threads -->|"SVC instruction patched to thunk"| svc["svc/entry_asm.rs kanso_svc_entry, svc/mod.rs kanso_svc_dispatch"]
    svc -->|"allowed"| kernel["Switch 2 kernel"]
    svc -->|"SendSyncRequest"| ipc["svc/ipc.rs: real service, stand-in, nvdrv"]
    threads -->|"nn:: symbols bound to shims"| hle["shims/: fs, account, oe, err, swkbd, pl"]
    threads -->|"NVN calls"| rec["ovk_nvn: record OvkCmd per command buffer"]
    rec -->|"nvnQueueSubmitCommands"| replay["ovk_vk/replay.rs: replay to Vulkan"]
    replay -->|"nvnQueuePresentTexture"| present["ovk_vk/present.rs: upscale or tensor, overlays, vkQueuePresentKHR"]
    threads -->|"vk calls of a Vulkan title"| pass["ovk_vk/pass*.rs: passthrough to OunceVK"]
```

## 4. The loader

The loader is one crate, [`crates/kanso-loader`](../crates/kanso-loader/src/lib.rs), layer `runtime`. It is linked
as a shared NRO against `libounce.so.1` and `libouncevk.so.1`
([`scripts/build-switch2.sh`](../scripts/build-switch2.sh); the link audit in
[`crates/xtask/tests/e2e_common/audit.rs`](../crates/xtask/tests/e2e_common/audit.rs) checks both `NEEDED`
entries). Pure logic lives in domain crates so that host tests can run it: `kanso-svc` (SVC policy, IPC framing,
shim lock rules), `kanso-nvdrv` (the `nvdrv` service), `kanso-nvn` (NVN formats and layouts), `kanso-vk` (the
command IR and Vulkan helpers), `kanso-titles` (profiles), `kanso-unpack` (RomFS layout).

The entry is [`crates/kanso-loader/src/entry.rs`](../crates/kanso-loader/src/entry.rs). A Switch 2 title is one whose
title id starts with `0x04` (`is_switch2 = (title_id >> 56) == 0x04`).

### 4.1 NSO loading and linking

1. **Heap first.** `__libnx_initheap` (`initheap_impl`) sets the process heap before `main`. On the first start of
   a Switch 1 title the loader reads the NSO headers, computes the memory the modules need, and restarts itself with
   `nso_mb=<N>` through `envSetNextLoad`. The second start splits the heap exactly into the host allocator and an NSO
   arena. A Switch 2 title starts once.
2. **Modules.** The loader looks for `main`, `subsdk0..9` and `sdk`, first in `/kanso/<tid>/mods/exefs/`, then in
   `<game>/exefs/`.
3. **NSO to NRO0.** [`crates/kanso-loader/src/nso.rs`](../crates/kanso-loader/src/nso.rs) decompresses the segments
   (LZ4, and on Switch 2 SDK 22+ the ZBIC format, which
   [`crates/kanso-loader/src/zbic.rs`](../crates/kanso-loader/src/zbic.rs) turns back into Zstandard frames), applies
   IPS/IPS32 patches from `/kanso/<tid>/exefs_patches/` whose name matches the build id, adjusts the
   `.data.rel.ro` boundary, and writes a page-aligned NRO0 image into the NSO arena.
4. **Patching before load.** `load_single_nso` in
   [`crates/kanso-loader/src/nso_loader.rs`](../crates/kanso-loader/src/nso_loader.rs) calls `patch_nro_svc_thunks`
   (every `SVC #n` with `n < 0xC0`, except `0x36`, becomes a branch to a 24-byte thunk that enters
   `kanso_svc_entry`) and `patch_nro_inline_shims` (direct calls into shimmed functions become branches to the
   shim). Then `ldrRoLoadNro` maps the image.
5. **Linking.** [`crates/kanso-loader/src/elf_link.rs`](../crates/kanso-loader/src/elf_link.rs) is an AArch64 ELF64 +
   `MOD0` dynamic linker. Its Shim Override Table is checked before the game's own exports, so a registered shim
   wins over the SDK symbol. It applies `RELATIVE`, `ABS64`, `GLOB_DAT`, `JUMP_SLOT`, `TLS_TPREL64` and RELR
   relocations. Optional middleware imports that no module defines get a stub that returns 0
   (`is_optional_import_symbol`).
6. **Import audit.** [`crates/kanso-loader/src/shim_audit.rs`](../crates/kanso-loader/src/shim_audit.rs) logs every
   import that runs SDK code in a library Kanso partly shims. Such an import often means a missing shim.
7. **Hand-off.** The loader resolves `nn::init::Start` (5 or 4 arguments), `nninitStartup` and `nnMain`, runs init
   arrays through the SDK's callback, and passes a host-arguments block from the title profile
   ([`crates/kanso-loader/src/host_args.rs`](../crates/kanso-loader/src/host_args.rs)).

### 4.2 The SVC layer

The game's `SVC` instructions go to `kanso_svc_entry` in
[`crates/kanso-loader/src/svc/entry_asm.rs`](../crates/kanso-loader/src/svc/entry_asm.rs). It saves the registers
and runs `kanso_svc_dispatch` ([`crates/kanso-loader/src/svc/mod.rs`](../crates/kanso-loader/src/svc/mod.rs)) on one
of 32 own stacks of 64 KiB (on the game's stack when all are taken). When the dispatcher returns 0, the entry runs the
real `svc n` from the `kanso_svc_stubs` table.

The dispatcher has three parts:

- **Recorders**, always on: first call of each SVC, `last_svc` (last SVC per thread, for the crash report),
  `wait_trace`, `arb_trace`, watchdog counters.
- **Arms** (`dispatch_arms`) for calls the loader handles itself: `SendSyncRequest` (IPC, 4.3), `ConnectToNamedPort`
  (notes `sm:`), `CloseHandle`/`ResetSignal`/`ClearEvent`/`WaitSynchronization` on loader handles, `SetHeapSize`,
  `GetInfo`, `Map/UnmapPhysicalMemory`, memory permission and attribute calls, `CreateEvent`, `SignalEvent`,
  `SetThreadCoreMask`, `CreateThread`, `ExitProcess`, `Break`, `OutputDebugString`, `SetThreadActivity`.
- **The policy table** for the rest: [`crates/kanso-svc/src/svc_table.rs`](../crates/kanso-svc/src/svc_table.rs).
  Every SVC `0x00..0xBF` has one action and a proof:
  - `Allowed` (pass-through): the call may go to the Switch 2 kernel. Proof is a run in which a game made the call
    and went on, or the loader's own use.
  - `Emulated`: the loader makes the call; the kernel never sees it. `CreateEvent` (`0x45`) is here because the
    Switch 2 kernel ends the Kanso process at that call without a report. The loader keeps its own events
    ([`crates/kanso-svc/src/events.rs`](../crates/kanso-svc/src/events.rs),
    [`crates/kanso-loader/src/svc/events.rs`](../crates/kanso-loader/src/svc/events.rs), handles `0x4xxx_xxxx`).
    `ExitProcess`, `Break` and `OutputDebugString` are also emulated.
  - `Unknown` (refuse): not given to the kernel. One log line per SVC and `NotImplemented` (`0x4201`) for the game.
    `ReturnFromException` (`0x28`) is refused because it ends the process on Switch 2.

  `refuse_unlisted` applies the table only when `SVC_IS_SWITCH2` is set, which `entry.rs` sets for a Switch 2 title
  id; for a Switch 1 title every call that no arm answers goes to the kernel. The table's own doc speaks of Switch 1
  games, so which scope is intended is unclear from the code.

Switch 1 and Switch 2 titles differ in the arms:

| Call | Switch 1 title | Switch 2 title |
| --- | --- | --- |
| `SetHeapSize` | kernel (the game heap comes from the `nn::os` heap shims, 4.6) | loader: grows the kernel heap above the host heap, refuses requests above the game maximum |
| `GetInfo` | kernel, core mask clamped | loader answers memory types 6, 7, 21, 22 with the size it tells the game |
| `MapPhysicalMemory` | kernel | kernel; on `LimitReached` the loader shrinks the kernel heap to what is in use and retries |
| `SetThreadCoreMask` | clamped to the cores the process has | kernel |
| `CreateThread` | core clamped; a default-core thread is pinned to core 0 when the profile says so (`pin_default_core0`) | core clamped only |

Before you add a new kernel call to loader code, check that the Switch 2 kernel permits it in the Kanso process: a
forbidden call ends the process with no exception and no crash report.

### 4.3 IPC and service emulation

`handle_sync_request` in [`crates/kanso-loader/src/svc/ipc.rs`](../crates/kanso-loader/src/svc/ipc.rs) sees every
IPC message of the game. The default is pass-through: the loader sends the message to the real session and only
watches the answer (session names, handles, logs). It steps in at these points:

- **`sm:` GetService.** The loader records which service a handle belongs to. When the system refuses a service,
  the loader may answer instead:
  - `nvdrv`, `nvdrv:a`, `nvdrv:s`, `nvdrv:t`: the emulated NVIDIA driver service (below).
  - `audout:u`, `audin:u`, `audren:u` for a Switch 1 title: the loader opens the matching manager through the
    Switch 2 `aud:u` service (`kanso_shims_open_audu_manager`) and hands that session to the game. The flag file
    `no_audio` turns this off.
  - Other refused services get a stood-in session (`0x4xxx_xxxx`) with an offline answer from
    [`crates/kanso-svc/src/stood.rs`](../crates/kanso-svc/src/stood.rs): `nifm:u`, `lm`, `pctl:a`, `bcat:u`,
    `friend:u`, `prepo:u`, `bsd`, `sfdnsres`, `nsd`. Core services (`nv`, `vi:`, `gsv`, `hid`, `fsp`, `applet`,
    `aud`, `ldr`, `sm:`, `lm`, `apm`, `set`, `time`, `pl:`) are never stood in.
  - The flag file `stand_in` lists services to stand in although `sm` gives them
    ([`crates/kanso-loader/src/svc/stand_in.rs`](../crates/kanso-loader/src/svc/stand_in.rs)).
- **applet (Switch 2 title).** The game's `appletOE` session is shared with the host's applet proxy session. The
  loader answers some commands itself: the PreselectedUser launch parameter
  ([`crates/kanso-svc/src/presel.rs`](../crates/kanso-svc/src/presel.rs)), the display version, and the first focus
  state.
- **fs and RomFS.** File access is not handled at the IPC level. The `nn::fs` shims in
  [`crates/kanso-loader/src/shims/fs.rs`](../crates/kanso-loader/src/shims/fs.rs) and
  [`crates/kanso-loader/src/shims/fs_dir.rs`](../crates/kanso-loader/src/shims/fs_dir.rs) mount the RomFS from
  `<game>/romfs.bin` (index in [`crates/kanso-loader/src/romfs.rs`](../crates/kanso-loader/src/romfs.rs)), with
  `/kanso/<tid>/mods/romfs/` first and `<game>/romfs/` as fallback. Save data mounts `/kanso/<tid>/save/`. Add-on
  content mounts `<game>/aoc/<index>.romfs`
  ([`crates/kanso-loader/src/shims/aoc_mount.rs`](../crates/kanso-loader/src/shims/aoc_mount.rs)).
- **hid, time.** The loader closes its own `hid` and `time` sessions before the hand-off. The game's SDK then uses
  the real services through pass-through.

Other SDK libraries are taken over at the symbol level (Shim Override Table), not at IPC:
[`shims/account.rs`](../crates/kanso-loader/src/shims/account.rs) (`nn::account`, `nn::aoc`, save `nn::fs`),
[`shims/online.rs`](../crates/kanso-loader/src/shims/online.rs) (`nn::friends`, `nn::pctl`, `nn::bcat`, `nn::ssl`),
[`shims/err.rs`](../crates/kanso-loader/src/shims/err.rs) (`nn::err`, `nn::diag`),
[`shims/sys.rs`](../crates/kanso-loader/src/shims/sys.rs) (`nn::oe`, `nn::nifm` address queries, `nn::pl` light sensor,
others), and for Switch 1 titles only [`shims/swkbd.rs`](../crates/kanso-loader/src/shims/swkbd.rs) (software
keyboard) and [`shims/pl.rs`](../crates/kanso-loader/src/shims/pl.rs) (shared fonts). The list is assembled in
`register_all` in [`crates/kanso-loader/src/shims/mod.rs`](../crates/kanso-loader/src/shims/mod.rs).

**nvdrv with NVDEC and VIC.** On Switch 2 a program gets no `nvdrv` from `sm`, and the video devices are not
reachable. A Switch 1 game's graphics do not need `nvdrv` (they go through NVN, section 5), but its video library
(NvMM, used by `nn::movie`) does. [`crates/kanso-nvdrv`](../crates/kanso-nvdrv/src/lib.rs) answers the service like
the Switch 1 driver: `/dev/nvmap`, `/dev/nvhost-ctrl`, host1x channels, NVDEC (class `0xF0`) and VIC (class `0x5D`).
The crate is pure; the loader supplies the platform in
[`crates/kanso-loader/src/nvdrv/`](../crates/kanso-loader/src/nvdrv/mod.rs). NVDEC frames (H.264 Annex B, VP8, VP9)
go to the Switch 2 hardware video decoder through libounce `viddec` over GSV1
([`crates/kanso-loader/src/nvdrv/viddec.rs`](../crates/kanso-loader/src/nvdrv/viddec.rs)); the NV12 result goes to VIC,
which converts colours on the CPU. A message is answered with the shim lock and the service lock held, on a large
stack. Flag files: `nvdrv_off`, `nvdrv_trace`, `nvdrv_steps`, `nvdrv_nodecode`.

### 4.4 Threads, the shim lock and the TLS swap

Game threads are kernel threads that the game creates through `svcCreateThread` (passed to the kernel, see 4.2).
Each new thread is registered with the boot watchdog and with the thread tag registry.

Host code (libounce, newlib, the Vulkan driver, the loader) and game code share threads. They disagree on two
things in the thread's TLS:

- the IPC message buffer at `TLS + 0x0` (`0x100` bytes), which host IPC would overwrite;
- the four words at `TLS + 0x1E0`. Host code finds its per-thread data there (`+0x1F8`) and takes the owner tag of
  its locks from `+0x1E4`; a newer game SDK keeps its own pointer at `+0x1E0`.

So every entry into host code goes through `kanso_shims_tls_enter` / `kanso_shims_tls_exit` in
[`crates/kanso-loader/src/shims/core.rs`](../crates/kanso-loader/src/shims/core.rs):

1. Take the **shim lock**, the one lock around host code. It is re-entrant per thread. Its word follows the kernel's
   arbitration layout ([`crates/kanso-svc/src/shim_lock.rs`](../crates/kanso-svc/src/shim_lock.rs)): a waiter that
   knows the owner's handle sleeps in `svcArbitrateLock`, and the kernel lends the owner the waiter's priority.
2. Save the game's IPC buffer.
3. Put the host words at `TLS + 0x1E0`. A game thread gets the host main thread's words with its own kernel handle at
   `+0x1E4` ([`crates/kanso-svc/src/thread_tags.rs`](../crates/kanso-svc/src/thread_tags.rs),
   [`crates/kanso-loader/src/shims/thread_tags.rs`](../crates/kanso-loader/src/shims/thread_tags.rs)). A thread of the
   host runtime keeps its own words.
4. On exit, restore both and release the lock.

Before the loader calls the game's start function, `hand_main_tail_to_game` clears the main thread's words
(`GAME_START_TAIL` is all zeros, as on a console). After the game returns, `kanso_shims_force_restore_tls` puts the
host words back.

The Rust global allocator of the loader (`switch_rt` in [`crates/kanso-loader/src/lib.rs`](../crates/kanso-loader/src/lib.rs))
calls libounce `malloc`. On a thread that does not have usable host words it takes the shim lock first. This has a
consequence for locking (section 9).

### 4.5 Memory

[`crates/kanso-loader/src/heap_plan.rs`](../crates/kanso-loader/src/heap_plan.rs) holds the rules; nothing there is per
title.

- **Switch 1 title.** The game, the loader and the Vulkan driver allocate from one heap (libounce `malloc`). The game
  asks how much is free and sizes its pools from the answer, so the answer stays below 4 GiB as on a Switch 1
  (`S1_GAME_VIEW`). The heap is larger than that view: the driver takes GPU memory in blocks of about 16 MiB, and the
  allocator places one such block in each 32 MiB chunk. The `nn::os` heap functions (`SetMemoryHeapSize`,
  `AllocateMemoryBlock`, `FreeMemoryBlock`, `QueryMemoryInfo`) are shims.
- **Switch 2 title.** The host keeps a small heap (256 MiB when the process has 1 GiB or more). The game grows the
  kernel heap above it with `SetHeapSize` (4.2). The size the game is told is raised to 8864 MiB when the process has
  at least 7800 MiB, then clamped to the kernel's heap region (`s2_heap_region_clamp` in `entry.rs`).
- **Physical memory.** `MapPhysicalMemory` goes to the kernel. Because hbloader gives the loader a heap over all
  process memory, the loader shrinks the kernel heap when the kernel answers `LimitReached`.
- `game.cfg` in `/kanso/<tid>/` can request a memory size (`memory_mb`) and turn the log off
  ([`crates/kanso-loader/src/config.rs`](../crates/kanso-loader/src/config.rs)).

### 4.6 Crash and watchdog handling

- **Crash entry.** [`crates/kanso-loader/src/exc.rs`](../crates/kanso-loader/src/exc.rs) points hbloader's exception
  slot at `kanso_exc_entry`. It saves the context, moves to an exception stack, and writes `CRASH …` lines to
  `crash.log` (fault, backtrace, last SVC, all thread positions). With the flag file `debug` the faulting thread is
  parked so the USB MTP server keeps running. It never calls `svcReturnFromException`. The module docs of
  [`crates/kanso-loader/src/bootwd/dense.rs`](../crates/kanso-loader/src/bootwd/dense.rs) state that on Switch 2 no
  fault reaches this entry; the console's error reports are the fallback (section 8).
- **Boot watchdog.** [`crates/kanso-loader/src/bootwd.rs`](../crates/kanso-loader/src/bootwd.rs) runs from the hand-off
  to the first presented frame. It samples every game thread every 2 ms for 3 s, then every 100 ms until 15 s, and
  logs position changes, ended threads and opened files. After that it logs progress every 2 s and, when no file
  data moved, the pc, lr and frame chain of every thread as `module+offset`. It runs at priority `0x1C`.
- **Dense watchdog** ([`bootwd/dense.rs`](../crates/kanso-loader/src/bootwd/dense.rs), flag `wd_dense`): stops all game
  threads, writes each moved thread to `sdmc:/kanso/wd_dense.log` on its own fs session
  ([`bootwd/rawfile.rs`](../crates/kanso-loader/src/bootwd/rawfile.rs)), and lets them run for a short slice (20 us by
  default). The last lines are at most one slice before a silent death.
- **Frozen-thread watch** ([`bootwd/frozen.rs`](../crates/kanso-loader/src/bootwd/frozen.rs), flag `wd_frozen`): at full
  speed, logs a thread whose registers did not change while it is not in a kernel call.
- [`bootwd/gate.rs`](../crates/kanso-loader/src/bootwd/gate.rs) keeps the watchdog's thread pauses apart from the
  game's (Unity's garbage collector pauses threads too).
- **Priority boost.** [`crates/kanso-loader/src/prio_boost.rs`](../crates/kanso-loader/src/prio_boost.rs): a thread that
  waits about 1 ms for a loader spin lock raises the holder to `0x1C` until the holder releases it.

### 4.7 Logs per title

[`crates/kanso-loader/src/shims/run_logs.rs`](../crates/kanso-loader/src/shims/run_logs.rs): until the loader knows the
title id, it writes to `sdmc:/kanso/`. When `entry.rs` has read `main.npdm`, `select` moves the last run's files to
`sdmc:/kanso/logs/<title id>/prev/`, appends the early lines to `sdmc:/kanso/logs/<title id>/loader.log`, and writes
the title id to `sdmc:/kanso/logs/last.txt`. The run folder holds `loader.log`, `crash.log`, `run.result`,
`frame.bmp` and `mesa.log`. A `sdmc:/kanso/loader.log` after a run means the run ended before the title id was known.
`run_logs::path` takes no lock and does not allocate.

The loader logs the resolved title profile at start: each value with the layer that states it and the kind of
evidence (`log_title_profile` in `entry.rs`).

## 5. Graphics

This section covers Switch 1 titles. A Switch 2 title draws with its own SDK against the Switch 2 GPU services
(section 6); the loader registers no NVN shims for it.

### 5.1 NVN entry points (`ovk_nvn`)

For a Switch 1 title, `ovk_nvn::register_shims` binds `nvnBootstrapLoader` and `nvnDeviceGetProcAddress` to the
loader, plus the `nv::` graphics allocator and initialization functions and the `nn::vi` display and layer functions
([`crates/kanso-loader/src/ovk_nvn/dispatch.rs`](../crates/kanso-loader/src/ovk_nvn/dispatch.rs)). The game asks for
every NVN function by name; the loader returns its own `ovk_nvn*` functions from `PROC_TABLE`
([`crates/kanso-loader/src/ovk_nvn/mod.rs`](../crates/kanso-loader/src/ovk_nvn/mod.rs)). Every name of the full NVN list
([`crates/kanso-nvn/data/nvn_names.txt`](../crates/kanso-nvn/data/nvn_names.txt), 743 names) that Kanso does not
implement gets its own stub that logs its first call and counts calls
([`crates/kanso-loader/src/ovk_nvn/coverage.rs`](../crates/kanso-loader/src/ovk_nvn/coverage.rs)).

The NVN objects of the game live in `NVN_TABLES` (`OvkNvnTables` in
[`crates/kanso-loader/src/ovk_types.rs`](../crates/kanso-loader/src/ovk_types.rs)): devices, memory pools, textures,
samplers, programs, command buffers, windows. Lookups by guest address use `KeyIndex`
([`ovk_nvn/lookup.rs`](../crates/kanso-loader/src/ovk_nvn/lookup.rs)) and, for command buffers, the lock-free `CbIndex`
([`ovk_nvn/cb_index.rs`](../crates/kanso-loader/src/ovk_nvn/cb_index.rs)). Device queries come from
[`crates/kanso-nvn/src/device.rs`](../crates/kanso-nvn/src/device.rs). GPU addresses are synthetic, in
`[0x80_0000_0000, 0xFC_0000_0000)` ([`crates/kanso-nvn/src/vspace.rs`](../crates/kanso-nvn/src/vspace.rs)).

### 5.2 Recording into the IR

`nvnCommandBuffer*` calls do not touch Vulkan. [`crates/kanso-loader/src/ovk_nvn/cmdbuf.rs`](../crates/kanso-loader/src/ovk_nvn/cmdbuf.rs)
appends an `OvkCmd` to the command buffer's `cmds` vector. `OvkCmd` is defined in
[`crates/kanso-vk/src/cmd_ir.rs`](../crates/kanso-vk/src/cmd_ir.rs) and has 54 variants: render targets, viewport,
scissor and depth state, state object binds (blend, colour, polygon, depth, vertex attributes and streams), resource
binds (uniform and storage buffers, textures, separate textures and samplers, images), draws (arrays, elements,
indirect, `DrawTex`), compute dispatches, copies, clears, `UpdateUbo` (inline uniform updates in 64-byte chunks),
render enable, counter reports and others. Pipeline state objects are bit-packed in
[`crates/kanso-nvn/src/state.rs`](../crates/kanso-nvn/src/state.rs).

The IR has a stable byte codec ([`crates/kanso-vk/src/cmd_codec.rs`](../crates/kanso-vk/src/cmd_codec.rs)), so a batch
can be captured on the device and replayed on another machine (section 8).

### 5.3 Replay to Vulkan (`ovk_vk`)

`nvnQueueSubmitCommands` calls `execute_cmdbufs` in
[`crates/kanso-loader/src/ovk_vk/replay.rs`](../crates/kanso-loader/src/ovk_vk/replay.rs). It takes `WORK_LOCK` and the
shim lock and replays each command (`replay_one_cmd_locked`) with the state `OvkReplayState` that carries over from
one submit to the next ([`crates/kanso-vk/src/cmd_state.rs`](../crates/kanso-vk/src/cmd_state.rs)).

- **Device.** `kanso_ouncevk_init` ([`ovk_vk/init.rs`](../crates/kanso-loader/src/ovk_vk/init.rs)) creates the Vulkan
  instance and device on OunceVK. It reads, in order, `switch2_pack.json`, `runtime.ini`, `caps.ini`,
  `sdmc:/kanso/settings.ini` and `shaders.spvpack`. It asks for `VK_KHR_cooperative_matrix` when the driver offers it
  (5.4).
- **Draw.** [`ovk_vk/draw.rs`](../crates/kanso-loader/src/ovk_vk/draw.rs) starts render passes, resolves texture and
  sampler handles ([`crates/kanso-vk/src/bitpack.rs`](../crates/kanso-vk/src/bitpack.rs)), binds descriptors and
  records draws and dispatches. Depth bounds use dynamic state
  ([`ovk_vk/depth_bounds.rs`](../crates/kanso-loader/src/ovk_vk/depth_bounds.rs)).
- **Memory and the upload ring.** Game memory pools are mirrored into Vulkan buffers. Data a draw reads from pool
  memory (uniform buffers, vertex data) is copied into an upload buffer of 80 MiB split into 2 frames in flight
  (`OVK_UPLOAD_CAP`, `OVK_FIF`; `upload_slice_cached_locked` in
  [`ovk_vk/core.rs`](../crates/kanso-loader/src/ovk_vk/core.rs)). A uniform buffer takes its bound bytes plus a zero
  tail, not its declared size ([`ovk_vk/uniform_space.rs`](../crates/kanso-loader/src/ovk_vk/uniform_space.rs)). Image
  memory comes from a slab sub-allocator ([`ovk_vk/mem.rs`](../crates/kanso-loader/src/ovk_vk/mem.rs),
  [`crates/kanso-vk/src/mem.rs`](../crates/kanso-vk/src/mem.rs)). Objects the game frees while the GPU may still use
  them wait in a retire list ([`crates/kanso-vk/src/retire.rs`](../crates/kanso-vk/src/retire.rs)).
- **Textures.** [`ovk_vk/tex.rs`](../crates/kanso-loader/src/ovk_vk/tex.rs) and
  [`ovk_nvn/tex.rs`](../crates/kanso-loader/src/ovk_nvn/tex.rs) create images and views and de-swizzle Tegra block-linear
  storage on upload ([`crates/kanso-nvn/src/swizzle.rs`](../crates/kanso-nvn/src/swizzle.rs)). Linear textures the CPU
  writes without telling NVN are re-uploaded when a sampled checksum changes
  ([`ovk_vk/cpu_linear.rs`](../crates/kanso-loader/src/ovk_vk/cpu_linear.rs)).
- **Pipelines.** [`ovk_vk/pipe.rs`](../crates/kanso-loader/src/ovk_vk/pipe.rs) maps NVN state to Vulkan
  ([`crates/kanso-vk/src/pipe.rs`](../crates/kanso-vk/src/pipe.rs)) and caches pipelines by key. The Vulkan pipeline
  cache is saved to `/kanso/<tid>/vk_pipeline.cache`. A compile runs under the shim lock and stalls every other game
  thread.
- **Shaders.** The game's Maxwell shaders are not compiled on the device. The loader hashes each NVN shader stage into
  an 8-byte key (`compute_nvn_stage_key`, `compute_shader_key` in
  [`crates/kanso-loader/src/spvpack.rs`](../crates/kanso-loader/src/spvpack.rs), matching nxkit's `nxkit-rt`) and looks
  up the SPIR-V in the title's `shaders.spvpack` ([`ovk_vk/shader.rs`](../crates/kanso-loader/src/ovk_vk/shader.rs)).
  The SPIR-V is patched where Vulkan and Maxwell differ: descriptor sets
  ([`crates/kanso-vk/src/spv.rs`](../crates/kanso-vk/src/spv.rs)), default vertex outputs `(0, 0, 0, 1)`
  ([`spv_vs_outputs.rs`](../crates/kanso-vk/src/spv_vs_outputs.rs)), `NonUniform` decorations
  ([`spv_nonuniform.rs`](../crates/kanso-vk/src/spv_nonuniform.rs)). A key the pack lacks is noted in
  `/kanso/<tid>/shader_gaps.txt` ([`ovk_vk/pipe_record.rs`](../crates/kanso-loader/src/ovk_vk/pipe_record.rs)), and the
  draw is dropped.
- **Present.** `nvnQueuePresentTexture` calls `present_frame` in
  [`ovk_vk/present.rs`](../crates/kanso-loader/src/ovk_vk/present.rs): acquire a swapchain image, scale the game's image
  with the selected upscaler ([`ovk_vk/upscale.rs`](../crates/kanso-loader/src/ovk_vk/upscale.rs): `Off`, `Fsr1`,
  `PixelSharp`, `Tensor3D`, `Tensor2D`), draw overlays (toasts, performance HUD, live log;
  [`ovk_vk/toast.rs`](../crates/kanso-loader/src/ovk_vk/toast.rs)), and `vkQueuePresentKHR`.

**Vulkan titles (passthrough).** Some Switch 1 games draw with Vulkan, not NVN. For them
[`ovk_vk/pass.rs`](../crates/kanso-loader/src/ovk_vk/pass.rs) binds the `vk*` entry points to pass functions
(`PASS_TABLE`) that forward to OunceVK under the shim lock, with fixes for the surface and swapchain set-up and the
shader modules ([`ovk_vk/pass_cmds.rs`](../crates/kanso-loader/src/ovk_vk/pass_cmds.rs),
[`ovk_vk/pass_present.rs`](../crates/kanso-loader/src/ovk_vk/pass_present.rs),
[`crates/kanso-vk/src/pass_surface.rs`](../crates/kanso-vk/src/pass_surface.rs)).

### 5.4 The ouncevk fork driver and the tensor upscaler

[`crates/kanso-loader/src/ovk_vk/tensor.rs`](../crates/kanso-loader/src/ovk_vk/tensor.rs) upscales with a WebSR CNN
(`cnn-2x-m`, 3D and 2D models, FP16 weights packed by `xtask gen-shaders`) on the tensor cores. It needs
`VK_KHR_cooperative_matrix`. The public OunceVK package does not advertise that extension, so the registry installs
a fork build (`v0lumehi/ouncevk`, version `20261123.1-kanso1`, with a SHA-256 in
[`registry/packages.json`](../registry/packages.json)) to `/switch/kanso/libouncevk.so.1`. Without the extension the
loader falls back to the other upscalers (`tensor_ready()` is false).

## 6. Switch 2 games and game packages

### 6.1 What differs at run time

| Area | Switch 1 title | Switch 2 title (`0x04…`) |
| --- | --- | --- |
| Start | two starts (exact NSO split) | one start |
| Graphics | NVN recorded and replayed on Vulkan, or Vulkan passthrough; needs a shader pack | the game's own SDK on the Switch 2 GPU services; no NVN shims |
| Window | `nn::vi` shims; the loader presents through its own Vulkan swapchain | the loader releases its VI2 layer before the hand-off (`nwindowReleaseVi2Layer`) |
| SVC policy table | not applied (see 4.2) | applied |
| Heap | `nn::os` heap shims, 4 GiB view | kernel heap grown by `SetHeapSize`, up to 8864 MiB told |
| Shims | full set, plus `swkbd`, `pl` fonts, `nn::os` memory | without `swkbd`, `pl`, `nn::os` memory |
| Audio | `aud*:u` cloned through `aud:u` | pass-through |
| applet | pass-through | shared host proxy with loader answers |
| NSO segments | LZ4 | LZ4 or ZBIC (SDK 22+) |

The profile of a title comes from [`crates/kanso-titles/src/catalog.rs`](../crates/kanso-titles/src/catalog.rs)
(`resolve_profile`), layer order `Title -> EngineFamily -> GraphicsApi -> CoreDefault`. A Switch 2 title id gives
`GraphicsApi::Switch2Native` ([`crates/kanso-titles/src/api.rs`](../crates/kanso-titles/src/api.rs)).

### 6.2 Unpacking `.nup` packs

A `.nup` holds the base game, updates and DLC of a Switch 2 game in one file (format version 1, as nx2-flow and
nxkit write it). Nothing is encrypted; each file is raw or one zstd frame with its SHA-256.
[`crates/kanso-unpack/src/nup_unpack.rs`](../crates/kanso-unpack/src/nup_unpack.rs) streams it into a game folder:
`exefs/<module>`, `romfs.bin` (built with [`romfs_build.rs`](../crates/kanso-unpack/src/romfs_build.rs)),
`control.nacp`, `icon.jpg`, `info.txt`, and `aoc/<index>.romfs` for add-ons. Each file is checked against its size
and hash while it is written. The container is treated as untrusted input.

`.nsp` and `.nsz` (and BKTR base + update merges) go through the same crate
([`crates/kanso-unpack/src/unpack.rs`](../crates/kanso-unpack/src/unpack.rs)) and need `/switch/prod.keys`. The menu
runs the unpacker on a worker thread ([`crates/kanso-switch/src/workers.rs`](../crates/kanso-switch/src/workers.rs)) and
writes to `<games root>/switch1/<name>` or `<games root>/switch2/<name>` (`unpack_target_dir` in
[`crates/kanso-core/src/app.rs`](../crates/kanso-core/src/app.rs)).

### 6.3 nxkit shader packs

The shader pack is for **Switch 1 NVN titles**; "switch2" in its paths names the target platform. The Companion runs
nxkit's `nxb` translator (`nxb build <game> --platform switch2 …`,
[`companion/crates/kanso-sync/src/recomp.rs`](../companion/crates/kanso-sync/src/recomp.rs)) and copies the result to
`/kanso/<tid>/switch2/`:

- `shaders.spvpack`: SPIR-V per Maxwell shader key, read zero-copy by `SpvPack`
  ([`crates/kanso-loader/src/spvpack.rs`](../crates/kanso-loader/src/spvpack.rs));
- `switch2_pack.json`: runtime settings of the pack (parsed without a DOM);
- `skipped.json`: shaders the builder could not translate.

`nxb` comes from nxkit's GitHub releases (`macos-arm64`, `linux-x86_64`, and `windows-x86_64`). The Companion accepts a
release only when its `SHA256SUMS` carries a valid Ed25519 signature and every checksum matches
([`companion/crates/kanso-sync/src/nxb_release.rs`](../companion/crates/kanso-sync/src/nxb_release.rs)). Kanso only
uses the cross-platform `nxb` CLI (`nxbuild`), not the macOS-only `nxkit-host` runtime. For a game that is not NVN, `nxb` refuses the build, and
the Companion explains why
([`companion/crates/kanso-sync/src/graphics.rs`](../companion/crates/kanso-sync/src/graphics.rs)).

nxkit is a data source, not a dependency: `cargo run -p xtask -- gen-titles` reads nxkit's title modules at one
commit and writes [`crates/kanso-titles/src/nxkit_titles.rs`](../crates/kanso-titles/src/nxkit_titles.rs) (graphics
API and engine id per title id).

## 7. The menu and the Companion

### 7.1 Menu (`kanso.nro`)

- [`crates/kanso-switch`](../crates/kanso-switch/src/lib.rs) (layer `runtime`) is the platform: libounce entry
  ([`entry.rs`](../crates/kanso-switch/src/entry.rs)), EGL/GLES2 ([`gl.rs`](../crates/kanso-switch/src/gl.rs)), HID
  and touch ([`input.rs`](../crates/kanso-switch/src/input.rs)), `sdmc:/` file system
  ([`fs.rs`](../crates/kanso-switch/src/fs.rs)), launching ([`sys.rs`](../crates/kanso-switch/src/sys.rs)), worker
  threads for unpacking and cover decoding ([`workers.rs`](../crates/kanso-switch/src/workers.rs)), and the copy of new
  console error reports to `sdmc:/kanso/reports/` ([`erpt.rs`](../crates/kanso-switch/src/erpt.rs)).
- [`crates/kanso-core`](../crates/kanso-core/src/lib.rs) is the platform-independent menu: the state machine
  ([`app.rs`](../crates/kanso-core/src/app.rs)), views, draw lists, fonts, images, the library scanner
  ([`library.rs`](../crates/kanso-core/src/library.rs)), launch rules, menu and game settings, save import, and the NSO
  decompressor and IPS patcher that the loader also uses ([`nso_patch.rs`](../crates/kanso-core/src/nso_patch.rs)).
- [`crates/kanso-gl`](../crates/kanso-gl/src/lib.rs) renders the draw lists with GLES 2.0 on the console and OpenGL 3.2
  Core on the desktop.
- [`crates/kanso-preview`](../crates/kanso-preview/src/main.rs) runs the menu on macOS and writes headless PNG
  snapshots.

**Library.** The scanner finds game folders, `.nup`, `.nsp`, `.nsz`, ROMs under `/roms/{gba,gbc,gb,nds,psp,gc}`, and
homebrew under `/switch`. Covers come from `/kanso/covers/`.

**USB MTP.** [`crates/kanso-mtp`](../crates/kanso-mtp/src/lib.rs) is the MTP protocol (domain, pure).
[`crates/kanso-usbmtp`](../crates/kanso-usbmtp/src/lib.rs) is the server on the console: the `usb:ds` bulk transport,
the `sdmc:/` backend and the worker thread. The menu turns it on and off from a setting
([`mtp_bridge.rs`](../crates/kanso-switch/src/mtp_bridge.rs), `set_enabled`) and shuts it down before it starts a
program; the loader runs it only with the `debug` flag. The MTP
code derives from OunceMTP / NS2xUSBDirect ([`THIRD_PARTY.md`](../THIRD_PARTY.md)).

### 7.2 Companion

- **Setup and install.** A setup wizard installs packages from the registry. The registry is
  [`registry/packages.json`](../registry/packages.json) (schema version 1), compiled into the Companion with
  `include_str!` ([`companion/crates/kanso-sync/src/registry.rs`](../companion/crates/kanso-sync/src/registry.rs)).
  Packages: `kaihen`, `kanso`, `ouncevk`, `hbmenu`, `mgba`, `melonds`, `ppsspp`, `dolphin`, `retroarch`,
  `ns2xusbdirect`. Each entry names a GitHub repository, a download URL, an archive kind, a target path, files to
  preserve, and for NROs the NACP versions that count as installed.
- **Update flow.** `refresh_registry_from_github` checks the newest release of each package (short timeout,
  best-effort). `diff_updates` compares the registry with `/kanso/installed.json` and the NACP versions found on the
  card. Kanso ships as one archive `kanso-switch2.zip` with the menu and the loader; a loader whose NACP version
  differs from the menu's counts as outdated
  ([`companion/crates/kanso-sync/src/installer.rs`](../companion/crates/kanso-sync/src/installer.rs)). The Companion
  also updates itself from `v0lumehi/kanso` releases
  ([`companion/crates/kanso-sync/src/updater.rs`](../companion/crates/kanso-sync/src/updater.rs)).
- **Transfers.** Files go over USB MTP (`nusb`) or to a mounted SD card
  ([`companion/crates/kanso-sync/src/storage.rs`](../companion/crates/kanso-sync/src/storage.rs)).
  [`classifier.rs`](../companion/crates/kanso-sync/src/classifier.rs) decides where a file goes.
- **Covers.** [`companion/crates/kanso-sync/src/covers/`](../companion/crates/kanso-sync/src/covers/mod.rs) downloads wide
  cover images at run time (sources in [`THIRD_PARTY.md`](../THIRD_PARTY.md)).
- **Shader packs.** See 6.3.
- **Issue reports.** [`report.rs`](../companion/crates/kanso-sync/src/report.rs) collects logs into a zip and opens a
  GitHub issue.

## 8. Diagnostics and tooling

### 8.1 Flag files on the SD card

The loader reads these files in `sdmc:/kanso/`. A file that exists turns the feature on; some read options from their
content. Most are measurements: remove them after the run (`svc_trace` slows games a lot).

| File | Effect | Code |
| --- | --- | --- |
| `debug` | park a crashing thread, start the USB MTP server, dump the process map to `hbl.bin`; content `selftest` faults on purpose | `entry.rs`, `exc.rs`, `bootwd.rs` |
| `svc_trace` | log every game SVC and IPC message before it runs | `svc/mod.rs`, `svc/ipc.rs` |
| `thread_dump` | last `WaitSynchronization` per game thread | `svc/wait_trace.rs` |
| `stand_in` | list of services to stand in although `sm` gives them | `svc/stand_in.rs` |
| `no_audio` | refuse the audio services | `svc/ipc.rs` |
| `lock_spin` | shim lock waiters spin instead of sleeping in the kernel (comparison run) | `shims/core.rs` |
| `tag_main` | every thread gets the main thread's lock tag (comparison run) | `shims/thread_tags.rs` |
| `exc_hold` | stop in the crash entry so the watchdog shows it was reached | `exc.rs` |
| `wd_dense` | dense watchdog, writes `wd_dense.log`; lines: start text, full-detail text, slice in us | `bootwd/dense.rs` |
| `wd_frozen` | frozen-thread watch, writes `wd_frozen.log` | `bootwd/frozen.rs` |
| `gpu_sync` | wait for and log every GPU submit; `draw`: each draw alone; `keyboard`: only after the console keyboard | `ovk_vk/core.rs`, `ovk_vk/hang_batch.rs` |
| `trace_channels` | named groups of log lines, re-read while the game runs | `tracechan.rs`, `kanso-vk/src/trace_chan.rs` |
| `capture_cmds` | capture NVN command batches to `/kanso/<tid>/cap<n>/cmds.ovkcap` (`frame=`, `batches=`, `every=`, `count=`, `when=layers`, `watch`, `quiet`) | `ovk_vk/cmd_capture.rs` |
| `trace.arm` | Vulkan frame trace of a Vulkan title (`every=`, `count=`) | `kanso-vk/src/trace_schedule.rs` |
| `capture_frame` | `.bmp` of a Vulkan title's frame (`every=`, `count=`) | `ovk_vk/pass_capture.rs` |
| `diag_frame.arm` | sample draws and pixels of one frame into `diag_frame.txt` (content: target frame, default 300) | `ovk_vk/diag_frame.rs` |
| `nvn_fin_trace` | log the first NVN `*Finalize` calls | `ovk_nvn/fin_trace.rs` |
| `movie_trace` | count and log calls into the SDK movie decoder | `movie_trace.rs` |
| `nvdrv_off`, `nvdrv_trace`, `nvdrv_steps`, `nvdrv_nodecode` | turn the `nvdrv` emulation off, trace it, log each step, skip the hardware decoder | `nvdrv/mod.rs`, `nvdrv/platform.rs` |
| `nv_probe`, `svc_probe_event`, `svc_probe_limit` | probe devices and kernel calls once | `ovk_vk/init.rs` |
| `nvk_debug` | first line goes into `NVK_DEBUG` | `ovk_vk/init.rs`, `kanso-vk/src/driver_env.rs` |
| `mesa_cache_off`, `mesa_cache_title` | turn Mesa's shader cache off, or put it in `/kanso/<tid>/mesa_cache` | `ovk_vk/init.rs` |
| `depth_clamp_zero_one` | enable `VK_EXT_depth_clamp_zero_one` for the near clip probe | `ovk_vk/init.rs` |
| `autotest` | test mode: `run_seconds`, `timeout_seconds`, `capture`; writes `run.result`, restarts the program at the end | `autotest.rs` |

Paths in the "Code" column are under [`crates/kanso-loader/src/`](../crates/kanso-loader/src/lib.rs) unless they name
another crate.

The menu copies the console's own error reports to `sdmc:/kanso/reports/` (`reports.txt`: time, code, meaning;
[`crates/kanso-core/src/erpt.rs`](../crates/kanso-core/src/erpt.rs)). On Switch 2 this is often the only record of a
fault: for example 2168-0002 is a data abort and 2168-0008 a forbidden SVC.

### 8.2 xtask

`cargo run -p xtask -- <command>` ([`crates/xtask/src/main.rs`](../crates/xtask/src/main.rs)). xtask has no
dependencies and depends on no workspace crate.

| Command | Does |
| --- | --- |
| `check` | the repository rules (section 10) |
| `gen-shaders` | compiles the GLSL shaders and packs the WebSR weights into `const` modules under `crates/kanso-vk/src/shaders/` |
| `gen-titles [--nxkit <dir>]` | writes `crates/kanso-titles/src/nxkit_titles.rs` from nxkit's title modules |
| `shim-audit [--games …] [--out …] [--nxkit …] [--nxnative …]` | runs the import audit over game dumps, report in `build/shim-audit.md` |
| `kanso-release [--build-dir <dir>]` | packs `build/kanso.nro` and `build/kanso-loader.nro` into `build/kanso-switch2.zip` and `build/SHA256SUMS`; both NROs must carry the same NACP version |

The end-to-end suite is [`scripts/e2e-verify.sh`](../scripts/e2e-verify.sh) with the tier tests in
[`crates/xtask/tests/`](../crates/xtask/tests/e2e_tier1.rs). It checks, among other things, the exported symbols, the
shared libraries and the SVC calls of the linked loader.

### 8.3 Build

[`scripts/build-switch2.sh`](../scripts/build-switch2.sh) builds `libkanso_switch.a` and `libkanso_loader.a` for
`aarch64-unknown-none` (`-C target-cpu=cortex-a78c -C relocation-model=pic`) on the host when that target is
installed, otherwise in Docker. It then links both NROs in the Docker image from
[`docker/switch2-builder.Dockerfile`](../docker/switch2-builder.Dockerfile) (devkitA64, libounce, portlibs). The menu
links statically with EGL, GLES2 and zstd; the loader links as a shared NRO with Vulkan.

### 8.4 kanso-cap

[`crates/kanso-cap`](../crates/kanso-cap/src/main.rs) (layer `tooling`) reads a batch capture on the developer's
machine: `cargo run -p kanso-cap -- <cap folder> [--cmds] [--no-images] [--mem=<addr>:<bytes>] [--spirv=<dir>]
[--layers=<out.bmp>] [--layers-from=<depth>]`. It prints the commands and state and writes the depth layers of a
capture as one picture ([`cap_layers.rs`](../crates/kanso-cap/src/cap_layers.rs)). It is separate from xtask so that
xtask runs even when `kanso-vk` does not build.

### 8.5 kanso-sd and kanso-run

[`kanso-sd`](../companion/crates/kanso-sync/src/bin/kanso-sd.rs) moves files between the desktop and the console over
the menu's USB MTP server: `ls`, `pull`, `push`, `rm`, `rmdir`, `wait`, `launch <game-dir>`, `titles`.
[`kanso-run`](../companion/crates/kanso-sync/src/bin/kanso-run.rs) runs a list of games without hands: it writes
`/kanso/autotest` and `/kanso/autolaunch.txt`, waits for the game and the menu, copies the run files and classifies
the run ([`companion/crates/kanso-sync/src/testrun.rs`](../companion/crates/kanso-sync/src/testrun.rs)). It writes
`summary.md` and `summary.json`.

## 9. Lock ranks and threading rules

### 9.1 Lock ranks

Loader locks are `SpinLock`s ([`crates/kanso-loader/src/prof.rs`](../crates/kanso-loader/src/prof.rs)) made with
`SpinLock::new_ranked(value, name, rank)`. In test builds every acquisition is checked: a thread may take a lock only
when its rank is **strictly greater** than every rank it holds. Two locks of the same rank can never be held
together. Release builds do not check ranks; the host tests are the guard. A try-lock is recorded but not checked.

| Rank | Locks |
| --- | --- |
| 10 | `WORK_LOCK` (Vulkan work, an atomic flag in [`ovk_vk/core.rs`](../crates/kanso-loader/src/ovk_vk/core.rs)) |
| 20 | `SHIM_LOCK` (host code, [`shims/core.rs`](../crates/kanso-loader/src/shims/core.rs)) |
| 30 | `PRES` (present), `PP` (passthrough present), `NVDRV` (the `nvdrv` service) |
| 31 | `TOAST_SYS` |
| 32 | `OVK_VK_OPT` (the Vulkan core state behind `OVK_VK`) |
| 33 | `WORK_STATE` (command pool, upload slot, slice cache) |
| 34 | `VWATCH` |
| 35 | most tables: `NVN_TABLES`, `PROC_TABLE`, `UNIMPL_PROCS`, `HEAP`, `GAME_HEAP`, `SHIM_CFG`, `CACHED_UID`, `LINKER_LOCK`, `LOADED_MODS`, `INIT_FNS`, `FINI_FNS`, `ROMFS_STATE`, `MOUNTS`, `FILES`, `DIRS`, `AOC_MOUNTS`, `SLAB_ALLOC`, `TEN`, `UP`, `TRACE`, `PASS_TABLE`, `PASS_DEV`, `PASS_INST`, `PASS_PHYS`, `SPLASH`, `CAPS_PATH`, `PIPE_CACHE_PATH`, `MEM_PROPS`, `RO_LIST`, event slots |
| 36 | `PL_FONTS`, `DIAG_FRAME`, `HANG_BATCH`, `RETIRED_BUF_VIEWS` |
| 37 | `WATCH_INPUTS` |
| 38 | `SVC_SESSIONS`, `SVC_APPLET`, `SVC_STOOD`, `SVC_PRESEL`, `SVC_MODS`, `SVC_DISPLAY_VER`, `SVC_REFUSED_CORE` |
| 39 | `SVC_EVENTS`, `SVC_WAIT_SEEN`, `NVDRV_SESSIONS` |
| 40 | `LOG_RING`, `LAST_OPEN_LOCK` |

So the order is: Vulkan work, then the shim lock, then present state, then the Vulkan core, then tables, then SVC
bookkeeping, then the log. A new lock needs a rank that fits the order of its callers, and a test that takes it in
that order (for example `tensor_init_and_record_obey_spinlock_rank_ordering` in `tensor.rs`). Example of the rule in
the code: `svc/ipc.rs` reads `SVC_DISPLAY_VER` before it takes `SVC_APPLET`, because both have rank 38.

### 9.2 Threading rules

- **Enter host code through the shim lock.** A game thread that calls libounce, newlib, the Vulkan driver or the
  loader's logging must be inside `kanso_shims_tls_enter` / `kanso_shims_tls_exit`, in LIFO order on the same thread.
  Shims and replay do this; new shims must too.
- **No allocation under a table lock on a thread that may not own the shim lock.** The allocator takes the shim lock
  on such a thread. If the shim lock owner waits for the table, the two threads deadlock. `KeyIndex` and `CbIndex`
  never allocate for this reason
  ([`ovk_nvn/lookup.rs`](../crates/kanso-loader/src/ovk_nvn/lookup.rs),
  [`ovk_nvn/cb_index.rs`](../crates/kanso-loader/src/ovk_nvn/cb_index.rs)). `pipe_record.rs` holds `NVN_TABLES` only
  for a lookup, with no allocation and no log.
- **Lock-free paths.** The crash report, `run_logs::path`, `last_svc`, the NVN coverage stubs and the autotest end path
  take no lock and do not allocate. The autotest end path also does no logging and no file write
  ([`autotest.rs`](../crates/kanso-loader/src/autotest.rs)); a file write can hang in a libnx mutex that a game thread
  holds.
- **Stacks.** SVC arms run on a 64 KiB stack. Work that needs more (the video decoder) runs on the 1 MiB stack through
  `kanso_call_on_big_stack`.
- **Forbidden kernel calls.** Never call `svcCreateEvent` from loader code (use the loader's events) and never call
  `svcReturnFromException`. A new kernel call needs proof that Switch 2 permits it (4.2).
- **Long work under the shim lock stalls the game.** A pipeline compile or a replay holds the shim lock, so every
  other game thread that enters host code waits. `ovk_vk/progress.rs` exposes the replay position without a lock for
  the watchdog.
- **Priorities.** Loader spin locks boost a holder that keeps a waiter waiting (4.6). Do not add a busy wait without
  this or a kernel wait.
- **Main thread TLS.** Nothing of the host runtime may run on the main thread after `hand_main_tail_to_game` without
  the shim lock.

## 10. Repository rules

`cargo run -p xtask -- check` ([`crates/xtask/src/main.rs`](../crates/xtask/src/main.rs)) enforces these rules. It must
pass before a commit.

1. **Layers.** Each crate in `crates/` may set `[package.metadata.kanso] layer`:
   - `contract`: `kanso-abi`. Depends on no workspace crate.
   - `domain`: `kanso-mtp`, `kanso-nvdrv`, `kanso-nvn`, `kanso-svc`, `kanso-titles`, `kanso-unpack`, `kanso-vk`.
     May depend only on `contract` crates.
   - `runtime`: `kanso-loader`, `kanso-switch`. May depend on `contract`, `domain` and unlayered crates, not on
     another `runtime` crate.
   - `tooling`: `kanso-cap`, `xtask`. May depend on anything.
   - Unlayered: `kanso-core`, `kanso-gl`, `kanso-preview`, `kanso-usbmtp`. `kanso-usbmtp` is unlayered on purpose,
     so both runtime NROs can link it (comment in its `Cargo.toml`).
2. **File size.** A `.rs` file in a `contract`, `domain` or `tooling` crate has at most 600 lines.
3. **Rust only.** No `.py`, `.c`, `.h`, `.S` or `.s` file anywhere in the repository (outside `target/` and `.git/`).
4. **No panics in pure crates.** Non-test code of `contract` and `domain` crates must not use `.unwrap(`,
   `.expect(` or `panic!(`. Code under `#[cfg(test)]`, `tests/` folders and `tests.rs` files is exempt.
5. **Title layer.** Outside `kanso-abi`, `kanso-titles` and `xtask`, production code must not name an engine family
   variant (`EngineFamily::Unity`) and must not compare or match a title id as a number (a 16-digit hex literal
   starting with `0100` or `0400` after `==`, `!=`, `=>`, `|` or in `matches!`). A title id as data or as a range
   bound is allowed ([`crates/xtask/src/title_layers.rs`](../crates/xtask/src/title_layers.rs)). Put a fact about a
   game or an engine into `kanso-titles` at the layer its evidence covers, with its `Evidence`
   ([`crates/kanso-titles/src/evidence.rs`](../crates/kanso-titles/src/evidence.rs): `Tested`, `Recorded`,
   `Unverified`, or `CARRIED_OVER` for values from before evidence was recorded).

Practices that the code and its docs follow, not checked by xtask:

- A fix to the runtime comes with a measurement that named the cause, and the module doc names the run.
- A confirmed fix gets a host test that fails without it. Kernel calls, the lock word and priorities sit behind traits
  (`LockKernel`, `PrioKernel`, `NvPlatform`) so the rules run in host tests with a stand-in.
- Pure logic goes into a domain crate; the loader keeps the FFI and the device-only parts.
- Third-party sources and their licences are listed in [`THIRD_PARTY.md`](../THIRD_PARTY.md).

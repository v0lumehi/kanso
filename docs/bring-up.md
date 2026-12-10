# Game bring-up guide

This guide is for a contributor who wants to make a new game start on Kanso, or find out why a game crashes, freezes or draws wrong.

Kanso works like Proton does for Windows games. The game's own SDK runs unchanged. Kanso emulates the kernel boundary (SVC) and the service boundary (IPC), and it translates NVN to Vulkan. A bring-up is therefore a search for the one place where the game asks for something Kanso does not answer correctly yet.

The loader is `kanso-loader.nro`. The menu is `kanso.nro`. The menu starts the loader with a game folder; the loader runs the game.

Where this guide says "unclear from the code", the code does not settle the point. Check it before you rely on it.

## Contents

1. [Prerequisites](#1-prerequisites)
2. [The bring-up loop](#2-the-bring-up-loop)
3. [Reading a run](#3-reading-a-run)
4. [Symptoms and tools](#4-symptoms-and-tools)
5. [Turning flags off again](#5-turning-flags-off-again)
6. [Naming addresses](#6-naming-addresses)
7. [When a title entry is the fix](#7-when-a-title-entry-is-the-fix)
8. [Reporting results](#8-reporting-results)

## 1. Prerequisites

### Console

- A Nintendo Switch 2 that runs homebrew, with Kanso installed. The Kanso Companion installs and updates both files together (see [README.md](../README.md#downloads)).
- A USB cable from the console to your computer. Kanso's menu serves USB MTP while it runs. Every `kanso-sd` command below needs the menu to be running and the console to be on USB.
- The game, as an extracted folder, a `.nsp`/`.nsz`, or a `.nup`. Put it under `sdmc:/games/`. The menu unpacks `.nsp`, `.nsz` and `.nup` itself (`/switch/prod.keys` is needed for `.nsp` and `.nsz`; a `.nup` is not encrypted).
- For a Switch 1 NVN game (title id starting `0100`): an nxkit shader pack, see [Shader packs](#shader-packs-for-switch-1-games).

### SD card layout

```text
sdmc:/
├── switch/kanso/kanso.nro            menu
├── switch/kanso/kanso-loader.nro     loader
├── games/                            game folders, .nup, .nsp, .nsz
└── kanso/
    ├── <title id>/                   per game: game.cfg, mods/, switch2/ (shader pack), vk_pipeline.cache
    ├── logs/<title id>/              files of the last run: loader.log, crash.log, mesa.log, run.result, frame.bmp
    ├── logs/<title id>/prev/         the same files of the run before
    ├── logs/last.txt                 title id of the last run
    ├── reports/                      the console's own error reports (see section 3)
    └── <flag files>                  measurement switches (section 4)
```

The title id in all folder names is 16 lower-case hex digits.

### Build the loader

The build needs Docker (the link step runs in a container) and Rust with the `aarch64-unknown-none` target. Without the host target, the script builds the Rust part in Docker too.

```sh
./scripts/build-switch2.sh
```

Add `--docker-only` to build everything in Docker, `--clean` to remove old link output first. The script writes `build/kanso.nro` and `build/kanso-loader.nro`. It also leaves `target/switch2-link/kanso-loader.elf` and `kanso-loader.map`, which you need in [section 6](#6-naming-addresses).

You change the menu only when you work on the menu. For a bring-up you build both, but push only the loader.

### Build the USB tool

`kanso-sd` is part of the companion workspace.

```sh
cargo build --release --manifest-path companion/Cargo.toml -p kanso-sync --bin kanso-sd
```

The binary is `companion/target/release/kanso-sd`. The examples below call it `kanso-sd`; put it on your `PATH` or use the full path.

| Command | What it does |
|---|---|
| `kanso-sd ls <sd-dir>` | List a folder on the card. |
| `kanso-sd pull <sd-file> [local-file]` | Copy a file from the card. |
| `kanso-sd push <local-file> <sd-file>` | Copy a file to the card. |
| `kanso-sd verify <local-file> <sd-file>` | Compare a local file with the card copy. |
| `kanso-sd range <sd-file> <offset> <len>` | Read part of a file. |
| `kanso-sd size <sd-file>` | Size of a file. |
| `kanso-sd rm <sd-file>` | Delete a file. |
| `kanso-sd rmdir <sd-dir>` | Delete a folder with everything in it. |
| `kanso-sd wait [--timeout <s>] [--gone]` | Wait until the menu serves MTP (or, with `--gone`, until it does not). Default 60 s. |
| `kanso-sd launch <game-dir> [--timeout <s>]` | Start a game folder from the menu. Waits until MTP is gone. Default 30 s. |
| `kanso-sd titles` | List the game folders under `/games` and `/kanso/games` with their title ids. |

`kanso-sd launch` writes `sdmc:/kanso/autolaunch.txt` for you. The menu polls that file, deletes it, and starts the game. You can write the file by hand: the first line is a game folder (for example `/games/octopath`), or `nro:/switch/tool.nro` for a homebrew file. The menu starts a game folder with `kanso-loader.nro`.

### Push the loader

Check the card copy after the push. A short or damaged copy of the loader looks like a game bug.

```sh
kanso-sd push build/kanso-loader.nro /switch/kanso/kanso-loader.nro
kanso-sd verify build/kanso-loader.nro /switch/kanso/kanso-loader.nro
```

Then start the game with `kanso-sd launch /games/<folder>`, or from the menu with the controller.

### Shader packs for Switch 1 games

A Switch 1 NVN game needs a shader pack that `nxb` builds from the game's files (`switch2` in the folder path names the target console). The loader looks for these files:

- `sdmc:/kanso/<title id>/switch2/switch2_pack.json` and `shaders.spvpack` (the older place, `sdmc:/kanso/<title id>/`, is tried second).

The log says `[ouncevk] no shaders.spvpack found for <title id>` when the pack is missing. A pack with zero shaders is ignored on purpose (native Vulkan passthrough).

`nxb` (`nxbuild`) comes from the nxkit repository. Kanso only uses the cross-platform `nxb` CLI (not the macOS-only `nxkit-host` runtime); the Companion downloads prebuilt `nxb` releases automatically on macOS, Windows, and Linux (see the Apps tab). A build looks like this:

```sh
nxb build "<game folder>" --platform switch2 -o <out> -k ~/.switch/prod.keys
```

The flags for resolution scale and frame rate are in the nxkit documentation; read `nxb build --help`. Copy the output folder to `sdmc:/kanso/<title id>/switch2/` with `kanso-sd push`. Use an `nxb` that is newer than your last pack format change; an old binary builds an old pack.

## 2. The bring-up loop

One round is one change and one run.

1. Start the game (`kanso-sd launch /games/<folder>`).
2. Wait until it freezes, dies or draws wrong. A game that dies sends the console back to the menu or to the home screen.
3. Bring the menu back if needed. Run `kanso-sd wait`.
4. Pull the logs (below).
5. Read them (section 3) and pick the first thing that is wrong.
6. Change one thing: a flag file, a trace channel, a code change with a measurement.
7. Run again.

Pull the files of the last run:

```sh
kanso-sd pull /kanso/logs/last.txt
kanso-sd ls /kanso/logs/<title id>
kanso-sd pull /kanso/logs/<title id>/loader.log build/runs/loader.log
kanso-sd pull /kanso/logs/<title id>/crash.log build/runs/crash.log
```

`crash.log` exists only when the loader's crash entry ran. The folder `build/` is git-ignored, so it is a good place for pulled files.

If you do not know the title id yet, `kanso-sd ls /kanso/logs`. The title id of the last run is in `/kanso/logs/last.txt`. A run that ended before the loader read the title id from `main.npdm` leaves `sdmc:/kanso/loader.log` instead (and `crash.log` there too).

### Principles

- Measure before you change the runtime. A crash or a stall in the loader is not a reason to guess a fix. Add a log line, a counter or a flag file that names the cause, run once, and read the answer. Do not change locks, timing or replay on a guess.
- One change per run. Two changes in one run give you an answer you cannot assign.
- A confirmed fix gets a host test that fails without it. Most of the loader's logic has host tests (`cargo test -p kanso-loader --lib`, and the tests of `kanso-svc`, `kanso-vk`, `kanso-nvn`). Write the test first, see it fail, then make it pass.
- Keep the repository checks green before you commit: `cargo run -p xtask -- check` (see [section 7](#7-when-a-title-entry-is-the-fix) for what it enforces).
- Turn flags off after each measurement ([section 5](#5-turning-flags-off-again)).

## 3. Reading a run

### Files of a run

All files of one run are in `sdmc:/kanso/logs/<title id>/`. At the start of a run, the loader moves the files of the previous run into `prev/`. A restart inside the same run (a Switch 1 game with `nso_mb=`) does not do this.

| File | Content |
|---|---|
| `loader.log` | The loader's log. The main source. |
| `crash.log` | The crash report, when the crash entry ran. Lines start with `CRASH`. |
| `mesa.log` | The Vulkan driver's own log lines (Switch 2 driver and Vulkan titles). |
| `run.result` | Test-mode result (`status=running` until the test run ends). See `kanso-run`. |
| `frame.bmp`, `frame_<k>.bmp` | Frame pictures of a Vulkan passthrough title (see `capture_frame`). |

Other files:

| File | Content |
|---|---|
| `sdmc:/kanso/<title id>/game.cfg` | Per-game config. Lines `memory=<MiB>` (heap override, 0 = automatic) and `log=0` (less log). `#` and `;` start comments. A trace channel logs even with `log=0`. |
| `sdmc:/kanso/launch.log` | Short lines the menu writes when it starts a program or exits. |
| `sdmc:/kanso/unpack.log` | Timing lines of the on-console unpacker. |
| `sdmc:/kanso/<title id>/vk_pipeline.cache` | Vulkan pipeline cache. |

### The console's own error reports

On a Switch 2, a fault in a game does not reach Kanso's crash entry. The process ends, and `crash.log` is not written. This was measured with several games and with the thread parked as the first step of the crash entry (`exc_hold`). Do not wait for a `crash.log` from a Switch 2 game.

The console still writes an error report for each program it closes because of an error. At start, the menu copies new reports to `sdmc:/kanso/reports/`:

- One file per report: `<time>-<id>.bin`.
- `reports.txt`: one line per report with time, error code and meaning.
- `status.txt`: the result of the copy.

If a game died, restart the menu (so that it copies), then:

```sh
kanso-sd pull /kanso/reports/reports.txt build/runs/reports.txt
```

The error code tells the kind of fault:

| Code | Meaning |
|---|---|
| 2168-0001 | Instruction abort |
| 2168-0002 | Data abort |
| 2168-0006 | Break |
| 2168-0008 | Forbidden SVC |

The place of the fault (registers) is in an encrypted part of the report. The code is all you get. Use it to narrow the search, then use `wd_dense` or `wd_frozen` to find the place.

A forbidden SVC ends the process at once and silently. `svcCreateEvent` is one of them on Switch 2. When you add a call to a kernel function, check that Switch 2 allows it.

### The heartbeat

The loader runs a watchdog thread. Its lines tell you where the game was before it stopped.

`[boot-wd]` lines come from the first start until the first presented frame:

- At first, each change of position of a game thread and each file opened (`open <path>`).
- Then, every 2 seconds, a progress line: `[boot-wd] t=+<s>s fs=+<calls>/+<KB> lk=+<shim lock waits> svc(slp= pri= ws= cs= al= au= ipc= wk=) heap_free=... game=... images=... pools=... rust=... last_open=<file>`.
- When no file data moved, it also prints the place of each game thread as `module+offset`.
- `[boot-wd] first frame after <ms>ms, stopping` ends the boot phase.

Reading the progress line:

- `fs=` grows: the game is still loading files. Slow is not stuck.
- `fs=+0` and `last_open=` does not change: the game stopped reading. Look at the thread positions next.
- `svc(...)` counts: `slp` SleepThread, `pri` SetThreadPriority, `ws` WaitSynchronization, `cs` CancelSynchronization, `al` and `au` WaitProcessWideKeyAtomic and Signal, `ipc` SendSyncRequest, `wk` WaitForAddress. The ids are in `WATCHDOG_SVC_IDS` in [crates/kanso-svc/src/policy.rs](../crates/kanso-svc/src/policy.rs). A counter that does not move while others do shows which kind of call the threads make.
- `lk=` is the number of waits for the global shim lock. If it grows fast, the game is slow because of lock waits, not because it is stuck.
- `heap_free`, `game`, `images`, `pools`, `rust` are memory figures in MiB. A heap that runs out shows here first. The platform allocator hands out 32 MiB chunks, so free heap is not the largest block you can allocate.

`[hb]` lines come after the first frame (the heartbeat thread):

```text
[hb] <ms>ms shim_owner=0x.. depth=.. presents=<n> waits=<n> wait_ms=<ms> waiting=<n> | <progress snapshot>
```

- `presents` counts presented frames. If it stops while the game runs, rendering stopped.
- `shim_owner` is the thread that holds the global shim lock (0 = free). `depth` is the nesting. A lock held for many seconds triggers a thread dump (`[hb] shim lock held by 0x.. for <s>s: thread dump`). The lock holder is the thread to look at.
- `waits`, `wait_ms`, `waiting` are lock waits so far, the total time of them, and the number of threads that wait now.
- After the first 120 seconds the line is written less often.
- Further `[hb]` lines: `tags` (thread tag counters), `lock` (lock mode), `svc counts`, and per-thread lines `[hb] thr=0x<handle> cpu=.. prio=.. core=.. pc=0x.. lr=0x.. sp=0x.. ... fp=[...]`. Addresses are raw. See [section 6](#6-naming-addresses).

With the flag `thread_dump`, the heartbeat prints all game threads every 30 seconds.

### Perf lines

For a title that draws through Kanso's Vulkan path, a periodic block follows the frame counter:

```text
[ouncevk] perf: fps=<f> frames=<n> dt_max=<ms>ms exec=<ms>ms pres=<ms>ms acq=<ms>ms total=<n>
[upload] MiB taken in <ms> ms: other=.. vertex=.. index=.. ssbo=.. ubo=.. const=.. quad-index=.. byte-index=.. replay=.. | tex new=.. pool-flush=.. map-virtual=.. watch=.. flush-texels=.. cpu-linear=.. | copied=<MiB> full-buffer flushes=<n> | most: 0x<key>:<MiB>/<count>x/<reason> ...
[mem] used=<MiB> of <MiB> MiB
```

- `fps`, `frames`: the frame rate over the window and the number of frames in it.
- `dt_max`: the longest frame time in the window. A high `dt_max` with a good `fps` is a hitch.
- `exec`: mean time per submit to execute the translated commands. `pres`: mean time of the present call. `acq`: mean time to acquire the next swapchain image. Which of the three is large tells you whether the CPU side, the present or the swapchain wait costs the time. The exact meaning of each timer is in `crates/kanso-loader/src/ovk_vk/present.rs`.
- `[upload]`: MiB of data taken in the upload buffer during the window, by site (what the buffer was filled for) and, for textures, by reason (why the texture was uploaded again). `copied` is what was really copied (less than what was taken). `most:` lists the six textures with the most bytes: key, MiB, upload count, reason. A texture that uploads each frame with the reason `cpu-linear` or `pool-flush` is a common cause of slow frames.
- `[mem]`: process memory in use. If it grows from line to line before a crash, you have a leak or a runaway allocation.

### Other lines to look for

- `runtime mode: ... [family=.. api=..]`: Switch 1 compat or Switch 2 native, and which engine family and graphics API the title layer chose.
- `title profile: engine=.. pin_core0=.. [layer/evidence] ...`: each value of the profile, the layer that stated it, and the kind of evidence behind it (`tested`, `recorded`, `unverified`, or `default/none`).
- `mapped <module>: nro_base=0x.. game_base=0x.. size=0x.. ...`: where a game module is in memory. Needed for [section 6](#6-naming-addresses).
- `[svc] sm: GetService('<name>') -> rc=0x.. res=0x.. h=0x..`: a service the game opens, and what Kanso answered. A non-zero `rc` is a service Kanso does not give. (The first 64 are logged.)
- `[svc] ipc <service> cmd=<n> -> rc=0x.. ...` and `[svc] ipc-err ...`: an IPC command and its result. `ipc-err` is a command that failed.
- `[ouncevk] NVN call to a function that is not implemented: <name>`: see the next section.
- `[ouncevk] no shaders.spvpack found for <title id>`: the shader pack is missing.
- `[exc] ...`: state of the crash hook. `[exc] the crash hook slot ... was overwritten` means a fault now ends the process without a report.

## 4. Symptoms and tools

All flag files are on the card in `sdmc:/kanso/`. A flag file is a file that exists; its content is used only where it is written below. Create one by writing a file on your computer and pushing it:

```sh
: > build/runs/flag                       # an empty file
kanso-sd push build/runs/flag /kanso/svc_trace
```

For a flag with content:

```sh
printf 'thread lock\n' > build/runs/flag
kanso-sd push build/runs/flag /kanso/trace_channels
```

The loader reads most flags when the game starts, so a new flag takes effect at the next run. Some arm flags (`capture_frame`, `capture_cmds`, `trace.arm`, `diag_frame.arm`) are read while the game runs and are deleted when read.

| Symptom | What to turn on | File and content |
|---|---|---|
| Crash at boot, before the first frame | The boot watchdog is always on. Read `[boot-wd]` lines. Then add the thread dump and the SVC trace. | `thread_dump` (empty), `svc_trace` (empty) |
| Process dies silently, `crash.log` missing (Switch 2) | The console's error report, then the dense watchdog | `reports/reports.txt` (section 3), `wd_dense` (see below) |
| Dies late, after the first frame, without a report | The frozen-thread watch (full game speed) | `wd_frozen` (empty) |
| Freeze, game window stays, no new frames | Thread dump, trace channels `thread lock`, SVC trace | `thread_dump`, `trace_channels` with `thread lock`, `svc_trace` |
| Whole system hangs or restarts (GPU fault) | Wait for each GPU submit, so the last log line names the culprit | `gpu_sync` (empty, or with `draw`) |
| Black screen, game runs | Frame picture, trace channels `present shader pipeline`, check the shader pack | `capture_frame`, `trace_channels` |
| Wrong rendering | Frame capture and trace channels for draws, textures, shaders | `capture_cmds`, `capture_frame`, `trace.arm`, `trace_channels` |
| Driver suspected | Driver debug options | `nvk_debug` |
| Slow frame rate | Read `perf:` and `[upload]` lines first. Then trace channels. | `trace_channels` |
| Missing NVN function | Read the log (no flag needed) | `[ouncevk] NVN call to a function that is not implemented: <name>` |
| Missing service | Read the log (no flag needed), then the stand-in switch | `[svc] sm: GetService(..)`, `stand_in` |
| Video does not play | Movie decoder trace | `movie_trace` (empty) |
| Audio problem | Turn audio off to separate it | `no_audio` (empty) |
| Need the console while the game runs | Debug mode (USB MTP stays up in the game) | `debug` (empty) |

### Flag file reference

**`svc_trace`** (empty). The flight recorder. A synced log line before every game SVC and around each IPC message. The last line before a whole-system crash names the call that caused it. It also logs the first wait of one second or more on each handle set, so you can match a thread that never wakes to the IPC answer that gave it the handle (`ipc< ... got=`). It is very slow: each line is written to the card with `fsync`, under the shim lock. Use it for one run only.

**`trace_channels`** (names). Turns on named groups of log lines, like Wine debug channels. One name per line, or separated by commas or spaces. Case does not matter. `#` starts a comment. `all` turns on everything. A leading `-` removes a channel: `all,-draw`. Unknown names are counted and skipped. The channels are: `thread`, `lock`, `svc`, `fs`, `nvn`, `draw`, `pipeline`, `shader`, `texture`, `present`, `audio`, `titles`. Each line has the prefix `[trace:<name>]`. A channel logs even with `log=0` in `game.cfg`. See [crates/kanso-vk/src/trace_chan.rs](../crates/kanso-vk/src/trace_chan.rs).

```text
thread lock
```

**`thread_dump`** (empty). Every 30 seconds the heartbeat prints each game thread: place, and the last `svcWaitSynchronization` it made, how that wait went, and how many waits and cancels it saw. A thread that stopped then shows what it waits for. Read at the first heartbeat. See [crates/kanso-loader/src/svc/wait_trace.rs](../crates/kanso-loader/src/svc/wait_trace.rs).

**`wd_dense`** (up to three lines). The dense watchdog, for a game that dies without any report. Once the game's initialisers are done, it stops every game thread, reads where each one is, writes a line for each thread that moved to `sdmc:/kanso/wd_dense.log` (flushed while the threads are stopped), and lets them run for a very short slice. The last lines of the file are at most one slice before the end of the process. The file has raw addresses only; name them with [section 6](#6-naming-addresses). The game runs much slower in this phase.

- Line 1 (optional, three characters or more): a text. The phase starts at the first line of `loader.log` that contains it. Use this for a game that ends late in its start.
- Line 2 (optional): a text. From the first line of `loader.log` after the start of the phase that contains it, the watchdog does not sleep between steps, and each line has all general registers. Use this for the last slices before the death.
- Line 3 (optional): a number, the slice in microseconds. Default 20.

An empty file is valid: then the phase starts when the initialisers are done. Example with all three lines:

```text
mapped main
x1=0x1040000
20
```

The phase is limited (400,000 steps, 150,000 lines, 120 s). See [crates/kanso-loader/src/bootwd/dense.rs](../crates/kanso-loader/src/bootwd/dense.rs).

**`wd_frozen`** (empty). Samples every game thread every 20 ms after the first frame, at full game speed. When a thread's registers do not change for a while and it is not in a kernel call, the watch logs its registers, the instructions at its pc, its callers, and which registers point to no memory. Output: `sdmc:/kanso/wd_frozen.log`. On Switch 2, a thread that faults stays where it faulted, with all registers, until the system ends the process some seconds later. This watch finds it without slowing the game as `wd_dense` does. See [crates/kanso-loader/src/bootwd/frozen.rs](../crates/kanso-loader/src/bootwd/frozen.rs).

**`gpu_sync`** (empty, or the words `draw` and `keyboard`). Waits for each GPU submit and logs it. If a GPU fault takes the whole system down, the last line names the submit. With `draw` in the file, each draw is given to the GPU and awaited on its own, so the log names the draw the GPU does not finish. With `keyboard` as well, this starts only after the game showed the console keyboard. Much slower.

**`debug`** (empty; content `selftest` makes the loader fault on purpose). Debug mode. The loader starts a USB MTP server that stays up while the game runs (and after a crash, the faulting thread is parked). Use it when you must read files while the game runs. It is not started in test mode. On Switch 2 the crash entry does not run (section 3), so it helps less there than on Switch 1.

**`exc_hold`** (empty). Asks the crash entry to hold the faulting thread. Measured on Switch 2: no effect, because the entry is not reached.

**`stand_in`** (service names, one per line, at most a small fixed number). For each listed service, Kanso answers every request with success and empty output, even if `sm` has the service. A measurement for an optional service the game opens (for example `stpl:u`): if the run changes with the name in the file, the end came from that service. This is a probe, not a fix.

**`no_audio`** (empty). The audio services are refused, so the game runs without sound. Use it to find out whether an audio problem causes a hang.

**`nvn_fin_trace`** (empty). A log line before and after each of the first NVN `*Finalize` calls. A last `start` without `done` puts a fault in Kanso's finalizer. A last `done` puts it in the game.

**`movie_trace`** (empty). Logs the first calls of the game to the SDK's video decoder (`movie::Decoder`) and counts all calls. The thread dump prints the counts. Written by the heartbeat thread so it changes timing little.

**`nvdrv_off`** (empty). Turns the whole `nvdrv` emulation off. The SDK start does not run and `nvdrv` is refused. **`nvdrv_trace`** logs each command and keeps engine inputs in `sdmc:/kanso/nvdrv/`. **`nvdrv_steps`** logs the steps of the platform. **`nvdrv_nodecode`** is a switch for the hardware video decoder path; the code names no more than its flag. These four are for video and GPU-engine problems.

**`nv_probe`**, **`svc_probe_event`**, **`svc_probe_limit`** (empty). Probes that open the nv devices, call `svcCreateEvent`, or read the event limit, to see what the console allows. `svc_probe_event` can kill the process (`svcCreateEvent` is forbidden on Switch 2). Use them only to repeat a known measurement.

**`nvk_debug`** (first line: options). The first line goes into the environment variable `NVK_DEBUG` of the Vulkan driver, before the instance is created. Lower-case letters, digits, `_` and `,` only. Examples: `no_cbuf`, `push_sync`, `full_cmd_flush`, or `a,b`. If the run changes, the driver is part of the problem. The file stays on the card until you remove it.

```text
push_sync
```

**`mesa_cache_off`** (empty) sets `MESA_SHADER_CACHE_DISABLE=true`. **`mesa_cache_title`** (empty) sets `MESA_SHADER_CACHE_DIR=sdmc:/kanso/<title id>/mesa_cache`. Use them to rule out a stale shader cache.

**`depth_clamp_zero_one`** (empty). Enables the `VK_EXT_depth_clamp_zero_one` feature on the device, for a near-clip probe.

**`lock_spin`** and **`tag_main`** (empty). Restore older behaviour: `lock_spin` makes a lock waiter look again every microsecond instead of sleeping in the kernel; `tag_main` gives every thread the main thread's lock owner tag. The log prints `[lock] mode=` and `[tag] mode=` at start. These exist to compare with the new behaviour.

**`capture_frame`** (empty, or `every=<presents> count=<n>`). For a Vulkan passthrough title, writes the game's own image as `frame.bmp` (or `frame_<k>.bmp` for a series) in the run folder. The file is looked for every 60 presents and deleted when read. The picture is the game's image before the upscaler and overlays. `no_frame_capture` (empty) turns the capture code off.

**`capture_cmds`** (empty, or options). For an NVN title, captures one batch of NVN command buffers with draws into `sdmc:/kanso/<title id>/cap<n>/cmds.ovkcap`, complete enough to replay on another computer. Options (one line, `key=value` separated by spaces): `frame=<n>` (arm from that frame), `batches=<k>` (also save the next `k-1` batches), `every=<s> count=<n>` (n captures, one each s seconds; for a scene the player must walk to), `when=layers` (wait for a pass with all layers of a cube map or array texture), `skip=<n>`, `watch` or `watch=<n>`, `quiet`, `probe=<1|2|3|4>`. The file is deleted when it is used. Read the capture with:

```sh
cargo run -p kanso-cap -- <folder> [options]
```

The module doc of [crates/kanso-loader/src/ovk_vk/cmd_capture.rs](../crates/kanso-loader/src/ovk_vk/cmd_capture.rs) lists the options and the budgets; `kanso-cap` is the reader on your computer (see [crates/kanso-cap/src/cap.rs](../crates/kanso-cap/src/cap.rs) for its options). A capture waits for the GPU after each pass, so a fault that depends on GPU ordering may not show in it (use `quiet`).

**`trace.arm`** (empty, or `every=<frames> count=<n>`). For a title that draws with its own Vulkan (the log says `api=vulkan`). Records frames: empty means frames 900, 2100 and 3600. Writes `sdmc:/kanso/vk_trace_<n>.txt` and `spv_*.spv`. The file is deleted when read at start.

**`diag_frame.arm`** (a frame number; default 300). Writes `sdmc:/kanso/diag_frame.txt` with samples of the present texture after that frame. Unclear from the code what it is best for; it is a diagnostic for one earlier probe.

**`autotest`** (`run_seconds=<n>`, `timeout_seconds=<n>`, `capture=1`). Test mode. Normally you do not write it by hand: `kanso-run` does. Test mode writes `run.result`, ends the run after a set time, and restarts the menu with USB MTP so no hands are needed.

```sh
cargo run --manifest-path companion/Cargo.toml --release -p kanso-sync --bin kanso-run -- --run-seconds 20 <title id>
```

`kanso-run` runs each game from the menu, copies the result files to `build/runs/<date>/<title id>/`, and writes `summary.md` and `summary.json`. With no game named it runs all games that `kanso-sd titles` lists.

**`settings.ini`** and **`cfg.txt`**: `settings.ini` is a menu and loader settings file (read by the Vulkan init). `cfg.txt` is named in the menu's path tests. Unclear from the code what a bring-up uses them for; leave them alone.

### Missing NVN functions

A game asks for NVN functions by name, and the SDK asks for all of them at start. Every name that Kanso does not implement has its own stub. The first real call logs the name once:

```text
[ouncevk] NVN call to a function that is not implemented: nvnCommandBufferSomething
```

A stub returns 1 for names that contain `Initialize` and 0 for the rest, so the game goes on. A name in the log is a call the game really made. Most of the time, the missing function is the cause of a wrong picture or a stop. To see which functions are missing for all games, the report [build/nvn-coverage.md](../build/nvn-coverage.md) lists them. Regenerate it with `cargo test -p kanso-loader --lib write_coverage_report -- --ignored`. Implement the function with a host test first.

### Missing services

Search `loader.log` for `GetService`. A line with a non-zero `rc` is a service Kanso does not give to the game. Then:

1. Decide whether the game needs the service. Read what the game does after the failure.
2. If the service is optional for the game, try `stand_in` with its name. If the game now runs, the missing service was the cause, and Kanso should give a real session or a sound stand-in (a code change with a test).
3. Before you write a software replacement for a service, search the platform's API in the libounce headers (`switch2/`) for a hardware function that does the job.

## 5. Turning flags off again

Flags slow the game down or change its behaviour. `svc_trace` can slow a game so much that a load takes minutes. A stall with a trace flag on is not a proof of a runtime fault. Two games were read wrongly as GPU faults in this way.

Remove each flag right after you pull the log:

```sh
kanso-sd rm /kanso/svc_trace
kanso-sd rm /kanso/trace_channels
kanso-sd rm /kanso/thread_dump
kanso-sd rm /kanso/wd_dense
kanso-sd rm /kanso/wd_frozen
kanso-sd rm /kanso/gpu_sync
```

Write the card path as a literal in the command. Remove the flags you set, and no others.

Before you read a stall or a slow load as a runtime fault, look at the card:

```sh
kanso-sd ls /kanso
```

Check for trace flags, and check the `lk=` value of the `[boot-wd]` lines (time lost in the shim lock).

Also remove after use: `nvk_debug` (it stays on the card), `wd_dense.log`, `wd_frozen.log`, captures (`cap<n>` folders, `vk_trace_*.txt`, `spv_*.spv`) after you pulled them. Use `kanso-sd rmdir` for a folder. Check that your pulled copy is complete before you delete.

## 6. Naming addresses

The logs hold raw addresses in many places: `pc=0x..`, `lr=0x..`, `bt=[...]`, `fp=[...]`, the lines of `wd_dense.log` and `wd_frozen.log`. Name them before you reason about them.

### Loader addresses

The loader is position independent, and its code starts at `0x8000000` in the logs. So an address `0x8xxxxxx` is in the loader at offset `address - 0x8000000`. The build keeps the matching ELF in `target/switch2-link/kanso-loader.elf` and the link map in `target/switch2-link/kanso-loader.map`. Use LLVM tools (not part of this repository; install LLVM, for example `brew install llvm`):

```sh
llvm-nm -C --numeric-sort target/switch2-link/kanso-loader.elf | less
llvm-symbolizer --obj=target/switch2-link/kanso-loader.elf -f -C 0x<offset>
```

The ELF's code starts at address 0, so give the tools the offset (address minus `0x8000000`). `llvm-symbolizer` often finds no line information in a release build; then take the nearest symbol at or below the offset from the sorted `llvm-nm` list. The ELF must come from the same build as the `.nro` on the card. An old ELF gives wrong names without a warning. Build the loader again and verify the push when in doubt.

### Game addresses

A game module is mapped by the loader. Find the module line in `loader.log`:

```sh
grep -n '^mapped ' build/runs/loader.log
```

```text
mapped <module>: nro_base=0x.. game_base=0x.. size=0x.. bss=0x.. ro=0x.. data=0x.. patches=.. svc_hooks=.. inline_hooks=.. hooks=[...]
```

Subtract the module's base from the address to get the offset in the game's module. Which of `nro_base` and `game_base` is the base for an offset in the NSO file is not stated in one place; compare a known address from the log (a `module+offset` line from the boot watchdog, which uses the loader's own module table) against both, and use the base that matches. The offset in the NSO is what you give to a disassembler. Dump the game's `main` with a tool that reads NSO (the `exefs/main` file of the game folder), then look at the code around the offset.

For a thread in the middle of a library function, take the `lr` and the frame chain too (`fp=[...]`): the frame chain gives the callers.

The `[boot-wd]` and `CRASH` lines already print `module+offset` for game code. Use those where you have them, and the raw tools for `wd_dense.log` only.

## 7. When a title entry is the fix

A title entry is a statement about one game. It is in [crates/kanso-titles/src/titles.rs](../crates/kanso-titles/src/titles.rs). The loader reads the resolved profile through four layers, from highest to lowest: title, engine family, graphics API, core default. See [crates/kanso-titles/src/layers.rs](../crates/kanso-titles/src/layers.rs).

### What an entry may contain

A `TitleEntry` has the title id, the name, and a `PartialProfile`. The profile may state:

- `pin_default_core0`, `vk_unaligned_stride_fix`, `shrink_heap_for_phys_mb`, `stock_fps`, `host_args` (the arguments the game reads as its host command line, for example `-nothreadtimeout` for an Unreal game).
- `graphics_api` and `engine_family`, only to override what nxkit says (the identity of a game comes from nxkit's generated table, [crates/kanso-titles/src/nxkit_titles.rs](../crates/kanso-titles/src/nxkit_titles.rs); update it with `cargo run -p xtask -- gen-titles`).

Each value is a `Fact`: the value and its `Evidence`.

- `Tested { test }`: a test in this workspace checks the value.
- `Recorded { source, read }`: a record outside the workspace says so (a device log with its run name, an nxkit title module at a commit), and the day you read it.
- `Unverified { note }`: believed, not checked. The note says why and what would check it.

The evidence shows in the loader's `title profile:` line and in a bug report. Name your source: the run folder name or the log line. `Evidence::CARRIED_OVER` marks an old value with no named test or log; do not add new values with it.

### The rule

The title layer holds facts about a game or an engine family. It does not hold workarounds for core bugs. If the game starts only because a title entry hides a defect in the loader, the defect stays, and the next game with the same engine hits it again.

Use this test:

1. Can you say why the game needs the value, in terms of what the game does (an argument it reads, a heap size its engine expects, a frame rate it ships with)? Then it can be a title entry.
2. Is the reason "the loader does the wrong thing and this switch hides it"? Then fix the loader, with a measurement and a host test.
3. Is the same fact true for the whole engine family? Then state it in the family layer (`crates/kanso-titles/src/families/`), not the title. State it at the layer your evidence covers: one game seen means title layer, with a note that says what would move it to the family (a second game with the same behaviour).

`cargo run -p xtask -- check` refuses code outside `kanso-titles` and `kanso-abi` that branches on a title id or names an engine family variant. Other crates ask the resolved profile a question ("pin the default core?"), never the game. The check also tests the layer graph of the crates, the file size limit (600 lines), and panics in production code. Run it before every commit:

```sh
cargo run -p xtask -- check
cargo test -p kanso-titles
```

Do not add a game to the table to make a log line go away. A new title with no overrides is fine (the `EMPTY` profile): it makes the name known.

## 8. Reporting results

Open a GitHub issue at <https://github.com/v0lumehi/kanso/issues> (the repository of the releases). One issue per game and symptom. Attach:

1. **Game**: name, title id, version, Switch 1 or Switch 2 title, how it is stored (folder, `.nsp`, `.nsz`, `.nup`). Do not attach game files or keys.
2. **Build**: the Kanso commit or release version, and whether the menu and the loader have the same version (`kanso-sd verify` result for the loader).
3. **Files of the run**, pulled from `/kanso/logs/<title id>/`: `loader.log`, `crash.log` (when it exists), `mesa.log`, `run.result`. Add the `prev/` copy if the run before was different.
4. **The console's reports**: `/kanso/reports/reports.txt` for a death with no `crash.log`.
5. **Flag files and their output** that you used, with the exact content of each flag file: `wd_dense.log`, `wd_frozen.log`, the trace channel list.
6. **Shader pack info** for a Switch 1 NVN game: the `nxb` version, and the content of `switch2_pack.json`.
7. **What you saw**: the symptom in one sentence, the point where it happens (loading, menu, in game, after how many seconds), and a `frame.bmp` for a rendering problem.
8. **What you tried**: each run, with its one change and its result. Name the first line in the log that is wrong.
9. **Which flags were on**. Say when the run with `svc_trace` or another slow flag was the only one that failed; a slow flag can cause the stall.
10. For a fix: the host test that fails without it, and the output of `cargo run -p xtask -- check`.

Check the logs for personal data before you attach them (user names in paths are not expected, but check). Cut long logs to the part that matters, and attach the full file as well.

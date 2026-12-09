//! What the loader does with each kernel call (SVC `0x00..0xBF`) of a Switch 1 game on Switch 2.
//!
//! The Switch 2 kernel does not let the Kanso process make every call a Switch 1 game makes. A call it does
//! not permit ends the process at once, with no exception and no crash report (run
//! `2026-12-08-mario18`: `svcCreateEvent`). So every SVC has one of three actions:
//!
//! - [`SvcAction::Allowed`] ("allowed"): the dispatcher may give the call to the Switch 2 kernel.
//! - [`SvcAction::Emulated`] ("emulated"): the loader makes the call itself; the kernel never sees it.
//! - [`SvcAction::Unknown`] ("unknown"): no proof that the kernel permits it. The dispatcher does not give
//!   it to the kernel: it writes one log line per SVC and gives the game [`RESULT_NOT_IMPLEMENTED`].
//!
//! Each entry carries its proof ([`Proof`]). Proof from a run means: the run log
//! (`build/runs/<run>/<title>/loader.log`) has `[svc] first <name>` for the call, the dispatcher gave it
//! to the kernel, and the log goes on after it. The run folder name holds the date.
//!
//! Why `NotImplemented` (`0x4201`, kernel module 1, description 33) for an unknown call: it says what is
//! true (this call is not done for the game), it is a kernel result that Switch 1 code knows, and it is not
//! a result a game waits for or retries on (such as `TimedOut` or `Cancelled`). A game that cannot go on
//! without the call stops at its own abort (`svcBreak`), which the loader logs with the caller's address.

use core::ffi::CStr;
use core::sync::atomic::{AtomicU32, Ordering};

/// Number of SVC numbers in the table (`0x00..0xC0`).
pub const SVC_COUNT: usize = 0xC0;

/// Kernel result `NotImplemented` (module 1, description 33): the answer to an unknown call.
pub const RESULT_NOT_IMPLEMENTED: u32 = 0x4201;

/// Kernel result `InvalidHandle` (module 1, description 114): the answer to an emulated call whose handle
/// the loader did not make (e.g. `SignalEvent` on a handle that is not a loader event).
pub use crate::events::RESULT_INVALID_HANDLE;

/// What the dispatcher does with a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvcAction {
    /// Allowed: the call may go to the Switch 2 kernel.
    Allowed,
    /// Emulated: the loader makes the call itself and never gives it to the kernel.
    Emulated,
    /// Unknown: not given to the kernel; one log line and [`RESULT_NOT_IMPLEMENTED`].
    Unknown,
}

/// Why an entry has its action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proof {
    /// A game made the call, the dispatcher gave it to the kernel, and the run went on (run folders).
    GameRun(&'static [&'static str]),
    /// The loader itself makes the call on Switch 2 in every run and goes on (where in the loader).
    Loader(&'static str),
    /// Not checked on the device ("unchecked"). Allowed because a refusal would break games that may run.
    Unchecked(&'static str),
    /// The call ended the process on the device (run folder).
    Fatal(&'static str),
    /// No proof either way.
    None,
}

/// One row of the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SvcEntry {
    /// Horizon name of the call (as in libnx/libounce `svc.h`, without `svc`).
    pub name: &'static CStr,
    pub action: SvcAction,
    pub proof: Proof,
}

impl SvcEntry {
    /// The name as text.
    pub fn name_str(&self) -> &'static str {
        match self.name.to_str() {
            Ok(s) => s,
            Err(_) => "?",
        }
    }
}

/// What the dispatcher does with a call that no arm of it answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallthrough {
    /// Give the call to the Switch 2 kernel.
    Kernel,
    /// Do not call the kernel; give the game this result in `x0`.
    Refuse(u32),
}

/// Super Mario Galaxy and Octopath Traveler II: the first runs in which the call came back.
const BOTH: &[&str] = &["2026-12-07-ot2-run10", "2026-12-08-mario1"];
/// Super Mario Galaxy only.
const MARIO: &[&str] = &["2026-12-08-mario1"];

/// The table row for SVC `n`. Numbers from `0xC0` up are [`SvcAction::Unknown`].
pub const fn svc_entry(n: u32) -> SvcEntry {
    use Proof::{Fatal, GameRun, Loader, Unchecked};
    use SvcAction::{Allowed, Emulated, Unknown};
    let (action, proof) = match n {
        // --- Allowed, with a run in which a game made the call and went on. ---
        0x03 => (Allowed, GameRun(&["2026-12-08-mario13"])), // SetMemoryAttribute
        0x04 => (Allowed, GameRun(BOTH)),                    // MapMemory
        0x05 => (Allowed, GameRun(BOTH)),                    // UnmapMemory
        0x06 => (Allowed, GameRun(BOTH)),                    // QueryMemory
        0x08 => (Allowed, GameRun(BOTH)),                    // CreateThread
        0x09 => (Allowed, GameRun(BOTH)),                    // StartThread
        0x0A => (Allowed, GameRun(BOTH)),                    // ExitThread
        0x0B => (Allowed, GameRun(BOTH)),                    // SleepThread
        0x0C => (Allowed, GameRun(BOTH)),                    // GetThreadPriority
        0x0D => (Allowed, GameRun(BOTH)),                    // SetThreadPriority
        0x0E => (Allowed, GameRun(&["2026-12-07-ot2-run10", "2026-12-08-mario11"])), // GetThreadCoreMask
        0x0F => (Allowed, GameRun(BOTH)),                    // SetThreadCoreMask
        0x13 => (Allowed, GameRun(BOTH)),                    // MapSharedMemory
        0x15 => (Allowed, GameRun(&["2026-12-07-ot2-run10", "2026-12-08-mario11"])), // CreateTransferMemory
        0x16 => (Allowed, GameRun(BOTH)),                    // CloseHandle (loader handles are closed by the loader)
        0x17 => (Allowed, GameRun(MARIO)),                   // ResetSignal (loader events are reset by the loader)
        0x18 => (Allowed, GameRun(BOTH)),                    // WaitSynchronization (loader events are waited on by the loader)
        0x19 => (Allowed, GameRun(MARIO)),                   // CancelSynchronization
        0x1A => (Allowed, GameRun(BOTH)),                    // ArbitrateLock
        0x1B => (Allowed, GameRun(BOTH)),                    // ArbitrateUnlock
        0x1C => (Allowed, GameRun(BOTH)),                    // WaitProcessWideKeyAtomic
        0x1D => (Allowed, GameRun(BOTH)),                    // SignalProcessWideKey
        0x1F => (Allowed, GameRun(BOTH)),                    // ConnectToNamedPort
        0x21 => (Allowed, GameRun(BOTH)),                    // SendSyncRequest (stand-in sessions answered by the loader)
        0x25 => (Allowed, GameRun(BOTH)),                    // GetThreadId
        0x29 => (Allowed, GameRun(BOTH)),                    // GetInfo (memory types answered by the loader)
        0x2C => (Allowed, GameRun(BOTH)),                    // MapPhysicalMemory
        0x2D => (Allowed, GameRun(&["2026-12-07-ot2-run10"])), // UnmapPhysicalMemory
        0x34 => (Allowed, GameRun(MARIO)),                   // WaitForAddress
        0x35 => (Allowed, GameRun(MARIO)),                   // SignalToAddress

        // --- Allowed, because the loader makes the call itself in every run. ---
        // SetHeapSize: the loader sets its heap at boot (`kanso-loader/src/entry.rs`), every run in build/runs.
        0x01 => (Allowed, Loader("entry.rs sets the heap at boot")),
        // Unknown80 (Switch 2 only, libounce `switch2/kernel/svc.h`): sets a memory attribute (mask 0x20) on CPU
        // memory before it is registered with the GPU. libounce's GSV1 code (`services/gsv.c`) makes it in the
        // Kanso process whenever the Vulkan driver maps memory. Mario Kart World makes it at start; refused,
        // its run ended 0.4 s later (run 2026-12-08-mkw1).
        0x80 => (Allowed, Loader("libounce services/gsv.c before it registers memory with the GPU")),
        // ClearEvent: libounce's VI2 code (`switch2/services/vi2.c`, `_vi2DrainSignaled`) clears its kernel event
        // before each drain of the vsync notifications. Events of the loader are answered by the dispatcher arm.
        0x12 => (Allowed, Loader("libounce switch2/services/vi2.c clears its vsync event")),

        // --- Allowed, unchecked: no run shows the call; refusing it could break a game that runs. ---
        0x02 => (Allowed, Unchecked("the dispatcher arm forwards it; no game call seen")), // SetMemoryPermission
        0x10 => (Allowed, Unchecked("returns the core number, not a result; libounce newlib calls it")), // GetCurrentProcessorNumber
        0x14 => (Allowed, Unchecked("the unmap of MapSharedMemory (0x13, proved); libounce shmem calls it")), // UnmapSharedMemory
        0x1E => (Allowed, Unchecked("returns the tick, not a result; libounce vi2 calls it")), // GetSystemTick
        0x32 => (Allowed, Unchecked("Unity GC: the dispatcher had an arm to pass it")), // SetThreadActivity
        0x33 => (Allowed, Unchecked("Unity GC: the dispatcher had an arm to pass it")), // GetThreadContext3
        // SignalEvent: not all writable events are the loader's. Mario Kart World gets a kernel event from the
        // applet service (command 204) and signals it; refused, the game aborted with 0xE401 (run 2026-12-08-mkw2).
        // Events of the loader are still answered by the dispatcher arm.
        0x11 => (Allowed, Unchecked("a service gives the game a writable kernel event (run 2026-12-08-mkw2)")),

        // --- Emulated: the loader makes the call; the kernel never sees it. ---
        0x07 => (Emulated, Proof::None), // ExitProcess: the loader logs it and ends the process itself
        0x26 => (Emulated, Proof::None), // Break: the loader logs the caller and ends the process itself
        0x27 => (Emulated, Proof::None), // OutputDebugString: written to the loader log
        // CreateEvent: the kernel ends the process at the call (run 2026-12-08-mario18, 2026-12-08).
        0x45 => (Emulated, Fatal("2026-12-08-mario18")),

        // ReturnFromException: the kernel ends the process at the call (run 2026-12-09-totk8, made alone with
        // result 0 outside an exception). Refused, a game gets NotImplemented and a log line instead.
        0x28 => (Unknown, Fatal("2026-12-09-totk8")),

        // --- Unknown: everything else (see the module docs). ---
        // GetResourceLimitLimitValue (0x30) is suspected to end the process like CreateEvent: in the runs
        // before 2026-12-08-mario18 a death looked the same after svcGetInfo 9, but this was not proved alone.
        _ => (Unknown, Proof::None),
    };
    SvcEntry {
        name: svc_full_name(n),
        action,
        proof,
    }
}

/// What the dispatcher does with SVC `n` when no arm of it answered the call.
pub const fn fallthrough(n: u32) -> Fallthrough {
    match svc_entry(n).action {
        SvcAction::Allowed => Fallthrough::Kernel,
        // An emulated call reaches the fallthrough only when its arm did not know the handle.
        SvcAction::Emulated => Fallthrough::Refuse(RESULT_INVALID_HANDLE),
        SvcAction::Unknown => Fallthrough::Refuse(RESULT_NOT_IMPLEMENTED),
    }
}

/// The action as a short word for log lines ("allowed", "emulated", "unknown").
pub const fn action_word(action: SvcAction) -> &'static str {
    match action {
        SvcAction::Allowed => "allowed",
        SvcAction::Emulated => "emulated",
        SvcAction::Unknown => "unknown",
    }
}

/// A set of SVC numbers, to log a refusal once per SVC. All numbers from `0xC0` up share one slot.
pub struct SvcOnce {
    bits: [AtomicU32; 7],
}

impl Default for SvcOnce {
    fn default() -> Self {
        Self::new()
    }
}

impl SvcOnce {
    pub const fn new() -> Self {
        Self {
            bits: [
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0),
            ],
        }
    }

    /// `true` the first time it is called for `n` (since the last [`SvcOnce::reset`]).
    pub fn first(&self, n: u32) -> bool {
        let slot = if (n as usize) < SVC_COUNT {
            n as usize
        } else {
            SVC_COUNT
        };
        let bit = 1u32 << (slot % 32);
        match self.bits.get(slot / 32) {
            Some(word) => (word.fetch_or(bit, Ordering::Relaxed) & bit) == 0,
            None => false,
        }
    }

    pub fn reset(&self) {
        for word in &self.bits {
            word.store(0, Ordering::Relaxed);
        }
    }
}

/// The Horizon name of SVC `n` (libounce `nx/source/kernel/svc.s` and `switch2/kernel/svc_switch2.s`).
pub const fn svc_full_name(n: u32) -> &'static CStr {
    match n {
        0x01 => c"SetHeapSize",
        0x02 => c"SetMemoryPermission",
        0x03 => c"SetMemoryAttribute",
        0x04 => c"MapMemory",
        0x05 => c"UnmapMemory",
        0x06 => c"QueryMemory",
        0x07 => c"ExitProcess",
        0x08 => c"CreateThread",
        0x09 => c"StartThread",
        0x0A => c"ExitThread",
        0x0B => c"SleepThread",
        0x0C => c"GetThreadPriority",
        0x0D => c"SetThreadPriority",
        0x0E => c"GetThreadCoreMask",
        0x0F => c"SetThreadCoreMask",
        0x10 => c"GetCurrentProcessorNumber",
        0x11 => c"SignalEvent",
        0x12 => c"ClearEvent",
        0x13 => c"MapSharedMemory",
        0x14 => c"UnmapSharedMemory",
        0x15 => c"CreateTransferMemory",
        0x16 => c"CloseHandle",
        0x17 => c"ResetSignal",
        0x18 => c"WaitSynchronization",
        0x19 => c"CancelSynchronization",
        0x1A => c"ArbitrateLock",
        0x1B => c"ArbitrateUnlock",
        0x1C => c"WaitProcessWideKeyAtomic",
        0x1D => c"SignalProcessWideKey",
        0x1E => c"GetSystemTick",
        0x1F => c"ConnectToNamedPort",
        0x20 => c"SendSyncRequestLight",
        0x21 => c"SendSyncRequest",
        0x22 => c"SendSyncRequestWithUserBuffer",
        0x23 => c"SendAsyncRequestWithUserBuffer",
        0x24 => c"GetProcessId",
        0x25 => c"GetThreadId",
        0x26 => c"Break",
        0x27 => c"OutputDebugString",
        0x28 => c"ReturnFromException",
        0x29 => c"GetInfo",
        0x2A => c"FlushEntireDataCache",
        0x2B => c"FlushDataCache",
        0x2C => c"MapPhysicalMemory",
        0x2D => c"UnmapPhysicalMemory",
        0x2E => c"GetDebugFutureThreadInfo",
        0x2F => c"GetLastThreadInfo",
        0x30 => c"GetResourceLimitLimitValue",
        0x31 => c"GetResourceLimitCurrentValue",
        0x32 => c"SetThreadActivity",
        0x33 => c"GetThreadContext3",
        0x34 => c"WaitForAddress",
        0x35 => c"SignalToAddress",
        0x36 => c"SynchronizePreemptionState",
        0x37 => c"GetResourceLimitPeakValue",
        0x39 => c"CreateIoPool",
        0x3A => c"CreateIoRegion",
        0x3C => c"KernelDebug",
        0x3D => c"ChangeKernelTraceState",
        0x40 => c"CreateSession",
        0x41 => c"AcceptSession",
        0x42 => c"ReplyAndReceiveLight",
        0x43 => c"ReplyAndReceive",
        0x44 => c"ReplyAndReceiveWithUserBuffer",
        0x45 => c"CreateEvent",
        0x46 => c"MapIoRegion",
        0x47 => c"UnmapIoRegion",
        0x48 => c"MapPhysicalMemoryUnsafe",
        0x49 => c"UnmapPhysicalMemoryUnsafe",
        0x4A => c"SetUnsafeLimit",
        0x4B => c"CreateCodeMemory",
        0x4C => c"ControlCodeMemory",
        0x4D => c"SleepSystem",
        0x4E => c"ReadWriteRegister",
        0x4F => c"SetProcessActivity",
        0x50 => c"CreateSharedMemory",
        0x51 => c"MapTransferMemory",
        0x52 => c"UnmapTransferMemory",
        0x53 => c"CreateInterruptEvent",
        0x54 => c"QueryPhysicalAddress",
        0x55 => c"QueryMemoryMapping",
        0x56 => c"CreateDeviceAddressSpace",
        0x57 => c"AttachDeviceAddressSpace",
        0x58 => c"DetachDeviceAddressSpace",
        0x59 => c"MapDeviceAddressSpaceByForce",
        0x5A => c"MapDeviceAddressSpaceAligned",
        0x5B => c"MapDeviceAddressSpace",
        0x5C => c"UnmapDeviceAddressSpace",
        0x5D => c"InvalidateProcessDataCache",
        0x5E => c"StoreProcessDataCache",
        0x5F => c"FlushProcessDataCache",
        0x60 => c"DebugActiveProcess",
        0x61 => c"BreakDebugProcess",
        0x62 => c"TerminateDebugProcess",
        0x63 => c"GetDebugEvent",
        0x64 => c"ContinueDebugEvent",
        0x65 => c"GetProcessList",
        0x66 => c"GetThreadList",
        0x67 => c"GetDebugThreadContext",
        0x68 => c"SetDebugThreadContext",
        0x69 => c"QueryDebugProcessMemory",
        0x6A => c"ReadDebugProcessMemory",
        0x6B => c"WriteDebugProcessMemory",
        0x6C => c"SetHardwareBreakPoint",
        0x6D => c"GetDebugThreadParam",
        0x6F => c"GetSystemInfo",
        0x70 => c"CreatePort",
        0x71 => c"ManageNamedPort",
        0x72 => c"ConnectToPort",
        0x73 => c"SetProcessMemoryPermission",
        0x74 => c"MapProcessMemory",
        0x75 => c"UnmapProcessMemory",
        0x76 => c"QueryProcessMemory",
        0x77 => c"MapProcessCodeMemory",
        0x78 => c"UnmapProcessCodeMemory",
        0x79 => c"CreateProcess",
        0x7A => c"StartProcess",
        0x7B => c"TerminateProcess",
        0x7C => c"GetProcessInfo",
        0x7D => c"CreateResourceLimit",
        0x7E => c"SetResourceLimitLimitValue",
        0x7F => c"CallSecureMonitor",
        // Switch 2 only (libounce `svcUnknown80`): no Switch 1 game has it.
        0x80 => c"Unknown80",
        0x90 => c"MapInsecurePhysicalMemory",
        0x91 => c"UnmapInsecurePhysicalMemory",
        _ => c"Unassigned",
    }
}

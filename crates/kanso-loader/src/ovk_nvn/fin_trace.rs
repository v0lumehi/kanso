//! Measurement (`sdmc:/kanso/nvn_fin_trace`): a log line before and after each of the first NVN `*Finalize`
//! calls the game makes through `nvnDeviceGetProcAddress`.
//!
//! Super Smash Bros. Ultimate ends with a data abort and no report right after its main thread walks its list of
//! objects to release (`main+0x374b540`, run 2026-12-09-ssbu05). A last line `start` without `done` puts the
//! fault in Kanso's finalizer; a last `done` puts it in the game after the call.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use crate::shims::core::log_rust;

/// On when the switch file exists (read at start).
pub(crate) static ON: AtomicBool = AtomicBool::new(false);

/// The finalizers that are traced, in the order of [`WRAPPERS`].
const NAMES: [&str; 13] = [
    "nvnBufferFinalize",
    "nvnCommandBufferFinalize",
    "nvnDeviceFinalize",
    "nvnEventFinalize",
    "nvnMemoryPoolFinalize",
    "nvnProgramFinalize",
    "nvnQueueFinalize",
    "nvnSamplerFinalize",
    "nvnSamplerPoolFinalize",
    "nvnSyncFinalize",
    "nvnTextureFinalize",
    "nvnTexturePoolFinalize",
    "nvnWindowFinalize",
];

/// The lines logged at most (a start and a done line each).
const MAX_LOGGED: u32 = 400;

static ORIG: [AtomicUsize; 13] = [const { AtomicUsize::new(0) }; 13];
static LOGGED: AtomicU32 = AtomicU32::new(0);

type Finalizer = unsafe extern "C" fn(*mut c_void, usize, usize, usize) -> usize;

unsafe extern "C" fn wrap<const I: usize>(obj: *mut c_void, a1: usize, a2: usize, a3: usize) -> usize {
    let n = LOGGED.fetch_add(1, Ordering::Relaxed);
    let log = n < MAX_LOGGED;
    if log {
        log_rust(format_args!("[nvn-fin] #{n} {} obj={:p} start", NAMES[I], obj));
    }
    let f: Finalizer = core::mem::transmute(ORIG[I].load(Ordering::Relaxed));
    let r = f(obj, a1, a2, a3);
    if log {
        log_rust(format_args!("[nvn-fin] #{n} {} obj={:p} done", NAMES[I], obj));
    }
    r
}

const WRAPPERS: [Finalizer; 13] = [
    wrap::<0>, wrap::<1>, wrap::<2>, wrap::<3>, wrap::<4>, wrap::<5>, wrap::<6>, wrap::<7>, wrap::<8>, wrap::<9>,
    wrap::<10>, wrap::<11>, wrap::<12>,
];

/// The address to give the game for `name`, which Kanso implements at `addr`: a tracing wrapper when the
/// measurement is on and `name` is a traced finalizer, else `addr`.
pub(crate) fn proc_for(name: &str, addr: usize) -> usize {
    if !ON.load(Ordering::Relaxed) {
        return addr;
    }
    match NAMES.iter().position(|&n| n == name) {
        Some(i) => {
            ORIG[i].store(addr, Ordering::Relaxed);
            WRAPPERS[i] as usize
        }
        None => addr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_traced_finalizer_gets_a_wrapper_and_only_when_on() {
        assert_eq!(proc_for("nvnTextureFinalize", 0x1234), 0x1234);
        ON.store(true, Ordering::Relaxed);
        assert_eq!(proc_for("nvnDrawArrays", 0x1234), 0x1234);
        let w = proc_for("nvnTextureFinalize", 0x5678);
        assert_eq!(w, WRAPPERS[10] as usize);
        assert_eq!(ORIG[10].load(Ordering::Relaxed), 0x5678);
        ON.store(false, Ordering::Relaxed);
    }
}

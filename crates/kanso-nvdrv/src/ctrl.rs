//! `/dev/nvhost-ctrl`: the syncpoints and the wait events.
//!
//! A syncpoint is a counter of host1x. A submit promises a number of increments (the "max" value grows at
//! once and its new value is the fence that the game waits for); the engine does them while it runs the
//! command stream (the "min" value, the real counter). The engines of Kanso run each submit at once, so the
//! fence of a submit is reached when the submit returns, and a wait for it returns at once.
//!
//! A wait for a value that is not reached cannot be done by blocking (the service runs on the thread of the
//! game). The synchronous waits (`SYNCPT_WAIT`, `SYNCPT_WAITEX`) answer TIMEOUT at once. The event waits
//! (`EVENT_WAIT`, `EVENT_WAIT_ASYNC`) answer TIMEOUT and leave the event waiting: a later increment (by a
//! submit or `SYNCPT_INCR`) signals it. When the timeout of such a wait is infinite, nothing in this model
//! would ever wake the game, so the event is signalled at once (and it is logged).
//!
//! Ioctls (type 0x00), numbers and layouts from Ryujinx `NvHostCtrlDeviceFile.cs` and `NvHostEvent.cs`
//! (MIT), checked against the SDK of Super Mario Galaxy (`NvRmChannelSyncPointRead` 0xC0080014,
//! `NvRmChannelSyncPointIncr` 0x40040015, the wait helper behind `NvRmChannelSyncPointWaitTimeout` with
//! 0xC004001F register, 0xC010001E wait async, 0xC004001C signal (cancel), 0xC0040020 unregister, and
//! QueryEvent with event id `0x1000_0000 | slot`):
//! - 0x14 SYNCPT_READ `{u32 id; u32 value (out)}`, 0x1A SYNCPT_READ_MAX (same)
//! - 0x15 SYNCPT_INCR `{u32 id}`
//! - 0x16 SYNCPT_WAIT `{u32 id; u32 thresh; i32 timeout}`, 0x19 SYNCPT_WAITEX `{.., u32 value (out)}`
//! - 0x1B GET_CONFIG `{char domain[0x41]; char param[0x41]; char value[0x101]}`
//! - 0x1C EVENT_SIGNAL `{u32 slot}` (cancels the wait of the slot)
//! - 0x1D EVENT_WAIT, 0x1E EVENT_WAIT_ASYNC `{u32 id; u32 thresh; i32 timeout; u32 value}`
//! - 0x1F EVENT_REGISTER, 0x20 EVENT_UNREGISTER `{u32 slot}`, 0x21 EVENT_KILL `{u64 slot mask}`

use crate::ioctl::{get_u32, get_u64, hash_bytes, once, put_u32, LogOnce};
use crate::platform::{EventPair, NvPlatform};
use crate::result;

/// Number of host1x syncpoints of the Tegra X1 (Ryujinx `SynchronizationManager.MaxHardwareSyncpoints`).
pub const MAX_SYNCPOINTS: usize = 192;
/// Number of event slots of one nvhost-ctrl fd (Ryujinx `NvHostCtrlDeviceFile.EventsCount`).
pub const EVENT_SLOTS: usize = 64;
/// Timeout value of a wait without end.
const TIMEOUT_INFINITE: u32 = u32::MAX;

/// The syncpoints of the service.
pub struct Syncpoints {
    min: [u32; MAX_SYNCPOINTS],
    max: [u32; MAX_SYNCPOINTS],
    used: [bool; MAX_SYNCPOINTS],
}

impl Default for Syncpoints {
    fn default() -> Self {
        Self::new()
    }
}

impl Syncpoints {
    /// All syncpoints at 0, none allocated.
    pub const fn new() -> Self {
        Self {
            min: [0; MAX_SYNCPOINTS],
            max: [0; MAX_SYNCPOINTS],
            used: [false; MAX_SYNCPOINTS],
        }
    }

    /// Allocates a free syncpoint (ids from 1 up; 0 stays unused, like Ryujinx `NvHostSyncpt`).
    pub fn alloc(&mut self) -> Option<u32> {
        let i = self.used.iter().skip(1).position(|u| !u)? + 1;
        if let Some(u) = self.used.get_mut(i) {
            *u = true;
        }
        Some(i as u32)
    }

    /// The counter of `id`.
    pub fn read(&self, id: u32) -> Option<u32> {
        self.min.get(id as usize).copied()
    }

    /// The highest value promised for `id`.
    pub fn read_max(&self, id: u32) -> Option<u32> {
        self.max.get(id as usize).copied()
    }

    /// Increments the counter of `id`. `false` when `id` is out of range.
    pub fn incr(&mut self, id: u32) -> bool {
        let (Some(min), Some(max)) = (self.min.get_mut(id as usize), self.max.get_mut(id as usize))
        else {
            return false;
        };
        *min = min.wrapping_add(1);
        if !reached(*max, *min) {
            *max = *min;
        }
        true
    }

    /// Promises `n` increments of `id`; returns the new max (the fence threshold).
    pub fn add_max(&mut self, id: u32, n: u32) -> Option<u32> {
        let max = self.max.get_mut(id as usize)?;
        *max = max.wrapping_add(n);
        Some(*max)
    }

    /// Moves the counter of `id` up to `value` when it is below. `true` when it moved.
    pub fn catch_up(&mut self, id: u32, value: u32) -> bool {
        let Some(min) = self.min.get_mut(id as usize) else {
            return false;
        };
        if reached(*min, value) {
            return false;
        }
        *min = value;
        true
    }

    /// `true` when the counter of `id` reached `thresh`. `false` for an id out of range.
    pub fn is_reached(&self, id: u32, thresh: u32) -> bool {
        self.read(id).is_some_and(|v| reached(v, thresh))
    }
}

/// `true` when the counter `value` is at or past `thresh` (with wrap around, like host1x).
pub fn reached(value: u32, thresh: u32) -> bool {
    (value.wrapping_sub(thresh) as i32) >= 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotState {
    Available,
    Waiting { id: u32, thresh: u32 },
    Signaled,
    Cancelled,
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    pair: EventPair,
    state: SlotState,
}

/// The event slots of one nvhost-ctrl fd.
pub struct CtrlEvents {
    slots: [Option<Slot>; EVENT_SLOTS],
}

impl Default for CtrlEvents {
    fn default() -> Self {
        Self {
            slots: [None; EVENT_SLOTS],
        }
    }
}

/// The answer of one ioctl of nvhost-ctrl.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub result: u32,
    /// A syncpoint moved: the waiting events of all fds must be checked.
    pub incremented: bool,
}

fn done(result: u32) -> Outcome {
    Outcome {
        result,
        incremented: false,
    }
}

impl CtrlEvents {
    /// The readable end of the event of QueryEvent `event_id` (`0x1000_0000 | syncpoint << 16 | slot`, or
    /// `slot` in the low byte; Ryujinx `NvHostCtrlDeviceFile.QueryEvent`).
    pub fn query_event(&self, event_id: u32) -> Option<u32> {
        let slot = if event_id >> 28 == 1 {
            event_id & 0xFFFF
        } else {
            event_id & 0xFF
        };
        self.slots
            .get(slot as usize)?
            .as_ref()
            .map(|s| s.pair.readable)
    }

    /// Signals the events whose wait is reached.
    pub fn wake(&mut self, sp: &Syncpoints, plat: &mut dyn NvPlatform) {
        for s in self.slots.iter_mut().flatten() {
            if let SlotState::Waiting { id, thresh } = s.state {
                if sp.is_reached(id, thresh) {
                    plat.signal_event(s.pair.writable);
                    s.state = SlotState::Signaled;
                }
            }
        }
    }

    /// Closes all events (the fd is closed).
    pub fn close_all(&mut self, plat: &mut dyn NvPlatform) {
        for s in self.slots.iter_mut() {
            if let Some(slot) = s.take() {
                close_pair(slot.pair, plat);
            }
        }
    }

    /// Runs the nvhost-ctrl ioctl number `nr` on `args`.
    pub fn ioctl(
        &mut self,
        nr: u8,
        args: &mut [u8],
        sp: &mut Syncpoints,
        plat: &mut dyn NvPlatform,
        log: &mut LogOnce,
    ) -> Outcome {
        match nr {
            0x14 | 0x1A => done(read_syncpt(args, sp, nr == 0x1A)),
            0x15 => match get_u32(args, 0) {
                Some(id) if sp.incr(id) => Outcome {
                    result: result::SUCCESS,
                    incremented: true,
                },
                Some(_) => done(result::BAD_VALUE),
                None => done(result::INVALID_SIZE),
            },
            0x16 | 0x19 => done(sync_wait(args, sp, plat, log, nr == 0x19)),
            0x1B => done(get_config(args, plat, log)),
            0x1C => done(self.signal(args, plat)),
            0x1D | 0x1E => done(self.event_wait(args, sp, plat, log, nr == 0x1E)),
            0x1F => done(match get_u32(args, 0) {
                Some(slot) => self.register(slot, plat),
                None => result::INVALID_SIZE,
            }),
            0x20 => done(match get_u32(args, 0) {
                Some(slot) => self.unregister(slot, plat),
                None => result::INVALID_SIZE,
            }),
            0x21 => done(match get_u64(args, 0) {
                Some(mask) => self.kill(mask, plat),
                None => result::INVALID_SIZE,
            }),
            _ => done(result::NOT_IMPLEMENTED),
        }
    }

    fn register(&mut self, slot: u32, plat: &mut dyn NvPlatform) -> u32 {
        let r = self.unregister(slot, plat);
        if r != result::SUCCESS {
            return r;
        }
        let Some(pair) = plat.create_event() else {
            return result::INSUFFICIENT_MEMORY;
        };
        match self.slots.get_mut(slot as usize) {
            Some(s) => {
                *s = Some(Slot {
                    pair,
                    state: SlotState::Available,
                });
                result::SUCCESS
            }
            None => {
                close_pair(pair, plat);
                result::BAD_VALUE
            }
        }
    }

    fn unregister(&mut self, slot: u32, plat: &mut dyn NvPlatform) -> u32 {
        let Some(s) = self.slots.get_mut(slot as usize) else {
            return result::BAD_VALUE;
        };
        match s {
            None => result::SUCCESS,
            Some(Slot {
                state: SlotState::Waiting { .. },
                ..
            }) => result::BUSY,
            Some(slot) => {
                let pair = slot.pair;
                *s = None;
                close_pair(pair, plat);
                result::SUCCESS
            }
        }
    }

    fn kill(&mut self, mask: u64, plat: &mut dyn NvPlatform) -> u32 {
        let mut r = result::SUCCESS;
        for slot in 0..EVENT_SLOTS as u32 {
            if mask & (1u64 << slot) != 0 {
                let t = self.unregister(slot, plat);
                if t != result::SUCCESS {
                    r = t;
                }
            }
        }
        r
    }

    fn signal(&mut self, args: &[u8], plat: &mut dyn NvPlatform) -> u32 {
        let Some(v) = get_u32(args, 0) else {
            return result::INVALID_SIZE;
        };
        let Some(Some(s)) = self.slots.get_mut((v & 0xFFFF) as usize) else {
            return result::BAD_VALUE;
        };
        s.state = SlotState::Cancelled;
        plat.clear_event(s.pair.writable);
        result::SUCCESS
    }

    /// A free slot for EVENT_WAIT (registers one when needed; Ryujinx `GetFreeEventLocked`).
    fn free_slot(&mut self, plat: &mut dyn NvPlatform) -> Option<u32> {
        let ready =
            |s: &Option<Slot>| s.is_some_and(|s| !matches!(s.state, SlotState::Waiting { .. }));
        if let Some(i) = self.slots.iter().position(ready) {
            return Some(i as u32);
        }
        let empty = self.slots.iter().position(|s| s.is_none())? as u32;
        (self.register(empty, plat) == result::SUCCESS).then_some(empty)
    }

    fn event_wait(
        &mut self,
        args: &mut [u8],
        sp: &Syncpoints,
        plat: &mut dyn NvPlatform,
        log: &mut LogOnce,
        is_async: bool,
    ) -> u32 {
        let (Some(id), Some(thresh), Some(timeout), Some(value)) = (
            get_u32(args, 0),
            get_u32(args, 4),
            get_u32(args, 8),
            get_u32(args, 0xC),
        ) else {
            return result::INVALID_SIZE;
        };
        let Some(current) = sp.read(id) else {
            return result::BAD_VALUE;
        };
        if reached(current, thresh) {
            put_u32(args, 0xC, current);
            return result::SUCCESS;
        }
        if timeout == 0 {
            return result::TIMEOUT;
        }
        let slot = if is_async {
            value
        } else {
            match self.free_slot(plat) {
                Some(s) => s,
                None => return result::BAD_VALUE,
            }
        };
        let Some(Some(s)) = self.slots.get_mut(slot as usize) else {
            return result::BAD_VALUE;
        };
        if matches!(s.state, SlotState::Waiting { .. }) {
            return result::BAD_VALUE;
        }
        plat.clear_event(s.pair.writable);
        s.state = SlotState::Waiting { id, thresh };
        if timeout == TIMEOUT_INFINITE {
            // Nothing runs later in this model: wake the game now instead of never.
            plat.signal_event(s.pair.writable);
            s.state = SlotState::Signaled;
            if plat.trace() || log.first(once::WAIT_TIMEOUT, u64::from(id) << 32 | 1) {
                plat.log(format_args!(
                    "nvdrv: event wait for syncpoint {id} >= {thresh} (now {current}) without timeout is not reached; signalled at once"
                ));
            }
        } else if plat.trace() || log.first(once::WAIT_TIMEOUT, u64::from(id) << 32 | 2) {
            plat.log(format_args!(
                "nvdrv: event wait for syncpoint {id} >= {thresh} (now {current}, timeout {timeout} ms) is not reached; slot {slot} waits"
            ));
        }
        let answer = if is_async {
            (id << 4) | slot
        } else {
            0x1000_0000 | ((id & 0xFFF) << 16) | slot
        };
        put_u32(args, 0xC, answer);
        result::TIMEOUT
    }
}

fn close_pair(pair: EventPair, plat: &mut dyn NvPlatform) {
    plat.close_handle(pair.writable);
    if pair.readable != pair.writable {
        plat.close_handle(pair.readable);
    }
}

fn read_syncpt(args: &mut [u8], sp: &Syncpoints, max: bool) -> u32 {
    let Some(id) = get_u32(args, 0) else {
        return result::INVALID_SIZE;
    };
    let value = if max { sp.read_max(id) } else { sp.read(id) };
    match value {
        Some(v) if put_u32(args, 4, v) => result::SUCCESS,
        Some(_) => result::INVALID_SIZE,
        None => result::BAD_VALUE,
    }
}

fn sync_wait(
    args: &mut [u8],
    sp: &Syncpoints,
    plat: &mut dyn NvPlatform,
    log: &mut LogOnce,
    ex: bool,
) -> u32 {
    let (Some(id), Some(thresh), Some(timeout)) =
        (get_u32(args, 0), get_u32(args, 4), get_u32(args, 8))
    else {
        return result::INVALID_SIZE;
    };
    let Some(current) = sp.read(id) else {
        return result::BAD_VALUE;
    };
    if ex && !put_u32(args, 0xC, current) {
        return result::INVALID_SIZE;
    }
    if reached(current, thresh) {
        return result::SUCCESS;
    }
    if timeout != 0 && (plat.trace() || log.first(once::WAIT_TIMEOUT, u64::from(id) << 32 | 3)) {
        plat.log(format_args!(
            "nvdrv: syncpoint wait {id} >= {thresh} (now {current}, timeout {timeout} ms) is not reached; TIMEOUT"
        ));
    }
    result::TIMEOUT
}

fn get_config(args: &[u8], plat: &mut dyn NvPlatform, log: &mut LogOnce) -> u32 {
    let field = |off: usize| {
        let b = args.get(off..off + 0x41).unwrap_or(&[]);
        let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
        b.get(..end).unwrap_or(&[])
    };
    let (domain, param) = (field(0), field(0x41));
    let key = hash_bytes(domain) ^ hash_bytes(param).rotate_left(17);
    if plat.trace() || log.first(once::MISC, key) {
        let d = core::str::from_utf8(domain).unwrap_or("?");
        let p = core::str::from_utf8(param).unwrap_or("?");
        plat.log(format_args!(
            "nvdrv: GET_CONFIG {d}!{p}: not available (production mode)"
        ));
    }
    // Ryujinx: the driver answers NotAvailableInProduction, which the ioctl turns into InvalidInput.
    result::BAD_VALUE
}

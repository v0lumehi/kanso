//! Kernel events made by the loader instead of the kernel.
//!
//! On a Switch 2 the process that Kanso runs in may not call `svcCreateEvent`: the kernel ends the process
//! at the call, without an exception and without a crash report (measured 2026-12-08 with Super Mario Galaxy,
//! run mario18: a single `svcCreateEvent` on a game thread at the start of the game). A Switch 1 game, and the
//! emulated `nvdrv` service, make events all the time. This table stands in for them.
//!
//! The model follows the kernel:
//! - An event has a signalled state. Signal sets it, clear and reset take it back. Nothing clears it on its own
//!   (an auto-clear event is a thing of the user library, not of the kernel).
//! - An event has handles: the writable end from create, the readable end from create, and copies of either end
//!   (a handle in an IPC answer is a new handle for the receiver). Each handle is closed on its own; the event
//!   is gone when its last handle is closed.
//! - `svcSignalEvent` takes the writable end. `svcClearEvent` takes either end. `svcResetSignal` takes the
//!   readable end and fails with `InvalidState` when the event is not signalled.
//!
//! The table has no lock and does not allocate: the loader holds it in its own lock. The handle values come
//! from the loader (stood-in handles, `0x4xxx_xxxx`), so they never collide with the kernel's handles.

/// Most events at one time.
pub const MAX_EVENTS: usize = 256;
/// Most handles of events at one time.
pub const MAX_EVENT_HANDLES: usize = 512;

/// `svc::ResultInvalidHandle`.
pub const RESULT_INVALID_HANDLE: u32 = 0xE401;
/// `svc::ResultInvalidState`: `svcResetSignal` of an event that is not signalled.
pub const RESULT_INVALID_STATE: u32 = 0xFA01;
/// `svc::ResultOutOfResource`: the table is full.
pub const RESULT_OUT_OF_RESOURCE: u32 = 0xCE01;

/// Which end of the event a handle is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Writable,
    Readable,
}

#[derive(Clone, Copy)]
struct Event {
    in_use: bool,
    signalled: bool,
    handles: u32,
}

#[derive(Clone, Copy)]
struct HandleSlot {
    handle: u32,
    event: u16,
    end: End,
}

/// The events of the process and their handles.
pub struct EventTable {
    events: [Event; MAX_EVENTS],
    handles: [Option<HandleSlot>; MAX_EVENT_HANDLES],
}

impl Default for EventTable {
    fn default() -> Self {
        Self::new()
    }
}

impl EventTable {
    pub const fn new() -> Self {
        Self {
            events: [Event { in_use: false, signalled: false, handles: 0 }; MAX_EVENTS],
            handles: [None; MAX_EVENT_HANDLES],
        }
    }

    fn slot_of(&self, handle: u32) -> Option<usize> {
        if handle == 0 {
            return None;
        }
        self.handles.iter().position(|s| matches!(s, Some(s) if s.handle == handle))
    }

    fn get(&self, handle: u32) -> Option<HandleSlot> {
        self.slot_of(handle).and_then(|i| self.handles[i])
    }

    fn free_handle_slots(&self) -> usize {
        self.handles.iter().filter(|s| s.is_none()).count()
    }

    fn put_handle(&mut self, slot: HandleSlot) -> bool {
        let Some(i) = self.handles.iter().position(Option::is_none) else {
            return false;
        };
        self.handles[i] = Some(slot);
        if let Some(e) = self.events.get_mut(usize::from(slot.event)) {
            e.handles += 1;
        }
        true
    }

    /// `true` when `handle` is a handle of an event of this table.
    pub fn is_event(&self, handle: u32) -> bool {
        self.slot_of(handle).is_some()
    }

    /// The end that `handle` is, `None` for a handle that is not of this table.
    pub fn end_of(&self, handle: u32) -> Option<End> {
        self.get(handle).map(|s| s.end)
    }

    /// Makes an event, not signalled, with the handles `writable` and `readable` (two new values that are not in
    /// the table). The result of the call for the game: 0, or [`RESULT_OUT_OF_RESOURCE`] when the table is full,
    /// or [`RESULT_INVALID_HANDLE`] when a value is 0, equal or already in use.
    pub fn create(&mut self, writable: u32, readable: u32) -> u32 {
        if writable == 0 || readable == 0 || writable == readable || self.is_event(writable) || self.is_event(readable)
        {
            return RESULT_INVALID_HANDLE;
        }
        if self.free_handle_slots() < 2 {
            return RESULT_OUT_OF_RESOURCE;
        }
        let Some(e) = self.events.iter().position(|e| !e.in_use) else {
            return RESULT_OUT_OF_RESOURCE;
        };
        self.events[e] = Event { in_use: true, signalled: false, handles: 0 };
        let event = e as u16;
        // Two free slots were checked above, so both go in.
        self.put_handle(HandleSlot { handle: writable, event, end: End::Writable });
        self.put_handle(HandleSlot { handle: readable, event, end: End::Readable });
        0
    }

    /// A new handle `copy` for the same end of the same event as `handle` (what the kernel gives the receiver of
    /// a copied handle). 0, or an error as [`EventTable::create`].
    pub fn duplicate(&mut self, handle: u32, copy: u32) -> u32 {
        let Some(s) = self.get(handle) else {
            return RESULT_INVALID_HANDLE;
        };
        if copy == 0 || self.is_event(copy) {
            return RESULT_INVALID_HANDLE;
        }
        if self.put_handle(HandleSlot { handle: copy, ..s }) {
            0
        } else {
            RESULT_OUT_OF_RESOURCE
        }
    }

    /// `svcSignalEvent`: the writable end only.
    pub fn signal(&mut self, writable: u32) -> u32 {
        match self.get(writable) {
            Some(s) if s.end == End::Writable => {
                if let Some(e) = self.events.get_mut(usize::from(s.event)) {
                    e.signalled = true;
                }
                0
            }
            _ => RESULT_INVALID_HANDLE,
        }
    }

    /// `svcClearEvent`: either end.
    pub fn clear(&mut self, handle: u32) -> u32 {
        match self.get(handle) {
            Some(s) => {
                if let Some(e) = self.events.get_mut(usize::from(s.event)) {
                    e.signalled = false;
                }
                0
            }
            None => RESULT_INVALID_HANDLE,
        }
    }

    /// `svcResetSignal`: the readable end; [`RESULT_INVALID_STATE`] when the event is not signalled.
    pub fn reset_signal(&mut self, readable: u32) -> u32 {
        match self.get(readable) {
            Some(s) if s.end == End::Readable => match self.events.get_mut(usize::from(s.event)) {
                Some(e) if e.signalled => {
                    e.signalled = false;
                    0
                }
                _ => RESULT_INVALID_STATE,
            },
            _ => RESULT_INVALID_HANDLE,
        }
    }

    /// `Some(signalled)` for a readable handle of the table; `None` for any other handle. A wait can only wait
    /// on the readable end.
    pub fn readable_signalled(&self, handle: u32) -> Option<bool> {
        let s = self.get(handle)?;
        if s.end != End::Readable {
            return None;
        }
        self.events.get(usize::from(s.event)).map(|e| e.signalled)
    }

    /// `svcCloseHandle` of a handle of the table. `true` when it was one; the event goes with its last handle.
    pub fn close(&mut self, handle: u32) -> bool {
        let Some(i) = self.slot_of(handle) else {
            return false;
        };
        let Some(s) = self.handles[i].take() else {
            return false;
        };
        if let Some(e) = self.events.get_mut(usize::from(s.event)) {
            e.handles = e.handles.saturating_sub(1);
            if e.handles == 0 {
                *e = Event { in_use: false, signalled: false, handles: 0 };
            }
        }
        true
    }

    /// Events in use (for the log).
    pub fn live_events(&self) -> usize {
        self.events.iter().filter(|e| e.in_use).count()
    }
}

/// What a wait on a list of handles does when some of them are events of the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitStep {
    /// A readable event of the list is signalled: the wait ends with this index.
    Signalled(usize),
    /// No event is signalled yet: wait on the kernel handles (or sleep when there are none) for a slice, then
    /// look again.
    Again,
}

/// The first index of `handles` that is a signalled readable event of `table`.
pub fn wait_step(table: &EventTable, handles: &[u32]) -> WaitStep {
    match handles.iter().position(|&h| table.readable_signalled(h) == Some(true)) {
        Some(i) => WaitStep::Signalled(i),
        None => WaitStep::Again,
    }
}

/// The length of one slice of a wait that has events of the table in its list, in nanoseconds: the time from a
/// signal to the end of the wait is at most this long. `remaining` is the time left of the wait
/// (`u64::MAX`: no end).
pub const fn wait_slice_ns(remaining: u64) -> u64 {
    const SLICE: u64 = 250_000;
    if remaining < SLICE {
        remaining
    } else {
        SLICE
    }
}

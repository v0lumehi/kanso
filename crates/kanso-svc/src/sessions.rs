//! Pure-Rust IPC session handle registry and domain object ID tracking.
//!
//! Matches `g_sessions` / `kanso_svc_session_*` in `kanso_svc_ipc.c` with
//! explicit bounds and overflow checks.

use alloc::vec::Vec;
use core::fmt;

/// Maximum number of tracked session handles (`MAX_SESSIONS` in `kanso_svc_internal.h`).
pub const MAX_SESSIONS: usize = 1024;

/// Maximum number of tracked domain objects per session.
pub const MAX_DOMAIN_OBJECTS: usize = 256;

/// Root domain object ID for `appletOE` / converted domains.
pub const APPLET_ROOT_OBJ: u32 = 1;

/// High-level classification of a Horizon IPC service session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceKind {
    Sm,
    Applet,
    Fsp,
    Hid,
    Aud,
    Nv,
    Vi,
    DispDrv,
    Gsv,
    Ldr,
    Lm,
    Apm,
    Set,
    Time,
    Pl,
    Nifm,
    Pctl,
    Bcat,
    Friend,
    Prepo,
    Bsd,
    Sfdnsres,
    Nsd,
    StoodIn,
    Other,
}

impl ServiceKind {
    /// Classifies a session or service name into a [`ServiceKind`].
    pub fn from_name(name: &str) -> Self {
        if name.starts_with('~') {
            return ServiceKind::StoodIn;
        }
        let table: [(&str, ServiceKind); 23] = [
            ("sm:", ServiceKind::Sm),
            ("app", ServiceKind::Applet),
            ("fsp", ServiceKind::Fsp),
            ("hid", ServiceKind::Hid),
            ("aud", ServiceKind::Aud),
            ("nv", ServiceKind::Nv),
            ("vi", ServiceKind::Vi),
            ("dispdrv", ServiceKind::DispDrv),
            ("gsv", ServiceKind::Gsv),
            ("ldr", ServiceKind::Ldr),
            ("lm", ServiceKind::Lm),
            ("apm", ServiceKind::Apm),
            ("set", ServiceKind::Set),
            ("time", ServiceKind::Time),
            ("pl:", ServiceKind::Pl),
            ("nifm", ServiceKind::Nifm),
            ("pctl", ServiceKind::Pctl),
            ("bcat", ServiceKind::Bcat),
            ("friend", ServiceKind::Friend),
            ("prepo", ServiceKind::Prepo),
            ("bsd", ServiceKind::Bsd),
            ("sfdnsres", ServiceKind::Sfdnsres),
            ("nsd", ServiceKind::Nsd),
        ];
        for (prefix, kind) in table {
            if name.starts_with(prefix) {
                return kind;
            }
        }
        ServiceKind::Other
    }

    /// Returns `true` if sessions of this kind are pinned against LRU/cursor eviction.
    pub const fn is_pinned(self) -> bool {
        matches!(
            self,
            ServiceKind::Sm
                | ServiceKind::Applet
                | ServiceKind::Fsp
                | ServiceKind::Ldr
                | ServiceKind::Gsv
                | ServiceKind::Vi
                | ServiceKind::StoodIn
        )
    }
}

/// Errors returned by [`SessionRegistry`] and [`DomainObjectTable`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionError {
    InvalidHandle,
    RegistryFull,
    SessionNotFound,
    DomainDisabled,
    ObjectNotFound,
    TooManyObjects,
    InvalidObjectId,
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionError::InvalidHandle => f.write_str("session handle 0 is invalid"),
            SessionError::RegistryFull => f.write_str("all session slots are pinned"),
            SessionError::SessionNotFound => f.write_str("session handle is not registered"),
            SessionError::DomainDisabled => f.write_str("session is not converted to a domain"),
            SessionError::ObjectNotFound => f.write_str("domain object ID not found"),
            SessionError::TooManyObjects => f.write_str("domain object limit reached"),
            SessionError::InvalidObjectId => f.write_str("domain object ID 0 is invalid"),
        }
    }
}

/// Pure-Rust domain object ID tracker for a single session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DomainObjectTable {
    enabled: bool,
    objects: Vec<u32>,
}

impl DomainObjectTable {
    /// Creates a disabled domain table.
    pub const fn new() -> Self {
        Self {
            enabled: false,
            objects: Vec::new(),
        }
    }

    /// Returns whether this session has been converted to a domain.
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Enables domain mode and inserts `root_id` (usually `1`).
    pub fn enable(&mut self, root_id: u32) -> Result<(), SessionError> {
        if root_id == 0 {
            return Err(SessionError::InvalidObjectId);
        }
        if !self.enabled {
            self.enabled = true;
            self.objects.clear();
            self.objects.push(root_id);
        }
        Ok(())
    }

    /// Registers an object ID in this domain (idempotent if already present).
    pub fn insert(&mut self, object_id: u32) -> Result<(), SessionError> {
        if !self.enabled {
            return Err(SessionError::DomainDisabled);
        }
        if object_id == 0 {
            return Err(SessionError::InvalidObjectId);
        }
        if self.objects.contains(&object_id) {
            return Ok(());
        }
        if self.objects.len() >= MAX_DOMAIN_OBJECTS {
            return Err(SessionError::TooManyObjects);
        }
        self.objects.push(object_id);
        Ok(())
    }

    /// Returns `true` if `object_id` is active in this domain.
    pub fn contains(&self, object_id: u32) -> bool {
        self.enabled && object_id != 0 && self.objects.contains(&object_id)
    }

    /// Removes `object_id` from this domain.
    pub fn remove(&mut self, object_id: u32) -> Result<(), SessionError> {
        if !self.enabled {
            return Err(SessionError::DomainDisabled);
        }
        let Some(pos) = self.objects.iter().position(|&id| id == object_id) else {
            return Err(SessionError::ObjectNotFound);
        };
        self.objects.swap_remove(pos);
        Ok(())
    }

    /// Returns the number of active domain objects.
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    /// Returns `true` if no domain objects are active.
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }
}

/// Per-handle session metadata stored in [`SessionRegistry`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionMeta {
    pub handle: u32,
    name: [u8; 28],
    name_len: u8,
    pub kind: ServiceKind,
    pub parent_cmd: Option<u32>,
    pub domain: DomainObjectTable,
}

impl SessionMeta {
    /// Returns the formatted session tag (e.g. `"sm:"`, `"fsp-srv.0"`, `"~nAsfdnsres"`).
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..usize::from(self.name_len)]).unwrap_or("?")
    }

    /// Returns `true` if this session is pinned against cursor eviction.
    pub fn is_pinned(&self) -> bool {
        self.kind.is_pinned()
    }

    /// Returns `true` if this session represents a stood-in virtual handle.
    pub fn is_stood(&self) -> bool {
        self.kind == ServiceKind::StoodIn
    }
}

/// Bounded registry of active IPC session handles (`MAX_SESSIONS` capacity).
#[derive(Clone, Debug)]
pub struct SessionRegistry {
    slots: Vec<Option<SessionMeta>>,
    cursor: usize,
    active_count: usize,
}

impl Default for SessionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionRegistry {
    /// Creates an empty session registry with `MAX_SESSIONS` capacity.
    pub fn new() -> Self {
        let mut slots = Vec::with_capacity(MAX_SESSIONS);
        slots.resize_with(MAX_SESSIONS, || None);
        Self {
            slots,
            cursor: 0,
            active_count: 0,
        }
    }

    /// Clears all tracked sessions and resets the eviction cursor.
    pub fn clear(&mut self) {
        self.slots.fill(None);
        self.cursor = 0;
        self.active_count = 0;
    }

    /// Returns the number of active sessions.
    pub const fn len(&self) -> usize {
        self.active_count
    }

    /// Returns `true` when no sessions are registered.
    pub const fn is_empty(&self) -> bool {
        self.active_count == 0
    }

    /// Formats `a + b + ".<cmd>"` into a 28-byte buffer matching `kanso_svc_session_set`.
    pub(crate) fn format_tag(a: &str, b: Option<&str>, cmd: Option<u32>) -> ([u8; 28], u8) {
        let mut buf = [0u8; 28];
        let mut len = 0usize;
        for byte in a.bytes().chain(b.into_iter().flat_map(str::bytes)) {
            if len >= 20 {
                break;
            }
            buf[len] = byte;
            len += 1;
        }
        if let Some(c) = cmd {
            if len + 4 < buf.len() {
                buf[len] = b'.';
                len += 1;
                if c >= 100 {
                    buf[len] = b'0' + ((c / 100) % 10) as u8;
                    len += 1;
                }
                if c >= 10 {
                    buf[len] = b'0' + ((c / 10) % 10) as u8;
                    len += 1;
                }
                buf[len] = b'0' + (c % 10) as u8;
                len += 1;
            }
        }
        (buf, len as u8)
    }

    /// Registers or updates metadata for `handle`, evicting an unpinned slot if full.
    pub fn register(
        &mut self,
        handle: u32,
        prefix: &str,
        suffix: Option<&str>,
        cmd: Option<u32>,
    ) -> Result<(), SessionError> {
        if handle == 0 {
            return Err(SessionError::InvalidHandle);
        }

        let (name_buf, name_len) = Self::format_tag(prefix, suffix, cmd);
        let name_str = core::str::from_utf8(&name_buf[..usize::from(name_len)]).unwrap_or("");
        let kind = ServiceKind::from_name(name_str);

        if let Some(existing) = self
            .slots
            .iter()
            .position(|s| s.as_ref().is_some_and(|meta| meta.handle == handle))
        {
            if let Some(meta) = &mut self.slots[existing] {
                meta.name = name_buf;
                meta.name_len = name_len;
                meta.kind = kind;
                meta.parent_cmd = cmd;
            }
            return Ok(());
        }

        let slot = if let Some(free) = self.slots.iter().position(Option::is_none) {
            self.active_count += 1;
            free
        } else {
            let mut evicted = None;
            for _ in 0..MAX_SESSIONS {
                let idx = self.cursor % MAX_SESSIONS;
                self.cursor = self.cursor.wrapping_add(1);
                if self.slots[idx]
                    .as_ref()
                    .is_some_and(|meta| !meta.is_pinned())
                {
                    evicted = Some(idx);
                    break;
                }
            }
            evicted.ok_or(SessionError::RegistryFull)?
        };

        self.slots[slot] = Some(SessionMeta {
            handle,
            name: name_buf,
            name_len,
            kind,
            parent_cmd: cmd,
            domain: DomainObjectTable::new(),
        });
        Ok(())
    }

    /// Removes `handle` from the registry, returning `true` if it existed.
    pub fn forget(&mut self, handle: u32) -> bool {
        if handle == 0 {
            return false;
        }
        let mut removed = false;
        for slot in &mut self.slots {
            if slot.as_ref().is_some_and(|m| m.handle == handle) {
                *slot = None;
                self.active_count = self.active_count.saturating_sub(1);
                removed = true;
            }
        }
        removed
    }

    /// Looks up immutable metadata for `handle`.
    pub fn get(&self, handle: u32) -> Option<&SessionMeta> {
        if handle == 0 {
            return None;
        }
        self.slots
            .iter()
            .flatten()
            .find(|meta| meta.handle == handle)
    }

    /// Looks up mutable metadata for `handle`.
    pub fn get_mut(&mut self, handle: u32) -> Option<&mut SessionMeta> {
        if handle == 0 {
            return None;
        }
        self.slots
            .iter_mut()
            .flatten()
            .find(|meta| meta.handle == handle)
    }

    /// Returns the registered name for `handle`, or `"?"` if unknown.
    pub fn name_of(&self, handle: u32) -> &str {
        self.get(handle).map_or("?", SessionMeta::name)
    }

    /// Converts `handle` to a domain session with `root_obj_id`.
    pub fn enable_domain(&mut self, handle: u32, root_obj_id: u32) -> Result<(), SessionError> {
        let meta = self.get_mut(handle).ok_or(SessionError::SessionNotFound)?;
        meta.domain.enable(root_obj_id)
    }

    /// Tracks a newly returned domain object ID on `handle`.
    pub fn add_domain_object(&mut self, handle: u32, object_id: u32) -> Result<(), SessionError> {
        let meta = self.get_mut(handle).ok_or(SessionError::SessionNotFound)?;
        meta.domain.insert(object_id)
    }

    /// Closes/removes `object_id` from `handle`'s domain table.
    pub fn remove_domain_object(
        &mut self,
        handle: u32,
        object_id: u32,
    ) -> Result<(), SessionError> {
        let meta = self.get_mut(handle).ok_or(SessionError::SessionNotFound)?;
        meta.domain.remove(object_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_formats_and_forgets_sessions() {
        let mut reg = SessionRegistry::new();
        assert_eq!(
            reg.register(0, "sm:", None, None),
            Err(SessionError::InvalidHandle)
        );
        reg.register(0x10, "sm:", None, None).unwrap();
        reg.register(0x20, "fsp-srv", None, Some(25)).unwrap();
        reg.register(0x30, "~nA", Some("nifm:u"), None).unwrap();

        assert_eq!(reg.len(), 3);
        assert_eq!(reg.name_of(0x10), "sm:");
        assert_eq!(reg.name_of(0x20), "fsp-srv.25");
        assert_eq!(reg.name_of(0x30), "~nAnifm:u");
        assert_eq!(reg.name_of(0x99), "?");

        assert!(reg.get(0x10).unwrap().is_pinned());
        assert!(reg.get(0x30).unwrap().is_stood());
        assert!(reg.forget(0x20));
        assert!(!reg.forget(0x20));
        assert_eq!(reg.len(), 2);
    }

    #[test]
    fn evicts_unpinned_slots_and_preserves_pinned_when_full() {
        let mut reg = SessionRegistry::new();
        reg.register(1, "sm:", None, None).unwrap();
        for i in 2..=(MAX_SESSIONS as u32) {
            reg.register(i, "other", None, None).unwrap();
        }
        assert_eq!(reg.len(), MAX_SESSIONS);

        // Next registration must skip pinned slot 0 ("sm:") and evict slot 1 (handle 2).
        reg.register(5000, "extra", None, None).unwrap();
        assert_eq!(reg.name_of(1), "sm:");
        assert_eq!(reg.name_of(2), "?");
        assert_eq!(reg.name_of(5000), "extra");
    }

    #[test]
    fn rejects_registration_when_all_slots_are_pinned() {
        let mut reg = SessionRegistry::new();
        for i in 1..=(MAX_SESSIONS as u32) {
            reg.register(i, "fsp", None, None).unwrap();
        }
        assert_eq!(
            reg.register(9999, "nifm:u", None, None),
            Err(SessionError::RegistryFull)
        );
    }

    #[test]
    fn tracks_domain_objects_with_bounds() {
        let mut reg = SessionRegistry::new();
        reg.register(0x40, "appletOE", None, None).unwrap();
        assert_eq!(
            reg.add_domain_object(0x40, 2),
            Err(SessionError::DomainDisabled)
        );

        reg.enable_domain(0x40, APPLET_ROOT_OBJ).unwrap();
        assert!(reg.get(0x40).unwrap().domain.contains(APPLET_ROOT_OBJ));
        reg.add_domain_object(0x40, 0x200).unwrap();
        assert!(reg.get(0x40).unwrap().domain.contains(0x200));

        reg.remove_domain_object(0x40, 0x200).unwrap();
        assert!(!reg.get(0x40).unwrap().domain.contains(0x200));
        assert_eq!(
            reg.remove_domain_object(0x40, 0x200),
            Err(SessionError::ObjectNotFound)
        );
    }
}

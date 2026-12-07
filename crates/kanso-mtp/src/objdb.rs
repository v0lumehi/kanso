//! Pure-Rust MTP object handle database (parent-child tree + `(parent, name)` hash index).

use alloc::string::String;
use alloc::vec::Vec;

/// Internal handle representing the storage root (never exposed directly to MTP).
pub const OBJ_ROOT: u32 = 0;
/// Sentinel handle indicating an invalid or missing object.
pub const OBJ_INVALID: u32 = 0xFFFF_FFFF;
/// Maximum formatted filesystem path length in bytes (including NUL in C).
pub const OBJ_PATH_MAX: usize = 1024;
/// Maximum number of allocated handle slots before refusing new entries.
pub const MAX_HANDLES: u32 = 0xFFFF_FFF0;

const INITIAL_BUCKETS: usize = 1024;
const MAX_PATH_DEPTH: usize = 128;
const MAX_ANCESTOR_DEPTH: usize = 256;
const ROOT_DENY_LIST: &[&str] = &["Nintendo", "atmosphere", "bootloader", "emuMMC"];

/// Converts an MTP wire parent handle (`0` or `0xFFFFFFFF` -> root) to an internal handle.
#[inline]
pub const fn parent_from_mtp(mtp_parent: u32) -> u32 {
    if mtp_parent == 0 || mtp_parent == OBJ_INVALID {
        OBJ_ROOT
    } else {
        mtp_parent
    }
}

/// Converts an internal handle to its MTP wire `ParentObject` value.
#[inline]
pub const fn parent_to_mtp(internal: u32) -> u32 {
    if internal == OBJ_ROOT {
        0
    } else {
        internal
    }
}

/// Returns `true` if `name` is permitted under `parent` on the Switch SD card.
pub fn allowed_name(parent: u32, name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some(&last) = bytes.last() else {
        return false;
    };
    if last == b'.' || last == b' ' {
        return false;
    }
    if bytes
        .iter()
        .any(|&b| b < 0x20 || b == b'/' || b == b'\\' || b == b':')
    {
        return false;
    }
    if bytes
        .get(..8)
        .is_some_and(|pfx| pfx.eq_ignore_ascii_case(b".ns2usb-"))
    {
        return false;
    }
    if parent == OBJ_ROOT
        && ROOT_DENY_LIST
            .iter()
            .any(|denied| name.eq_ignore_ascii_case(denied))
    {
        return false;
    }
    true
}

/// Sanitizes a host-supplied filename into a FAT/exFAT-safe single path component.
pub fn sanitize_name(name: &str) -> Option<String> {
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        let mapped = match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        };
        out.push(mapped);
    }
    while out.ends_with('.') || out.ends_with(' ') {
        out.pop();
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn name_hash(parent: u32, name: &str) -> u32 {
    let mut h = 2_166_136_261u32 ^ parent.wrapping_mul(0x9E37_79B1);
    for &b in name.as_bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16_777_619);
    }
    h
}

/// Single entry slot in the append-only [`ObjectDb`] handle table.
#[derive(Clone, Debug)]
pub struct ObjEntry {
    name: Option<String>,
    parent: u32,
    first_child: u32,
    next_sibling: u32,
    hash_next: u32,
    hash: u32,
    is_dir: bool,
    seen: bool,
}

impl ObjEntry {
    const fn root() -> Self {
        Self {
            name: None,
            parent: OBJ_ROOT,
            first_child: OBJ_INVALID,
            next_sibling: OBJ_INVALID,
            hash_next: OBJ_INVALID,
            hash: 0,
            is_dir: true,
            seen: false,
        }
    }

    pub fn name(&self) -> Option<&str> { self.name.as_deref() }
    pub const fn parent(&self) -> u32 { self.parent }
    pub const fn is_dir(&self) -> bool { self.is_dir }
}

/// Session-stable MTP object handle database.
///
/// Handles are allocated sequentially from an append-only vector and are never
/// reused within a session, preventing stale host caches from hitting new files.
#[derive(Clone, Debug)]
pub struct ObjectDb {
    slots: Vec<ObjEntry>,
    buckets: Vec<u32>,
    live: u32,
    root_path: String,
}

impl ObjectDb {
    /// Creates a new database rooted at `root_path` (trailing `/` stripped).
    pub fn new(root_path: &str) -> Self {
        let trimmed = root_path.trim_end_matches('/');
        let mut db = Self {
            slots: Vec::with_capacity(INITIAL_BUCKETS),
            buckets: alloc::vec![OBJ_INVALID; INITIAL_BUCKETS],
            live: 0,
            root_path: String::from(trimmed),
        };
        db.slots.push(ObjEntry::root());
        db
    }

    /// Drops all object handles (e.g. on session reset), keeping `root_path`.
    pub fn reset(&mut self) {
        self.slots.clear();
        self.slots.reserve(INITIAL_BUCKETS);
        self.slots.push(ObjEntry::root());
        self.buckets.clear();
        self.buckets.resize(INITIAL_BUCKETS, OBJ_INVALID);
        self.live = 0;
    }

    pub fn root_path(&self) -> &str { self.root_path.as_str() }

    /// Returns the entry for `h` if live (including `OBJ_ROOT`), or `None`.
    pub fn get(&self, h: u32) -> Option<&ObjEntry> {
        let entry = self.slots.get(h as usize)?;
        if h == OBJ_ROOT || entry.name.is_some() { Some(entry) } else { None }
    }

    pub fn is_valid(&self, h: u32) -> bool { self.get(h).is_some() }

    /// Returns the number of live objects (excluding `OBJ_ROOT`).
    pub const fn count(&self) -> u32 { self.live }

    /// Looks up `(parent, name)` in O(1) average time.
    pub fn find(&self, parent: u32, name: &str) -> Option<u32> {
        let mask = self.buckets.len().checked_sub(1)?;
        let hh = name_hash(parent, name);
        let mut cur = *self.buckets.get((hh as usize) & mask)?;
        while cur != OBJ_INVALID {
            let entry = self.slots.get(cur as usize)?;
            if entry.hash == hh && entry.parent == parent && entry.name.as_deref() == Some(name) {
                return Some(cur);
            }
            cur = entry.hash_next;
        }
        None
    }

    fn rehash(&mut self, new_buckets: usize) {
        if !new_buckets.is_power_of_two() {
            return;
        }
        let mut next = alloc::vec![OBJ_INVALID; new_buckets];
        let mask = new_buckets - 1;
        for i in 1..self.slots.len() {
            let Some(entry) = self.slots.get_mut(i) else {
                continue;
            };
            if entry.name.is_none() {
                continue;
            }
            let bucket = (entry.hash as usize) & mask;
            entry.hash_next = next[bucket];
            next[bucket] = i as u32;
        }
        self.buckets = next;
    }

    fn hash_link(&mut self, h: u32) {
        let Some(mask) = self.buckets.len().checked_sub(1) else {
            return;
        };
        let Some(entry) = self.slots.get_mut(h as usize) else {
            return;
        };
        let Some(name) = entry.name.as_deref() else {
            return;
        };
        let hh = name_hash(entry.parent, name);
        entry.hash = hh;
        let bucket = (hh as usize) & mask;
        entry.hash_next = self.buckets[bucket];
        self.buckets[bucket] = h;
    }

    fn hash_unlink(&mut self, h: u32) {
        let Some(mask) = self.buckets.len().checked_sub(1) else {
            return;
        };
        let Some(entry) = self.slots.get(h as usize) else {
            return;
        };
        let bucket = (entry.hash as usize) & mask;
        let target_next = entry.hash_next;

        let Some(&head) = self.buckets.get(bucket) else {
            return;
        };
        if head == h {
            self.buckets[bucket] = target_next;
            return;
        }
        let mut prev = head;
        while prev != OBJ_INVALID {
            let Some(p_entry) = self.slots.get(prev as usize) else {
                return;
            };
            if p_entry.hash_next == h {
                if let Some(p_mut) = self.slots.get_mut(prev as usize) {
                    p_mut.hash_next = target_next;
                }
                return;
            }
            prev = p_entry.hash_next;
        }
    }

    fn child_link(&mut self, h: u32, parent: u32) {
        let Some(prev_first) = self.slots.get(parent as usize).map(|p| p.first_child) else {
            return;
        };
        if let Some(child) = self.slots.get_mut(h as usize) {
            child.parent = parent;
            child.next_sibling = prev_first;
        }
        if let Some(p) = self.slots.get_mut(parent as usize) {
            p.first_child = h;
        }
    }

    fn child_unlink(&mut self, h: u32) {
        let Some(entry) = self.slots.get(h as usize) else {
            return;
        };
        let parent = entry.parent;
        let next_sib = entry.next_sibling;

        let Some(head) = self.slots.get(parent as usize).map(|p| p.first_child) else {
            return;
        };
        if head == h {
            if let Some(p) = self.slots.get_mut(parent as usize) {
                p.first_child = next_sib;
            }
            return;
        }
        let mut prev = head;
        while prev != OBJ_INVALID {
            let Some(p_entry) = self.slots.get(prev as usize) else {
                return;
            };
            if p_entry.next_sibling == h {
                if let Some(p_mut) = self.slots.get_mut(prev as usize) {
                    p_mut.next_sibling = next_sib;
                }
                return;
            }
            prev = p_entry.next_sibling;
        }
    }

    /// Finds an existing `(parent, name)` or allocates a new handle.
    /// If the existing entry changed type (`is_dir`), removes the stale subtree and assigns a new handle.
    pub fn add(&mut self, parent: u32, name: &str, is_dir: bool) -> Option<u32> {
        if !allowed_name(parent, name) {
            return None;
        }
        if let Some(existing) = self.find(parent, name) {
            if self.slots.get(existing as usize).is_some_and(|e| e.is_dir == is_dir) {
                return Some(existing);
            }
            self.remove(existing);
        }
        let parent_entry = self.get(parent)?;
        if !parent_entry.is_dir || self.slots.len() >= MAX_HANDLES as usize {
            return None;
        }

        let h = self.slots.len() as u32;
        self.slots.push(ObjEntry {
            name: Some(String::from(name)),
            parent,
            first_child: OBJ_INVALID,
            next_sibling: OBJ_INVALID,
            hash_next: OBJ_INVALID,
            hash: 0,
            is_dir,
            seen: false,
        });
        self.child_link(h, parent);
        self.hash_link(h);
        self.live += 1;

        let nb = self.buckets.len();
        if (self.live as usize) > nb - (nb >> 2) {
            self.rehash(nb * 2);
        }
        Some(h)
    }

    /// Removes `h` and its entire subtree iteratively without recursion.
    pub fn remove(&mut self, h: u32) {
        if h == OBJ_ROOT || self.get(h).is_none() {
            return;
        }
        self.child_unlink(h);
        let mut cur = h;
        while let Some(first_child) = self.slots.get(cur as usize).map(|e| e.first_child) {
            if first_child != OBJ_INVALID {
                let next_sib = self
                    .slots
                    .get(first_child as usize)
                    .map_or(OBJ_INVALID, |c| c.next_sibling);
                if let Some(cur_entry) = self.slots.get_mut(cur as usize) {
                    cur_entry.first_child = next_sib;
                }
                if let Some(child_entry) = self.slots.get_mut(first_child as usize) {
                    child_entry.parent = cur;
                }
                cur = first_child;
                continue;
            }
            let up = self.slots.get(cur as usize).map_or(OBJ_ROOT, |e| e.parent);
            self.hash_unlink(cur);
            if let Some(cur_entry) = self.slots.get_mut(cur as usize) {
                cur_entry.name = None;
            }
            self.live = self.live.saturating_sub(1);
            if cur == h {
                break;
            }
            cur = up;
        }
    }

    /// Renames `h` to `new_name`, removing any clashing sibling with that name.
    pub fn rename(&mut self, h: u32, new_name: &str) -> bool {
        let Some(parent) = self.get(h).filter(|_| h != OBJ_ROOT).map(|e| e.parent) else {
            return false;
        };
        if !allowed_name(parent, new_name) {
            return false;
        }
        if let Some(clash) = self.find(parent, new_name) {
            if clash != h {
                self.remove(clash);
            }
        }
        self.hash_unlink(h);
        if let Some(entry) = self.slots.get_mut(h as usize) {
            entry.name = Some(String::from(new_name));
        }
        self.hash_link(h);
        true
    }

    /// Returns `true` if `h` equals `ancestor` or descends from it.
    pub fn is_within(&self, mut h: u32, ancestor: u32) -> bool {
        for _ in 0..MAX_ANCESTOR_DEPTH {
            if h == ancestor {
                return true;
            }
            if h == OBJ_ROOT {
                return false;
            }
            let Some(entry) = self.get(h) else {
                return false;
            };
            h = entry.parent;
        }
        false
    }

    /// Moves `h` under `new_parent`, failing on invalid handles or descendant cycles.
    pub fn move_obj(&mut self, h: u32, new_parent: u32) -> bool {
        if h == OBJ_ROOT {
            return false;
        }
        let Some(name) = self.get(h).and_then(|e| e.name.clone()) else {
            return false;
        };
        let Some(parent_entry) = self.get(new_parent) else {
            return false;
        };
        if !parent_entry.is_dir || self.is_within(new_parent, h) {
            return false;
        }
        if let Some(clash) = self.find(new_parent, &name) {
            if clash != h {
                self.remove(clash);
            }
        }
        self.hash_unlink(h);
        self.child_unlink(h);
        self.child_link(h, new_parent);
        self.hash_link(h);
        true
    }

    /// Builds the full filesystem path for `h`, enforcing `OBJ_PATH_MAX` and `allowed_name`.
    pub fn path(&self, mut h: u32) -> Option<String> {
        self.get(h)?;
        let mut chain = [0u32; MAX_PATH_DEPTH];
        let mut depth = 0usize;
        while h != OBJ_ROOT {
            if depth >= MAX_PATH_DEPTH {
                return None;
            }
            chain[depth] = h;
            depth += 1;
            h = self.slots.get(h as usize)?.parent;
        }
        if self.root_path.len() + 2 > OBJ_PATH_MAX {
            return None;
        }
        let mut out = String::with_capacity(self.root_path.len() + 64);
        out.push_str(&self.root_path);
        if depth == 0 {
            out.push('/');
            return Some(out);
        }
        for &node in chain[..depth].iter().rev() {
            let entry = self.slots.get(node as usize)?;
            let name = entry.name.as_deref()?;
            if !allowed_name(entry.parent, name) {
                return None;
            }
            if out.len() + 1 + name.len() + 1 > OBJ_PATH_MAX {
                return None;
            }
            out.push('/');
            out.push_str(name);
        }
        Some(out)
    }

    /// Formats the path of a prospective child `(parent, name)` without allocating a handle.
    pub fn child_path(&self, parent: u32, name: &str) -> Option<String> {
        if !allowed_name(parent, name) {
            return None;
        }
        let mut out = self.path(parent)?;
        if out.ends_with('/') {
            out.pop();
        }
        if out.len() + 1 + name.len() + 1 > OBJ_PATH_MAX {
            return None;
        }
        out.push('/');
        out.push_str(name);
        Some(out)
    }

    /// Returns all currently indexed child handles of `parent`.
    pub fn children(&self, parent: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let Some(mut cur) = self.get(parent).map(|p| p.first_child) else {
            return out;
        };
        while cur != OBJ_INVALID {
            out.push(cur);
            cur = self
                .slots
                .get(cur as usize)
                .map_or(OBJ_INVALID, |e| e.next_sibling);
        }
        out
    }

    /// Synchronizes `parent`'s children against a fresh directory listing `(name, is_dir)`:
    /// preserves existing handles, assigns handles to new entries, and removes vanished children.
    pub fn sync_dir<'a, I>(&mut self, parent: u32, entries: I) -> Option<Vec<u32>>
    where
        I: IntoIterator<Item = (&'a str, bool)>,
    {
        if !self.get(parent)?.is_dir {
            return None;
        }
        let mut cur = self.slots.get(parent as usize)?.first_child;
        while cur != OBJ_INVALID {
            let next = self
                .slots
                .get(cur as usize)
                .map_or(OBJ_INVALID, |e| e.next_sibling);
            if let Some(c) = self.slots.get_mut(cur as usize) {
                c.seen = false;
            }
            cur = next;
        }

        let mut live_children = Vec::new();
        for (name, is_dir) in entries {
            if name == "." || name == ".." {
                continue;
            }
            let Some(h) = self.add(parent, name, is_dir) else {
                continue;
            };
            if let Some(c) = self.slots.get_mut(h as usize) {
                c.seen = true;
            }
            live_children.push(h);
        }

        loop {
            let mut gone = OBJ_INVALID;
            let mut scan = self
                .slots
                .get(parent as usize)
                .map_or(OBJ_INVALID, |p| p.first_child);
            while scan != OBJ_INVALID {
                let Some(c) = self.slots.get(scan as usize) else {
                    break;
                };
                if !c.seen {
                    gone = scan;
                    break;
                }
                scan = c.next_sibling;
            }
            if gone == OBJ_INVALID {
                break;
            }
            self.remove(gone);
        }

        Some(live_children)
    }
}

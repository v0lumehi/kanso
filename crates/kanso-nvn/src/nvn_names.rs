//! The names of every function of the NVN API, one per line in `data/nvn_names.txt`.
//!
//! A game asks for NVN functions by name. This list is the full set of names that a game can ask for, so the loader
//! can give each name that Kanso does not implement its own entry point, and a test can tell which names are
//! covered. The text is part of the binary and nothing here allocates.

/// The file as it is: one name per line.
pub const NAMES_TEXT: &str = include_str!("../data/nvn_names.txt");

/// The number of names in the list.
pub const COUNT: usize = count_names(NAMES_TEXT);

/// Counts the non-empty lines of `text`. A `const fn`, so `COUNT` is known at compile time.
const fn count_names(text: &str) -> usize {
    let b = text.as_bytes();
    let mut n = 0;
    let mut in_line = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'\n' || c == b'\r' {
            in_line = false;
        } else if !in_line {
            in_line = true;
            n += 1;
        }
        i += 1;
    }
    n
}

/// Every name, in the order of the file.
pub fn names() -> impl Iterator<Item = &'static str> {
    NAMES_TEXT.lines().filter(|l| !l.is_empty())
}

/// The position of `name` in the list, or `None` when NVN has no function of that name.
pub fn index_of(name: &str) -> Option<usize> {
    names().position(|n| n == name)
}

/// The name at position `index`.
pub fn name_at(index: usize) -> Option<&'static str> {
    names().nth(index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::fill_state_procs;
    use core::ffi::CStr;
    use kanso_abi::OvkProcEntry;
    use std::collections::BTreeSet;

    #[test]
    fn list_has_the_expected_size_and_no_duplicates() {
        assert_eq!(COUNT, 743);
        assert_eq!(names().count(), COUNT);
        let set: BTreeSet<&str> = names().collect();
        assert_eq!(set.len(), COUNT, "the list has a duplicate name");
    }

    #[test]
    fn every_name_is_a_plain_nvn_identifier() {
        for n in names() {
            assert!(n.starts_with("nvn"), "{n}");
            assert!(n.bytes().all(|b| b.is_ascii_alphanumeric()), "{n}");
        }
    }

    #[test]
    fn lookup_by_index_and_name_agree() {
        assert_eq!(index_of("nvnDeviceInitialize"), Some(3));
        assert_eq!(name_at(3), Some("nvnDeviceInitialize"));
        assert_eq!(index_of("nvnNotAFunction"), None);
        assert_eq!(name_at(COUNT), None);
    }

    #[test]
    fn state_procs_are_all_in_the_list() {
        let mut buf = [OvkProcEntry {
            name: core::ptr::null(),
            fn_ptr: core::ptr::null_mut(),
        }; 128];
        let n = unsafe { fill_state_procs(&mut buf) };
        assert!(n > 0);
        for e in &buf[..n] {
            let s = unsafe { CStr::from_ptr(e.name) }.to_str().unwrap_or("");
            assert!(
                index_of(s).is_some(),
                "state proc {s} is not in the NVN list"
            );
        }
    }
}

//! What nxkit's title modules say about a game ([`crate::nxkit_titles`], generated).
//!
//! nxkit is a source of data here, not a dependency: `cargo run -p xtask -- gen-titles` reads its title modules at
//! one commit and writes the table. Kanso takes the identity of a game from it (name, graphics API, engine id), not
//! the contents of a title module: those describe nxkit's own kernel and Metal driver.

use kanso_abi::GraphicsApi;

use crate::nxkit_titles::NXKIT_TITLES;

/// One nxkit title module.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct NxkitTitle {
    pub title_id: u64,
    pub api: GraphicsApi,
    /// The id of the engine family the module names (`Title::engine` in nxkit), for example `unreal` or `unity`.
    pub engine: &'static str,
    pub name: &'static str,
}

impl NxkitTitle {
    pub const fn new(
        title_id: u64,
        api: GraphicsApi,
        engine: &'static str,
        name: &'static str,
    ) -> Self {
        Self {
            title_id,
            api,
            engine,
            name,
        }
    }
}

/// The nxkit title module of `title_id`.
pub const fn lookup(title_id: u64) -> Option<&'static NxkitTitle> {
    let (mut lo, mut hi) = (0usize, NXKIT_TITLES.len());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let tid = NXKIT_TITLES[mid].title_id;
        if tid == title_id {
            return Some(&NXKIT_TITLES[mid]);
        } else if tid < title_id {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_and_unique_and_every_row_is_found() {
        for w in NXKIT_TITLES.windows(2) {
            assert!(
                w[0].title_id < w[1].title_id,
                "{:016x} before {:016x}",
                w[0].title_id,
                w[1].title_id
            );
        }
        assert!(NXKIT_TITLES.len() > 300);
        for t in NXKIT_TITLES {
            assert_eq!(lookup(t.title_id), Some(t));
            assert!(
                !t.engine.is_empty() && !t.name.is_empty(),
                "{:016x}",
                t.title_id
            );
        }
        assert_eq!(lookup(0x0100_dead_beef_0000), None);
    }
}

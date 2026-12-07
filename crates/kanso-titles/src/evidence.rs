//! Why a value in a layer is believed.
//!
//! Every behaviour value a layer states is a [`Fact`]: the value and its [`Evidence`]. The loader reads only the
//! value. The evidence is for people: it shows in the loader's log and in a bug report whether a value was measured
//! or guessed.

/// Why a value is believed.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Evidence {
    /// A test in this workspace checks the value.
    Tested { test: &'static str },
    /// A record outside the workspace says so (a device log, a title module of nxkit at a commit), and the day it
    /// was read.
    Recorded {
        source: &'static str,
        read: &'static str,
    },
    /// Believed, not checked: why, and what would check it.
    Unverified { note: &'static str },
}

impl Evidence {
    /// A value from before evidence was recorded. Replace it with [`Evidence::Tested`] or [`Evidence::Recorded`]
    /// when a test or a device log backs the value.
    pub const CARRIED_OVER: Evidence = Evidence::Unverified {
        note: "set before evidence was recorded: no test or device log is named for it",
    };

    /// One word for a log line.
    pub const fn kind(&self) -> &'static str {
        match self {
            Evidence::Tested { .. } => "tested",
            Evidence::Recorded { .. } => "recorded",
            Evidence::Unverified { .. } => "unverified",
        }
    }
}

/// A value with its evidence.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Fact<T> {
    pub value: T,
    pub evidence: Evidence,
}

impl<T> Fact<T> {
    pub const fn new(value: T, evidence: Evidence) -> Self {
        Self { value, evidence }
    }

    /// A value nobody checked: `note` says why it is believed and what would check it.
    pub const fn unverified(value: T, note: &'static str) -> Self {
        Self {
            value,
            evidence: Evidence::Unverified { note },
        }
    }

    /// A value with [`Evidence::CARRIED_OVER`].
    pub const fn carried_over(value: T) -> Self {
        Self {
            value,
            evidence: Evidence::CARRIED_OVER,
        }
    }
}

//! The limit on open files that Postil and everything it starts inherit (docs/design.md,
//! "Agents").
//!
//! An app opened from the Finder or the Dock gets launchd's soft limit of 256 open files, where
//! a terminal's shell is usually given far more, and every agent, `git` and test run Postil
//! starts inherits it. 256 is too few for a build or a test suite: an agent running the page's
//! end-to-end tests in a thread failed every test after the 116th with "Too many open files"
//! (2026-12-09), and passed them all with the limit at 4096. So Postil raises its own soft limit
//! as it starts, as a terminal does, before it starts anything.
//!
//! One of the crate's three uses of `unsafe` (with `clone.rs` and `dictation.rs`'s `macos`
//! module): `getrlimit(2)` and `setrlimit(2)`, which no safe std API wraps.
#![cfg_attr(
    target_os = "macos",
    expect(
        unsafe_code,
        reason = "two FFI calls, getrlimit(2) and setrlimit(2); the owner allowed this module on \
                  2026-12-09"
    )
)]

use std::io;

/// The soft limit asked for: `OPEN_MAX` in `<sys/syslimits.h>`, the most macOS took before
/// `kern.maxfilesperproc` and what tools that raise the limit commonly ask for. A thread's test
/// suite needed more than 256 and passed with 4096.
const WANTED: u64 = 10_240;

/// The soft limit asked for when [`WANTED`] is refused: macOS refuses a soft limit above
/// `kern.maxfilesperproc` even under an unlimited hard one, and a Mac may set that lower. A
/// thread's test suite passed with this many.
const FALLBACK: u64 = 4_096;

/// The soft limits to try, in order, given the `soft` and `hard` limits now: [`WANTED`], then
/// [`FALLBACK`], each where the hard limit allows it, and only those above the soft limit, which
/// is never lowered. Empty when it is already as high.
fn raised(soft: u64, hard: u64) -> Vec<u64> {
    let mut tries: Vec<u64> = [WANTED, FALLBACK]
        .into_iter()
        .map(|wanted| wanted.min(hard))
        .filter(|&limit| limit > soft)
        .collect();
    tries.dedup();
    tries
}

/// The open-file limits of this process, soft and hard.
///
/// # Errors
///
/// The system's error, and `Unsupported` off macOS.
#[cfg(target_os = "macos")]
pub(crate) fn open_files() -> io::Result<(u64, u64)> {
    let mut limit = mac::Rlimit { cur: 0, max: 0 };
    // SAFETY: `limit` is a valid, writable `struct rlimit` (two `rlim_t`, which is `uint64_t`
    // on macOS) for the whole call; `getrlimit` only writes it, and keeps no pointer to it.
    if unsafe { mac::getrlimit(mac::RLIMIT_NOFILE, &raw mut limit) } == 0 {
        Ok((limit.cur, limit.max))
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Raises this process's soft limit on open files to 10,240 (`OPEN_MAX`), or to the hard limit
/// when that is lower, or to 4096 when the system refuses that, and returns the soft limit
/// it has after. A limit already that high is left as it is. Children started after inherit it.
///
/// # Errors
///
/// The system's error for the last limit tried, and `Unsupported` off macOS.
#[cfg(target_os = "macos")]
pub fn raise_open_files() -> io::Result<u64> {
    let (soft, hard) = open_files()?;
    let mut refused = None;
    for cur in raised(soft, hard) {
        let limit = mac::Rlimit { cur, max: hard };
        // SAFETY: `limit` is a valid `struct rlimit` that lives until this statement ends;
        // `setrlimit` only reads it, and keeps no pointer to it. The soft limit is at most the
        // hard one, which is all it asks of an unprivileged process.
        if unsafe { mac::setrlimit(mac::RLIMIT_NOFILE, &raw const limit) } == 0 {
            return Ok(cur);
        }
        refused = Some(io::Error::last_os_error());
    }

    refused.map_or(Ok(soft), Err)
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_int;

    /// `struct rlimit` from `<sys/resource.h>`: the soft and the hard limit, `rlim_t` being
    /// `__uint64_t` on macOS.
    #[repr(C)]
    pub(super) struct Rlimit {
        pub(super) cur: u64,
        pub(super) max: u64,
    }

    /// `RLIMIT_NOFILE` from `<sys/resource.h>` on macOS: the number of open files.
    pub(super) const RLIMIT_NOFILE: c_int = 8;

    unsafe extern "C" {
        /// `int getrlimit(int resource, struct rlimit *rlp);`, in libSystem, which every
        /// macOS program links.
        pub(super) fn getrlimit(resource: c_int, rlp: *mut Rlimit) -> c_int;
        /// `int setrlimit(int resource, const struct rlimit *rlp);`, likewise.
        pub(super) fn setrlimit(resource: c_int, rlp: *const Rlimit) -> c_int;
    }
}

/// Off macOS the limit is left as it is: the app is built for macOS only.
#[cfg(not(target_os = "macos"))]
pub(crate) fn open_files() -> io::Result<(u64, u64)> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// Off macOS the limit is left as it is: the app is built for macOS only.
#[cfg(not(target_os = "macos"))]
pub fn raise_open_files() -> io::Result<u64> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_soft_limit_is_raised_to_the_wanted_one_within_the_hard_one() {
        assert_eq!(raised(256, u64::MAX >> 1), [WANTED, FALLBACK]);
        assert_eq!(raised(256, 4_096), [4_096]);
        assert_eq!(raised(256, 8_000), [8_000, FALLBACK]);
        assert_eq!(raised(5_000, u64::MAX), [WANTED]);
        assert_eq!(raised(256, 256), Vec::<u64>::new());
        assert_eq!(raised(WANTED, u64::MAX), Vec::<u64>::new());
        assert_eq!(
            raised(1_048_576, u64::MAX),
            Vec::<u64>::new(),
            "never lowered"
        );
    }

    /// The test process's own limit, raised for real: what Postil does as it starts.
    #[cfg(target_os = "macos")]
    #[test]
    fn this_process_s_limit_is_raised_and_reads_back() {
        let (_, hard) = open_files().unwrap();
        let after = raise_open_files().unwrap();
        assert!(after >= FALLBACK.min(hard), "{after}");
        assert_eq!(open_files().unwrap().0, after);
    }
}

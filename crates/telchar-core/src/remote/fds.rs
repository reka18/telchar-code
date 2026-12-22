//! The gateway's guard for when it runs out of file descriptors (#438).
//!
//! Out of descriptors, the gateway itself rides on (#413), but on macOS
//! iroh's network monitor could crash it: when it lists the interfaces
//! again, netdev can't open the SystemConfiguration file, and the Apple
//! call it falls back to dereferences null and the process dies of
//! SIGSEGV. Two things guard against that:
//!
//! - **Warmed up** ([`prewarm`], macOS): at its start, while it has
//!   descriptors, the gateway makes that fallback's own calls once
//!   (`SCNetworkInterfaceCopyAll`, then each interface's localized name).
//!   What the crashing call needs is then set up for the rest of the
//!   process's life, and the fallback no longer crashes out of
//!   descriptors. This is what protects the monitor's own thread, which
//!   Telchar can't pause or hand descriptors to: anything else that's out
//!   of them may take a descriptor freed for it first.
//! - **A reserve** ([`Reserve`]): a few descriptors (`/dev/null`) the
//!   gateway holds for nothing, and lets go the moment one of its own
//!   operations fails for want of descriptors ([`saw`], [`saw_error`]:
//!   the control socket's accept, a settings read, a DNS lookup). They're
//!   free then for whatever needs one next, netdev's file read among them,
//!   and the gateway's log says so once (`fd_reserve_released`). Once
//!   descriptors are to be had again it takes them back
//!   (`fd_reserve_retaken`).
//!
//! The gateway also raises its soft limit on descriptors as far as it may
//! ([`super::gateway::FILES_LIMIT`]), so it runs out later, if ever.

use std::fs::File;
use std::io;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How many descriptors the reserve holds.
pub const RESERVE: usize = 8;

/// How long after it's let go the reserve may be taken back, at the
/// earliest: running out again at once only lets it go again.
pub const RETAKE_AFTER: Duration = Duration::from_secs(5);

/// A change in the reserve, for the gateway's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Let go, and why: the error that said descriptors had run out.
    Released(String),
    /// Taken back.
    Retaken,
}

/// The most changes kept for the log before the oldest go.
const EVENTS: usize = 16;

/// A few descriptors held for when the process runs out: see the module's
/// docs.
#[derive(Debug)]
pub struct Reserve {
    size: usize,
    retake_after: Duration,
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    held: Vec<File>,
    /// Since when it's been let go, while it is.
    released: Option<Instant>,
    /// Changes not yet logged.
    events: Vec<Event>,
}

fn dev_null() -> io::Result<File> {
    // std opens it close-on-exec, so no child inherits it.
    File::open("/dev/null")
}

impl Reserve {
    /// A reserve of `size` descriptors, taken back no sooner than
    /// `retake_after` after it's let go. Empty until [`Reserve::take`].
    pub fn new(size: usize, retake_after: Duration) -> Reserve {
        Reserve {
            size,
            retake_after,
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Fill it, when it's neither full nor let go. A reserve that can't be
    /// filled counts as let go, to be taken back later.
    pub fn take(&self) {
        let mut g = self.lock();
        if g.released.is_some() {
            return;
        }
        while g.held.len() < self.size {
            match dev_null() {
                Ok(f) => g.held.push(f),
                Err(e) => {
                    g.held.clear();
                    g.released = Some(Instant::now());
                    push(&mut g.events, Event::Released(e.to_string()));
                    return;
                }
            }
        }
    }

    /// How many descriptors it holds.
    pub fn held(&self) -> usize {
        self.lock().held.len()
    }

    /// Whether it's let go.
    pub fn released(&self) -> bool {
        self.lock().released.is_some()
    }

    /// Let it go, because of `why`. Whether this let it go (`false` when
    /// it already was).
    pub fn release(&self, why: &str) -> bool {
        let mut g = self.lock();
        if g.released.is_some() {
            return false;
        }
        g.held.clear();
        g.released = Some(Instant::now());
        push(&mut g.events, Event::Released(why.to_string()));
        true
    }

    /// Take it back, when it's been let go for at least its time and
    /// descriptors are to be had again: twice its size, so taking it
    /// doesn't run the process out at once. Whether it was taken back.
    pub fn retake(&self) -> bool {
        let mut g = self.lock();
        match g.released {
            Some(at) if at.elapsed() >= self.retake_after => {}
            _ => return false,
        }
        let mut got = Vec::with_capacity(self.size * 2);
        for _ in 0..self.size * 2 {
            match dev_null() {
                Ok(f) => got.push(f),
                // Not yet; what was opened is closed again.
                Err(_) => return false,
            }
        }
        got.truncate(self.size);
        g.held = got;
        g.released = None;
        push(&mut g.events, Event::Retaken);
        true
    }

    /// The changes since the last call, oldest first.
    pub fn events(&self) -> Vec<Event> {
        std::mem::take(&mut self.lock().events)
    }
}

fn push(events: &mut Vec<Event>, e: Event) {
    if events.len() >= EVENTS {
        events.remove(0);
    }
    events.push(e);
}

/// The process's reserve.
pub fn reserve() -> &'static Reserve {
    static R: OnceLock<Reserve> = OnceLock::new();
    R.get_or_init(|| Reserve::new(RESERVE, RETAKE_AFTER))
}

/// At a gateway's start: warm up what the network monitor's fallback needs
/// (once per process), and take the reserve. Blocking: it asks the system
/// for its interfaces.
pub fn start() {
    static WARM: std::sync::Once = std::sync::Once::new();
    WARM.call_once(|| {
        let _ = prewarm();
    });
    reserve().take();
}

/// Whether `e` says the process or the system is out of descriptors.
pub fn out_of_fds(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::EMFILE | libc::ENFILE))
}

/// [`out_of_fds`] for an error from a library that may wrap it: any error
/// in its chain that is one, or whose text names it.
pub fn out_of_fds_in(e: &(dyn std::error::Error + 'static)) -> bool {
    let codes = [
        format!("os error {}", libc::EMFILE),
        format!("os error {}", libc::ENFILE),
    ];
    let mut next = Some(e);
    while let Some(e) = next {
        if e.downcast_ref::<io::Error>().is_some_and(out_of_fds) {
            return true;
        }
        let text = format!("{e:#}");
        if codes.iter().any(|c| text.contains(c.as_str())) {
            return true;
        }
        next = e.source();
    }
    false
}

/// Every error of the gateway's own that may mean it's out of descriptors
/// comes through here: when it does, the reserve is let go. Whether it
/// did mean that.
pub fn saw(e: &io::Error) -> bool {
    if !out_of_fds(e) {
        return false;
    }
    reserve().release(&e.to_string());
    true
}

/// [`saw`] for an error that may wrap one ([`out_of_fds_in`]).
pub fn saw_error(e: &(dyn std::error::Error + 'static)) -> bool {
    if !out_of_fds_in(e) {
        return false;
    }
    reserve().release(&format!("{e:#}"));
    true
}

/// Make the calls netdev falls back to (#438) once, while there are
/// descriptors: see the module's docs. How many interfaces it named.
#[cfg(target_os = "macos")]
pub fn prewarm() -> usize {
    sc::interface_names()
}

/// Nothing to warm up off macOS.
#[cfg(not(target_os = "macos"))]
pub fn prewarm() -> usize {
    0
}

#[cfg(target_os = "macos")]
pub(crate) mod sc {
    //! The two SystemConfiguration calls netdev's fallback makes.
    use std::ffi::c_void;

    type CFTypeRef = *const c_void;
    type CFIndex = isize;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFArrayGetCount(array: CFTypeRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(array: CFTypeRef, index: CFIndex) -> CFTypeRef;
        fn CFRelease(cf: CFTypeRef);
    }

    #[link(name = "SystemConfiguration", kind = "framework")]
    extern "C" {
        fn SCNetworkInterfaceCopyAll() -> CFTypeRef;
        fn SCNetworkInterfaceGetLocalizedDisplayName(interface: CFTypeRef) -> CFTypeRef;
    }

    /// Every interface's localized name, asked for and dropped: how many
    /// had one.
    pub fn interface_names() -> usize {
        // SAFETY: SCNetworkInterfaceCopyAll returns an owned CFArray of
        // SCNetworkInterfaceRef (or null), released below; the elements are
        // borrowed from it while it's held, and the localized name follows
        // the get rule (not owned, not released).
        unsafe {
            let all = SCNetworkInterfaceCopyAll();
            if all.is_null() {
                return 0;
            }
            let mut named = 0;
            for i in 0..CFArrayGetCount(all) {
                let iface = CFArrayGetValueAtIndex(all, i);
                if !iface.is_null() && !SCNetworkInterfaceGetLocalizedDisplayName(iface).is_null() {
                    named += 1;
                }
            }
            CFRelease(all);
            named
        }
    }
}

#[cfg(test)]
#[path = "fds_tests.rs"]
mod tests;

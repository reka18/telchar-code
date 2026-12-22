//! The descriptor reserve (#438), on reserves of the tests' own (never the
//! process's, which a gateway in another test may hold).

use super::*;

fn emfile() -> io::Error {
    io::Error::from_raw_os_error(libc::EMFILE)
}

/// Taken, it holds its descriptors; let go once on running out (a second
/// time is no change, and logs nothing more); not taken back before its
/// time; then taken back, once, and logged once.
#[test]
fn the_reserve_is_released_once_and_retaken_once() {
    let r = Reserve::new(4, Duration::from_millis(200));
    r.take();
    assert_eq!(r.held(), 4);
    assert!(!r.released());
    assert!(r.events().is_empty());
    // Not let go when it's full and asked to take again.
    r.take();
    assert_eq!(r.held(), 4);

    assert!(r.release(&emfile().to_string()));
    assert!(!r.release(&emfile().to_string()));
    assert_eq!(r.held(), 0);
    assert!(r.released());
    let ev = r.events();
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert!(
        matches!(&ev[0], Event::Released(why) if why.contains("Too many open files")),
        "{ev:?}"
    );
    // Taking it while it's let go waits for retake.
    r.take();
    assert_eq!(r.held(), 0);
    assert!(!r.retake(), "taken back before its time");
    std::thread::sleep(Duration::from_millis(250));
    assert!(r.retake());
    assert!(!r.retake(), "taken back twice");
    assert_eq!(r.held(), 4);
    assert!(!r.released());
    assert_eq!(r.events(), vec![Event::Retaken]);
    assert!(r.events().is_empty());
}

/// Only running out of descriptors counts: other errors leave it alone.
#[test]
fn only_out_of_descriptors_counts() {
    assert!(out_of_fds(&emfile()));
    assert!(out_of_fds(&io::Error::from_raw_os_error(libc::ENFILE)));
    for errno in [libc::ENOENT, libc::EACCES, libc::EAGAIN, libc::ENOMEM] {
        assert!(!out_of_fds(&io::Error::from_raw_os_error(errno)), "{errno}");
    }
    assert!(!out_of_fds(&io::Error::other("Too many open files")));
}

/// An error that wraps it (as a DNS lookup's does) counts, by its chain or
/// its text; one that doesn't name it doesn't.
#[test]
fn a_wrapped_out_of_descriptors_counts() {
    #[derive(Debug)]
    struct Wrap(io::Error);
    impl std::fmt::Display for Wrap {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("lookup failed")
        }
    }
    impl std::error::Error for Wrap {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }
    assert!(out_of_fds_in(&Wrap(emfile())));
    assert!(!out_of_fds_in(&Wrap(io::Error::from_raw_os_error(
        libc::ECONNREFUSED
    ))));
    let text = io::Error::other(format!("resolve failed: {}", emfile()));
    assert!(out_of_fds_in(&text));
    let dns = iroh::dns::DnsError::from(n0_error::AnyError::from_display(format!(
        "failed: {}",
        emfile()
    )));
    assert!(out_of_fds_in(&dns), "{dns:#}");
    let dns = iroh::dns::DnsError::from(n0_error::AnyError::from_display("no route to host"));
    assert!(!out_of_fds_in(&dns), "{dns:#}");
}

/// A reserve that can't be filled counts as let go, and is taken back
/// later; a reserve's changes are kept for the log up to a bound.
#[test]
fn the_events_are_bounded() {
    let r = Reserve::new(1, Duration::ZERO);
    r.take();
    for _ in 0..40 {
        assert!(r.release("out"));
        assert!(r.retake());
    }
    let ev = r.events();
    assert_eq!(ev.len(), EVENTS);
    assert_eq!(ev.last(), Some(&Event::Retaken));
}

/// The interfaces' names, as netdev's fallback asks for them, are there to
/// be had (macOS: the calls the gateway warms up at its start).
#[cfg(target_os = "macos")]
#[test]
fn the_interface_names_are_read() {
    assert!(prewarm() > 0);
}

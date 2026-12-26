//! Operating-system randomness, from the system call and not from `/dev/urandom`.

use std::fmt;
use std::io;

/// The system call failed. Python's `os.urandom` goes on to `/dev/urandom` then, the port does not.
#[derive(Debug)]
struct NoRandom(io::Error);

impl fmt::Display for NoRandom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the system gives no random bytes: {}", self.0)
    }
}

impl std::error::Error for NoRandom {}

/// Fill `buf`.
pub fn random_bytes(buf: &mut [u8]) -> io::Result<()> {
    #[cfg(test)]
    if tests::without_random() {
        return Err(io::Error::other(NoRandom(io::Error::from_raw_os_error(38))));
    }
    crate::sys_access::random(buf).map_err(|error| io::Error::other(NoRandom(error)))
}

/// Whether `error` is one of [`random_bytes`].
pub(crate) fn is_no_random(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<NoRandom>())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        static WITHOUT_RANDOM: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn without_random() -> bool {
        WITHOUT_RANDOM.get()
    }

    /// Runs `body` as if the system call did not exist.
    pub(crate) fn with_no_random<T>(body: impl FnOnce() -> T) -> T {
        WITHOUT_RANDOM.set(true);
        let done = body();
        WITHOUT_RANDOM.set(false);
        done
    }

    #[test]
    fn every_byte_is_filled() {
        // Beyond what one call gives, and with a rest.
        let mut seen = vec![0u8; 700];
        for _ in 0..8 {
            let mut bytes = vec![0u8; 700];
            random_bytes(&mut bytes).unwrap();
            seen.iter_mut()
                .zip(bytes)
                .for_each(|(all, new)| *all |= new);
        }
        assert!(seen.iter().all(|byte| *byte != 0));
    }

    #[test]
    fn a_failure_says_what_is_missing() {
        let error = with_no_random(|| random_bytes(&mut [0; 4])).unwrap_err();
        assert!(is_no_random(&error));
        assert!(!is_no_random(&io::Error::other("x")));
        let raised = crate::pyfmt::os::oserror(&error, None, None);
        let text = "the system gives no random bytes: Function not implemented (os error 38)";
        assert_eq!((raised.class(), raised.message()), ("OSError", text));
        assert!(raised.is_domain_refusal());
    }
}

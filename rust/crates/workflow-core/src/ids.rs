//! The `IdSource` seam (D-005, C2).
//!
//! Replaces `uuid.uuid4().hex` at `scripts/workflow_fingerprint.py:2800`
//! (`current.rejected-<hex>` quarantine name) and `:3352`
//! (`.<role>.staging-<hex>`): 32 lowercase hexadecimal characters. The
//! system source sets the RFC 4122 version (4) and variant bits exactly as
//! `uuid4` does, so the shape matches; the value is never copied from
//! Python (D-005).

use std::sync::Mutex;

use crate::errors::WorkflowError;
use crate::fingerprint_manifest::is_hex_lower;
use crate::pyfmt::os::oserror;

/// A source of `uuid4().hex`-shaped identifiers.
pub trait IdSource {
    fn next_hex(&self) -> Result<String, WorkflowError>;
}

/// Random identifiers.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemIds;

impl IdSource for SystemIds {
    fn next_hex(&self) -> Result<String, WorkflowError> {
        let mut b = [0u8; 16];
        crate::entropy::random_bytes(&mut b).map_err(|e| oserror(&e, None, None))?;
        b[6] = (b[6] & 0x0f) | 0x40;
        b[8] = (b[8] & 0x3f) | 0x80;
        Ok(b.iter().map(|x| format!("{x:02x}")).collect())
    }
}

/// Always the same identifier.
#[derive(Debug, Clone)]
pub struct FixedId(String);

impl FixedId {
    /// Panics unless `hex` is 32 lowercase hexadecimal characters.
    pub fn new(hex: &str) -> Self {
        assert!(
            is_hex_lower(hex, 32),
            "not a 32-character lowercase hex id: {hex:?}"
        );
        FixedId(hex.to_owned())
    }
}

impl IdSource for FixedId {
    fn next_hex(&self) -> Result<String, WorkflowError> {
        Ok(self.0.clone())
    }
}

/// Counter identifiers `00000000000000000000000000000001`, `...02`, ...
#[derive(Debug, Default)]
pub struct SequenceIds(Mutex<u128>);

impl SequenceIds {
    pub fn new() -> Self {
        SequenceIds(Mutex::new(0))
    }

    /// Counts on from `base`: the first id is `base + 1`. Tests that share a process (and so the
    /// process-global guard-lock registry, keyed by lease id) give each one a distinct base.
    pub fn starting_after(base: u128) -> Self {
        SequenceIds(Mutex::new(base))
    }
}

impl IdSource for SequenceIds {
    fn next_hex(&self) -> Result<String, WorkflowError> {
        let mut n = self.0.lock().unwrap();
        *n += 1;
        Ok(format!("{:032x}", *n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_ids_have_uuid4_shape() {
        let a = SystemIds.next_hex().unwrap();
        let b = SystemIds.next_hex().unwrap();
        assert!(is_hex_lower(&a, 32));
        assert_ne!(a, b);
        assert_eq!(&a[12..13], "4");
        assert!(matches!(&a[16..17], "8" | "9" | "a" | "b"));
    }

    #[test]
    fn without_random_bytes_there_is_an_error_and_no_id() {
        let error = crate::entropy::tests::with_no_random(|| SystemIds.next_hex()).unwrap_err();
        let begin = "the system gives no random bytes: ";
        assert!(error.message().starts_with(begin), "{}", error.message());
    }

    #[test]
    fn fixed_and_sequence() {
        let f = FixedId::new("0123456789abcdef0123456789abcdef");
        assert_eq!(f.next_hex().unwrap(), f.next_hex().unwrap());
        let s = SequenceIds::new();
        assert_eq!(s.next_hex().unwrap(), "00000000000000000000000000000001");
        assert_eq!(s.next_hex().unwrap(), "00000000000000000000000000000002");
    }

    #[test]
    #[should_panic]
    fn fixed_rejects_bad_ids() {
        FixedId::new("ABC");
    }
}

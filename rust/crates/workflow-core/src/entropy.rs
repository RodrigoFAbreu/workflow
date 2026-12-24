//! Operating-system randomness from `/dev/urandom` (std only, x86_64 Linux).

use std::io::Read;

/// Fill `buf`.
pub fn random_bytes(buf: &mut [u8]) -> std::io::Result<()> {
    std::fs::File::open("/dev/urandom")?.read_exact(buf)
}

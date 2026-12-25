//! Tests against servers on loopback, written with `std` and the same rustls. Nothing here
//! uses the network, the process's environment or the system's certificates.

mod limits;
mod proxies;
mod redirects;
mod requests;
mod secrets;
mod server;
mod tables;
mod tls;
mod trust;

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::*;

/// Far above what a loopback exchange needs.
const PATIENT: Duration = Duration::from_secs(20);
/// Enough for a request that must run into a limit.
const SHORT: Duration = Duration::from_millis(300);

fn testdata(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("testdata")
        .join(name)
}

/// A client whose whole environment is `env`, and which trusts `ca` only.
fn client_with(ca: &str, env: &[(&str, &str)]) -> Client {
    let mut all: Vec<(OsString, OsString)> = vec![
        ("SSL_CERT_FILE".into(), testdata("tls").join(ca).into()),
        ("SSL_CERT_DIR".into(), OsString::new()),
    ];
    all.extend(env.iter().map(|(k, v)| (k.into(), v.into())));
    Client::new(all)
}

fn client() -> Client {
    client_with("ca.pem", &[])
}

fn options() -> Options {
    Options::new(PATIENT, 1 << 20)
}

/// Send and read the whole body.
fn fetch(client: &Client, request: &Request, options: &Options) -> Result<(u16, Vec<u8>), Error> {
    let mut response = client.send(request, options)?;
    let body = response.body_mut().read_to_vec()?;
    Ok((response.status(), body))
}

fn failure(client: &Client, url: &str, options: &Options) -> Error {
    match fetch(client, &Request::get(url), options) {
        Ok((status, body)) => panic!("{url} gave {status} with {} bytes", body.len()),
        Err(e) => e,
    }
}

fn timed<T>(work: impl FnOnce() -> T) -> (T, Duration) {
    let start = Instant::now();
    let out = work();
    (out, start.elapsed())
}

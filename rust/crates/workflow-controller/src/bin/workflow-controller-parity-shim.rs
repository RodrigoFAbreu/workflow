//! The parity harness's entry point into the Controller port: reads `{"op", "args", "kwargs"}`
//! on stdin and writes one framed result. A bad request exits 2 without a frame. It is never
//! released.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::io::{Read, Write};
use std::process::ExitCode;

use workflow_controller::parity_ops::respond;

fn main() -> ExitCode {
    workflow_platform::process::start_launcher_if_asked();
    workflow_controller::anchor::start_if_asked();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("workflow-controller-parity-shim: {message}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), String> {
    let mut request = Vec::new();
    std::io::stdin()
        .read_to_end(&mut request)
        .map_err(|e| e.to_string())?;
    let frame = respond(&request).map_err(|e| e.0)?;
    let mut out = std::io::stdout().lock();
    out.write_all(&frame)
        .and_then(|()| out.flush())
        .map_err(|e| e.to_string())
}

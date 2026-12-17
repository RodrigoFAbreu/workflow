//! Exercise A2e's normal step dispatcher with fixed forge responses.
// Parity-only: reads a canned forge fixture from the environment and panics on malformed input.

use std::process::ExitCode;

fn main() -> ExitCode {
    let fixture = std::env::var("PARITY_A2E_FORGE").expect("canned forge fixture");
    let fixture = serde_json::from_str(&fixture).expect("JSON forge fixture");
    let outcome = workflow_core::step_a2e::run_forge_fixture(
        std::env::args_os().skip(1).collect(),
        std::env::current_dir().ok().as_deref(),
        fixture,
    );
    print!("{}", outcome.stdout);
    eprint!("{}", outcome.stderr);
    ExitCode::from(u8::try_from(outcome.status).expect("step exit status"))
}

//! The commands `verify-claude` and `verify-codex` where the parity cases cannot reach: an output
//! that cannot be written, an error that no probe names, a Ctrl-C, and the real probes up to their
//! first refusal. No real Claude or Codex is started.

mod program;
mod scratch_repo;

use std::cell::Cell;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use program::write_program;
use scratch_repo::Folder;
use workflow_controller::claude_build::{self, ProbeResult, Verification};
use workflow_controller::codex_sandbox::StandIns;
use workflow_controller::codex_verify;
use workflow_controller::functional_review::{Interpreter, ReviewError};
use workflow_controller::verify_command::{
    probe_claude, probe_codex, verify_claude, verify_codex, CommandError, Options,
};
use workflow_core::clock::FixedClock;
use workflow_core::errors::WorkflowError;
use workflow_platform::process::Interrupts;

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const PACKAGE: &str = "p/lib/node_modules/@openai/codex";

/// An output that is closed on the other side.
struct Closed;

impl Write for Closed {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::from_raw_os_error(32))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Scene {
    folder: Folder,
    clock: FixedClock,
}

impl Scene {
    fn new() -> Self {
        let folder = Folder::new();
        folder.write("rt/keep", "");
        folder.write("operator/keep", "");
        folder.write(
            &format!("{PACKAGE}/package.json"),
            r#"{"name": "@openai/codex"}"#,
        );
        folder.write(&format!("{PACKAGE}/bin/keep"), "");
        let codex = folder.path().join(PACKAGE).join("bin/codex.js");
        write_program(&codex, "#!/bin/sh\nexit 9\n");
        write_program(&folder.path().join("claude"), "#!/bin/sh\nexit 9\n");
        let clock = FixedClock::from_stamp("2026-01-02T03:04:05Z").unwrap();
        Scene { folder, clock }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn codex(&self) -> String {
        let path = self.at(PACKAGE).join("bin/codex.js");
        path.to_str().unwrap().to_owned()
    }

    fn claude(&self) -> String {
        self.at("claude").to_str().unwrap().to_owned()
    }

    fn with_options<T>(&self, binary: &str, run: impl FnOnce(&Options) -> T) -> T {
        run(&Options {
            binary: Some(binary),
            force: false,
            runtime_root: &self.at("rt"),
            controller_version: "1.2.3",
            clock: &self.clock,
        })
    }

    fn record(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.at("rt").join(name)).ok()
    }
}

fn verified(path: &Path) -> Verification {
    Verification {
        path: path.to_owned(),
        digest: DIGEST.to_owned(),
        version: "9.9.9".to_owned(),
        probes: vec![ProbeResult {
            name: "exec",
            outcome: "pass",
            detail: "held",
        }],
    }
}

/// The probes were paid for, so the build is recorded, and the command fails after that.
#[test]
fn an_output_that_cannot_be_written_stops_no_record() {
    let scene = Scene::new();
    let claude = scene.with_options(&scene.claude(), |options| {
        verify_claude(options, &[], &|path| Ok(verified(path)), &mut Closed)
    });
    let codex = scene.with_options(&scene.codex(), |options| {
        verify_codex(options, &|path, _| Ok(verified(path)), &mut Closed)
    });
    for ended in [claude, codex] {
        let error = ended.unwrap_err();
        assert_eq!(error.refusal(), None);
        match error {
            CommandError::Other(ReviewError::Raised(error)) => {
                assert!(error.is_a("BrokenPipeError"), "{error:?}");
            }
            other => panic!("{other:?}"),
        }
    }
    for name in ["verified-claude-builds.json", "verified-codex-builds.json"] {
        let record = scene.record(name).unwrap();
        for part in [DIGEST, "\"2026-01-02T03:04:05+00:00\"", "\"1.2.3\""] {
            assert!(record.contains(part), "{record}");
        }
    }
}

/// An error of the system that no probe names is a refusal of `verify-codex` and nothing is recorded.
#[test]
fn an_error_and_a_ctrl_c_in_the_probes_record_nothing() {
    let scene = Scene::new();
    let run = |error: fn() -> ReviewError| {
        scene.with_options(&scene.codex(), |options| {
            let fails = |_: &Path, _: &dyn Fn(&str)| Err(codex_verify::VerifyError::Other(error()));
            verify_codex(options, &fails, &mut io::sink()).unwrap_err()
        })
    };
    let system = run(|| WorkflowError::builtin("PermissionError", "no").into());
    let refusal = system.refusal().unwrap();
    assert!(
        refusal.starts_with("host: the verification could not run: "),
        "{refusal}"
    );
    let other = run(|| WorkflowError::builtin("ValueError", "no").into());
    assert_eq!(other.refusal(), None);
    let stopped = run(|| ReviewError::Interrupted);
    assert_eq!(stopped.refusal(), None);
    let is_interrupted =
        |error: &CommandError| matches!(error, CommandError::Other(ReviewError::Interrupted));
    assert!(is_interrupted(&stopped));

    let stopped = scene.with_options(&scene.claude(), |options| {
        let fails = |_: &Path| Err(claude_build::VerifyError::Other(ReviewError::Interrupted));
        verify_claude(options, &[], &fails, &mut io::sink()).unwrap_err()
    });
    assert!(is_interrupted(&stopped));
    assert_eq!(scene.record("verified-codex-builds.json"), None);
    assert_eq!(scene.record("verified-claude-builds.json"), None);
}

/// The build is a script and the operator has no credentials, so nothing is started.
#[test]
fn the_real_probes_refuse_before_they_start_anything() {
    let scene = Scene::new();
    let never = Interrupts::never();
    let asked = Cell::new(0);
    let (rt, operator) = (scene.at("rt"), scene.at("operator"));
    let claude = scene.with_options(&scene.claude(), |options| {
        let probe = |path: &Path| {
            asked.set(asked.get() + 1);
            probe_claude(path, &rt, &operator, &never)
        };
        verify_claude(options, &[], &probe, &mut io::sink()).unwrap_err()
    });
    let refusal = claude.refusal().unwrap();
    assert!(refusal.starts_with("identity: "), "{refusal}");
    assert!(matches!(claude, CommandError::Claude(_)));

    let program = scene.claude();
    let stand_ins = StandIns {
        interpreter: Interpreter {
            python: program.as_ref(),
            package_parent: Path::new("/unused"),
        },
        prefixes: &[],
    };
    let codex = scene.with_options(&scene.codex(), |options| {
        let probe = |path: &Path, report: &dyn Fn(&str)| {
            asked.set(asked.get() + 1);
            probe_codex(path, &rt, &operator, stand_ins, report, &never)
        };
        verify_codex(options, &probe, &mut io::sink()).unwrap_err()
    });
    // Without bwrap on this machine that is said first.
    let refusal = codex.refusal().unwrap();
    let starts = ["credentials: ", "host: "];
    assert!(
        starts.iter().any(|start| refusal.starts_with(start)),
        "{refusal}"
    );
    assert!(matches!(codex, CommandError::Codex(_)));
    assert_eq!(asked.get(), 2);
    let left = fs::read_dir(&rt).unwrap().map(|entry| entry.unwrap());
    let left = left.filter(|entry| entry.path().is_file() && entry.file_name() != "keep");
    assert_eq!(left.count(), 0);
}

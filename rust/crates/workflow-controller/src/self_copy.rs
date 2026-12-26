//! `materialise`, `pin` and `_reexec` of the Controller, for a program that is one file: a command
//! that writes copies its own program into the runtime root, checks the copy and goes on as it. So
//! an upgrade while it runs changes nothing, and every record names bytes that are still there.
//!
//! The copy is `<runtime root>/binary/<sha256 of the file>/workflow-controller`, beside a
//! `SOURCE_PIN.json` with the fields of Python's. Python's own snapshots are below `source/`;
//! neither Controller touches those of the other.
//!
//! [`materialise`] works on the file that runs, opened once through `/proc/self/exe`, whatever is
//! at its path by then. A copy gets its name only when it is complete, so a crash leaves at most a
//! folder that nothing reads. [`start`] never falls back to the installed file, and the new process
//! checks itself again in [`identity`] before it does anything else.

use std::ffi::OsStr;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use workflow_core::clock::Clock;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{oserror, path_text, py_exists, py_realpath, O_NOFOLLOW};

use crate::binary_info::{self, BinaryInfo};
use crate::identity::{
    package_commit, read_exec_handoff, refuse_unverifiable_build, runtime_block, snapshot_error,
    ControllerIdentity, RuntimeBlock, GENERATION_SOURCE_BINARY, RUNTIME_KIND_BINARY,
    SOURCE_KIND_BINARY, SOURCE_KIND_UNPINNED, SOURCE_PIN_NAME,
};
use crate::runtime::{assert_contained, canonical_json, evidence, random_hex, read_json, Raised};
use crate::value::Value;

mod exec;

pub use exec::{keep_files_for_the_copy, start, NotStarted};

type Result<T, E = Raised> = std::result::Result<T, E>;

/// Below the runtime root.
pub const COPIES: &str = "binary";
/// The name of the program in its folder.
pub const PROGRAM: &str = "workflow-controller";

const OWN_PROGRAM: &str = "/proc/self/exe";
/// `os.O_NONBLOCK` on x86_64 Linux: opening a FIFO that nobody writes does not wait.
const O_NONBLOCK: i32 = 0o4000;

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<&String>) -> Value {
    value.map_or(Value::None, text)
}

/// The program that runs.
#[derive(Debug)]
pub struct OwnProgram {
    file: File,
    /// Where it was started from, links resolved.
    pub path: PathBuf,
    pub info: BinaryInfo,
}

impl OwnProgram {
    /// `block` is the program's own build information.
    pub fn open(block: &[u8]) -> Result<Self> {
        let own = Path::new(OWN_PROGRAM);
        let at = |error: io::Error| oserror(&error, Some(own), None);
        let file = File::open(own).map_err(at)?;
        let path = std::fs::read_link(own).map_err(at)?;
        Self::of(file, path, block)
    }

    /// The program `path`, open as `file`.
    pub fn of(file: File, path: PathBuf, block: &[u8]) -> Result<Self> {
        let info = binary_info::find(block)?;
        Ok(OwnProgram { file, path, info })
    }

    fn folder(&self) -> PathBuf {
        self.path.parent().unwrap_or(Path::new("/")).to_owned()
    }

    fn digest(&self) -> Result<String> {
        digest_of(&self.file).map_err(|error| Raised::from(oserror(&error, Some(&self.path), None)))
    }
}

/// The SHA-256 of an open file from its start.
fn digest_of(mut file: &File) -> io::Result<String> {
    file.seek(SeekFrom::Start(0))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hash.update(&buffer[..n]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let digest = hash.finalize();
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// `pin()`: what this process runs as. Beside a [`SOURCE_PIN_NAME`] it is a copy, which must be
/// what its folder, its pin and the parent say; otherwise it is the installed program, unpinned.
///
/// The caller asks once: it reads the whole program.
pub fn identity(own: &OwnProgram, clock: &dyn Clock) -> Result<ControllerIdentity> {
    let folder = own.folder();
    let pinned_at = clock.utc_now_stamp();
    let build = own.info.build.clone();
    let pin_path = folder.join(SOURCE_PIN_NAME);
    if !py_exists(&pin_path) {
        let commit = match package_commit(&build)? {
            Value::Str(commit) => Some(commit),
            _ => None,
        };
        return Ok(ControllerIdentity {
            generation: None,
            source_root: folder,
            origin_source_root: Some(own.path.clone()),
            source_kind: SOURCE_KIND_UNPINNED.to_owned(),
            source_commit: commit,
            tree_digest: None,
            generation_source: None,
            pinned_at,
            runtime_kind: RUNTIME_KIND_BINARY.to_owned(),
            version: own.info.version.clone(),
            build: Some(build),
            runtime_reason: None,
        });
    }
    let pin = read_json(&pin_path)?.unwrap_or(Value::None);
    let digest = own.digest()?;
    let shown = path_text(&folder);
    let recorded = pin.get("tree_digest").unwrap_or(&Value::None);
    if *recorded != text(&digest) || folder.file_name() != Some(OsStr::new(&digest)) {
        let message = format!(
            "the copy of the Controller at {shown} no longer matches its own recorded digest -- it \
             may have been tampered with"
        );
        let items = vec![
            ("raised_by", text("pin")),
            ("source_root", text(shown)),
            ("recomputed", text(digest)),
            ("recorded", recorded.clone()),
        ];
        return Err(snapshot_error(message, items));
    }
    // The program knows what the pin must say of it.
    let expected = pin_fields(own, &digest);
    let wrong = expected
        .iter()
        .find(|(name, value)| pin.get(name) != Some(value));
    if let Some((name, value)) = wrong {
        let message = format!(
            "the copy of the Controller at {shown} has a {SOURCE_PIN_NAME} with another {name} than \
             the program itself -- re-run from the installed program to write it again"
        );
        let items = vec![
            ("raised_by", text("pin")),
            ("source_root", text(shown)),
            ("observed", pin.get(name).cloned().unwrap_or(Value::None)),
            ("expected", value.clone()),
        ];
        return Err(snapshot_error(message, items));
    }
    let mut origin = pin.get("origin_source_root").cloned();
    if let Some(handoff) = read_exec_handoff()? {
        let named = |from: &Value| {
            let fields = ["source_kind", "source_commit", "tree_digest"];
            let named = fields.map(|name| from.get(name).cloned().unwrap_or(Value::None));
            Value::List(named.to_vec())
        };
        let (observed, carried) = (named(&pin), named(&handoff));
        if observed != carried {
            return Err(snapshot_error(
                "the copy that runs is not the one that this run's parent recorded making"
                    .to_owned(),
                vec![
                    ("raised_by", text("pin")),
                    ("observed", observed),
                    ("carried", carried),
                ],
            ));
        }
        // Another installation of the same bytes may have written the pin since.
        origin = handoff.get("origin_source_root").cloned().or(origin);
    }
    let origin = match origin {
        Some(Value::Str(origin)) => Some(PathBuf::from(origin)),
        _ => None,
    };
    let commit = match pin.get("source_commit") {
        Some(Value::Str(commit)) => Some(commit.clone()),
        _ => None,
    };
    Ok(ControllerIdentity {
        generation: Some(own.info.generation.clone()),
        source_root: folder,
        origin_source_root: origin,
        source_kind: SOURCE_KIND_BINARY.to_owned(),
        source_commit: commit,
        tree_digest: Some(digest),
        generation_source: Some(GENERATION_SOURCE_BINARY.to_owned()),
        pinned_at,
        runtime_kind: RUNTIME_KIND_BINARY.to_owned(),
        version: own.info.version.clone(),
        build: Some(build),
        runtime_reason: None,
    })
}

/// The fields of a pin that the program and its digest decide.
fn pin_fields(own: &OwnProgram, digest: &str) -> Vec<(&'static str, Value)> {
    let info = &own.info;
    let commit = match package_commit(&info.build) {
        Ok(Value::Str(commit)) => Some(commit),
        _ => None,
    };
    let digest = digest.to_owned();
    vec![
        ("schema_version", Value::int(1)),
        ("runtime_kind", text(RUNTIME_KIND_BINARY)),
        ("version", text(&info.version)),
        ("build", Value::Dict(info.build.clone())),
        ("source_kind", text(SOURCE_KIND_BINARY)),
        ("source_commit", optional(commit.as_ref())),
        ("generation", info.generation.clone()),
        ("generation_source", text(GENERATION_SOURCE_BINARY)),
        ("tree_digest", text(&digest)),
        (
            "controller_runtime",
            runtime_block(&RuntimeBlock {
                runtime_kind: RUNTIME_KIND_BINARY,
                version: &info.version,
                source_kind: SOURCE_KIND_BINARY,
                source_commit: commit.as_ref(),
                tree_digest: Some(&digest),
                build: Some(&info.build),
                generation: Some(&info.generation),
            }),
        ),
    ]
}

/// What [`materialise`] has done, for a test that ends it there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The folder of the copies exists.
    Folder,
    /// The temporary folder holds a copy.
    Copied,
    /// The copy was read again and is right.
    Checked,
    /// Its pin is beside it.
    Pinned,
    /// It has its name.
    Published,
}

pub const STEPS: [Step; 5] = [
    Step::Folder,
    Step::Copied,
    Step::Checked,
    Step::Pinned,
    Step::Published,
];

/// A checked copy.
#[derive(Clone, Debug)]
pub struct Copy {
    pub program: PathBuf,
    pub digest: String,
    /// What the new process is told: [`EXEC_HANDOFF_ENV`](crate::identity::EXEC_HANDOFF_ENV), but for the depth.
    source_commit: Value,
    origin: String,
}

/// The text of a path that goes into a record, where only UTF-8 can stand.
pub fn recorded_path(path: &Path, what: &str) -> Result<String> {
    path.to_str().map(ToOwned::to_owned).ok_or_else(|| {
        let message = format!("{what} {} is not UTF-8", path_text(path));
        WorkflowError::domain_refusal("D-007", message).into()
    })
}

fn failed(what: &str, path: &Path, error: &dyn std::fmt::Display) -> Raised {
    let path = path_text(path);
    snapshot_error(
        format!("{what} {path} failed: {error}"),
        vec![
            ("raised_by", text("materialise")),
            ("path", text(path)),
            ("os_error", text(error.to_string())),
        ],
    )
}

/// Makes the copy below `runtime_root`, or finds it there, and returns it checked. `after` is told
/// each step.
pub fn materialise(
    own: &OwnProgram,
    runtime_root: &Path,
    allow_dirty: bool,
    clock: &dyn Clock,
    after: &dyn Fn(Step),
) -> Result<Copy> {
    let origin = recorded_path(&own.path, "the path of the program")?;
    refuse_replaced(own)?;
    refuse_unverifiable_build(&own.path, RUNTIME_KIND_BINARY, &own.info.build, allow_dirty)?;

    let copies = runtime_root.join(COPIES);
    assert_contained(runtime_root, &copies)?;
    let mut made = DirBuilder::new();
    made.recursive(true)
        .mode(0o700)
        .create(&copies)
        .map_err(|error| failed("making the folder", &copies, &error))?;
    // Again, now that every part of the path exists: from here on it has no links.
    assert_contained(runtime_root, &copies)?;
    let copies = py_realpath(&copies)?;
    recorded_path(&copies, "the path of the runtime root")?;
    after(Step::Folder);

    let digest = own.digest()?;
    let folder = copies.join(&digest);
    let mut pin = vec![
        ("origin_source_root", text(&origin)),
        ("materialised_at", text(clock.utc_now_stamp())),
    ];
    pin.extend(pin_fields(own, &digest));
    let pin = Value::Dict(evidence(pin));

    if folder.symlink_metadata().is_err() {
        let temporary = copies.join(format!(".copy-{}.tmp", random_hex(8)?));
        let done = fill(own, &temporary, &digest, &pin, after).and_then(|()| {
            match std::fs::rename(&temporary, &folder) {
                Ok(()) => Ok(true),
                // Another starter was first.
                Err(_) if folder.symlink_metadata().is_ok() => Ok(false),
                Err(error) => Err(failed("naming the copy", &folder, &error)),
            }
        });
        if !matches!(done, Ok(true)) {
            // Only this process knows the folder.
            let _ = std::fs::remove_dir_all(&temporary);
        }
        if done? {
            sync_folder(&copies)?;
        } else {
            reuse(&copies, &folder, &digest, &pin)?;
        }
    } else {
        reuse(&copies, &folder, &digest, &pin)?;
    }
    after(Step::Published);
    Ok(Copy {
        program: folder.join(PROGRAM),
        source_commit: pin.get("source_commit").cloned().unwrap_or(Value::None),
        digest,
        origin,
    })
}

/// Refuses when the path of the program leads to another file than the one that runs: the copy
/// would name an origin that it does not come from.
fn refuse_replaced(own: &OwnProgram) -> Result<()> {
    let running = own.file.metadata();
    let running = running.map_err(|error| failed("reading the program", &own.path, &error))?;
    let same = std::fs::metadata(&own.path)
        .is_ok_and(|now| (now.dev(), now.ino()) == (running.dev(), running.ino()));
    if same {
        return Ok(());
    }
    let shown = path_text(&own.path);
    Err(snapshot_error(
        format!(
            "the installed program at {shown} was replaced or removed after this command started \
             -- run the command again"
        ),
        vec![
            ("raised_by", text("materialise")),
            ("origin_source_root", text(shown)),
        ],
    ))
}

/// Makes `temporary` with the copy and its pin, all of it on the disk, and every file closed.
fn fill(
    own: &OwnProgram,
    temporary: &Path,
    digest: &str,
    pin: &Value,
    after: &dyn Fn(Step),
) -> Result<()> {
    let made = DirBuilder::new().mode(0o700).create(temporary);
    made.map_err(|error| failed("making the folder", temporary, &error))?;
    let program = temporary.join(PROGRAM);
    let copy = || {
        let mut from = &own.file;
        from.seek(SeekFrom::Start(0))?;
        let mut to = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o500)
            .open(&program)?;
        io::copy(&mut from, &mut to)?;
        to.sync_all()
    };
    copy().map_err(|error| failed("copying the program to", &program, &error))?;
    after(Step::Copied);

    let copied = File::open(&program).and_then(|file| digest_of(&file));
    let copied = copied.map_err(|error| failed("reading the copy", &program, &error))?;
    if copied != digest {
        return Err(snapshot_error(
            format!(
                "the copy at {} does not match the program that runs: {copied} != {digest}",
                path_text(&program)
            ),
            vec![
                ("raised_by", text("materialise")),
                ("recomputed", text(copied)),
                ("recorded", text(digest)),
            ],
        ));
    }
    after(Step::Checked);

    write_new(&temporary.join(SOURCE_PIN_NAME), &canonical_json(pin)?)?;
    sync_folder(temporary)?;
    after(Step::Pinned);
    Ok(())
}

fn write_new(path: &Path, data: &[u8]) -> Result<()> {
    let write = || {
        let mut options = OpenOptions::new();
        let mut file = options
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(path)?;
        file.write_all(data)?;
        file.sync_all()
    };
    write().map_err(|error| failed("writing", path, &error))
}

fn sync_folder(folder: &Path) -> Result<()> {
    let synced = File::open(folder).and_then(|folder| folder.sync_all());
    synced.map_err(|error| failed("saving the folder", folder, &error))
}

/// Checks the copy that is already there, and replaces only its pin.
fn reuse(copies: &Path, folder: &Path, digest: &str, pin: &Value) -> Result<()> {
    if !is_whole(folder, digest)? {
        let shown = path_text(folder);
        return Err(snapshot_error(
            format!(
                "snapshot directory {shown} exists but fails re-verification -- its content no \
                 longer matches its own name"
            ),
            vec![
                ("raised_by", text("materialise")),
                ("directory", text(shown)),
            ],
        ));
    }
    // Beside the folder, so that a crash leaves nothing in it.
    let temporary = copies.join(format!(".{SOURCE_PIN_NAME}.{}.tmp", random_hex(8)?));
    let target = folder.join(SOURCE_PIN_NAME);
    let done = write_new(&temporary, &canonical_json(pin)?).and_then(|()| {
        std::fs::rename(&temporary, &target).map_err(|error| failed("writing", &target, &error))
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    done.and_then(|()| sync_folder(folder))
}

/// Whether `folder` is a real folder with a real file whose digest is `digest`, and a pin of it.
fn is_whole(folder: &Path, digest: &str) -> Result<bool> {
    if !folder.symlink_metadata().is_ok_and(|found| found.is_dir()) {
        return Ok(false);
    }
    let mut options = OpenOptions::new();
    let program = options
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(folder.join(PROGRAM));
    let is_program = program.is_ok_and(|file| {
        file.metadata().is_ok_and(|found| found.is_file())
            && digest_of(&file).is_ok_and(|found| found == digest)
    });
    if !is_program {
        return Ok(false);
    }
    let pin = read_json(&folder.join(SOURCE_PIN_NAME))?;
    let recorded = pin.as_ref().and_then(|pin| pin.get("tree_digest"));
    Ok(recorded == Some(&text(digest)))
}

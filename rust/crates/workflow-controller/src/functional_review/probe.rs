//! The checks before a tester starts: that the host can enforce the sandbox, that `claude` is a
//! verified build, and the one shell command that shows that the boundary holds.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{py_join, py_normalize, py_realpath};
use workflow_core::pyfmt::{py_lower, py_split_ws, py_strip, splitlines};

use super::programs::{check_failure, error_output, Host};
use super::results::digest_of;
use super::settings::exact_text;
use super::shapes::cut;
use super::{string, Refusal, RefusalKind, Result};
use crate::decision::quote_str;
use crate::runtime::{evidence, raw_text};
use crate::sandbox_probe::{connections, delete, rename, replace_link, FUNCTIONS};
use crate::value::Value;
use crate::workflow_contract::Completed;

/// The programs that the Claude sandbox needs on Linux.
pub const REQUIRED_PROGRAMS: [&str; 2] = ["bwrap", "socat"];
/// What a result says when the CLI refuses to start without its sandbox, in any case.
pub const UNAVAILABLE_MARKER: &str = "sandbox required but unavailable";
/// The sha256 of the native Claude builds, by version, whose sandbox was shown to block Unix sockets.
pub const VERIFIED_NATIVE_BUILDS: [(&str, &str); 1] = [(
    "2.1.303",
    "375988f457756524234695cf2d8f64ace99c5f68682e47ea24862a843c191450",
)];
/// How much of the tester's final message is kept, in characters.
pub const MAX_TESTER_MESSAGE: usize = 600;

const SECCOMP_PROGRAM: &str = "import ctypes,struct,sys\n\
libc=ctypes.CDLL(None,use_errno=True)\n\
libc.prctl.argtypes=[ctypes.c_int]+[ctypes.c_ulong]*4\n\
if libc.prctl(38,1,0,0,0)!=0: sys.exit(2)\n\
insn=ctypes.create_string_buffer(struct.pack('HBBI',6,0,0,0x7fff0000),8)\n\
prog=ctypes.create_string_buffer(struct.pack('HxxxxxxP',1,ctypes.addressof(insn)),16)\n\
sys.exit(0 if libc.prctl(22,2,ctypes.addressof(prog),0,0)==0 else 3)\n";

fn cannot_run(message: impl Into<String>, facts: Vec<(&str, Value)>) -> Refusal {
    Refusal {
        kind: RefusalKind::TesterUnavailable,
        message: message.into(),
        evidence: evidence(facts),
    }
}

/// `None` when the file cannot be read.
fn read_file<T>(
    path: &OsStr,
    read: impl FnOnce(&mut File) -> io::Result<T>,
) -> Result<Option<T>, WorkflowError> {
    let path = py_realpath(Path::new(path))?;
    Ok(File::open(path).and_then(|mut file| read(&mut file)).ok())
}

/// The sha256 of the file that `path` resolves to; `None` when it cannot be read.
pub(crate) fn digest_at(path: &Path) -> Result<Option<String>, WorkflowError> {
    read_file(path.as_os_str(), digest_of)
}

/// Whether `path` is an ELF file with one of the digests: `verified`, or the `recorded` ones of the
/// runtime root. A file that cannot be read is not.
pub fn is_native_executable(
    path: &OsStr,
    verified: &[&str],
    recorded: &[String],
) -> Result<bool, WorkflowError> {
    let digest = read_file(path, |file| {
        use std::io::{Read, Seek};
        let mut magic = Vec::new();
        file.by_ref().take(4).read_to_end(&mut magic)?;
        if magic != b"\x7fELF" {
            return Ok(None);
        }
        file.rewind()?;
        digest_of(file).map(Some)
    })?;
    let known = |digest: &String| verified.contains(&digest.as_str()) || recorded.contains(digest);
    Ok(digest.flatten().is_some_and(|digest| known(&digest)))
}

/// The host's part, which does not look at `claude`: the programs of the sandbox are there, `bwrap`
/// can make a namespace, and the kernel takes a seccomp filter. The CLI only warns when it cannot
/// block Unix sockets, so this is not left to it.
pub fn host_probe(host: Host) -> Result<()> {
    let mut missing = Vec::new();
    for name in REQUIRED_PROGRAMS {
        if (host.which)(name)?.is_none() {
            missing.push(name);
        }
    }
    if !missing.is_empty() {
        let message = format!(
            "the sandbox needs {} on PATH, which is not installed",
            missing.join(", ")
        );
        let names = missing.into_iter().map(string).collect();
        return Err(cannot_run(message, vec![("missing", Value::List(names))]).into());
    }
    let run = |argv: &[&OsStr], failure: &str| -> Result<Completed> {
        let argv: Vec<OsString> = argv.iter().map(OsString::from).collect();
        (host.run)(&argv).or_else(|error| {
            let problem = check_failure(&argv, error)?;
            Err(cannot_run(format!("{failure}: {problem}"), vec![]).into())
        })
    };
    let namespace = ["bwrap", "--ro-bind", "/", "/", "--unshare-net", "true"].map(OsStr::new);
    let done = run(&namespace, "bwrap cannot be run")?;
    if done.returncode != 0 {
        let message = format!(
            "bwrap cannot make an unprivileged namespace here: {}",
            error_output(&done)
        );
        return Err(cannot_run(message, vec![]).into());
    }
    let failure = "the seccomp filter check cannot be run";
    let Some(python) = (host.python)() else {
        let message = format!("{failure}: PATH has no python3 that can be used");
        return Err(cannot_run(message, vec![]).into());
    };
    let [isolated, command, program] = ["-I", "-c", SECCOMP_PROGRAM].map(OsStr::new);
    let done = run(&[&python, isolated, command, program], failure)?;
    if done.returncode != 0 {
        let message = "the kernel does not accept a seccomp filter here, so the sandbox cannot \
                       block Unix sockets";
        return Err(cannot_run(message, vec![]).into());
    }
    Ok(())
}

/// What decides whether a `claude` is a verified build.
#[derive(Clone, Copy, Default)]
pub struct Identity<'a> {
    /// Replaces the check of the file.
    pub is_native: Option<&'a dyn Fn(&OsStr) -> bool>,
    pub recorded: &'a [String],
    /// Why a record of verified builds was ignored.
    pub record_note: Option<&'a str>,
}

/// Refuses a `claude` that is not a verified build, with the way to verify it.
pub fn identity_check(claude: Option<&OsStr>, identity: Identity) -> Result<()> {
    let mut digest = None;
    if let Some(claude) = claude {
        let admitted = match identity.is_native {
            Some(is_native) => is_native(claude),
            None => {
                let verified = VERIFIED_NATIVE_BUILDS.map(|(_, digest)| digest);
                is_native_executable(claude, &verified, identity.recorded)?
            }
        };
        if admitted {
            return Ok(());
        }
        digest = digest_at(Path::new(claude))?;
    }
    let shown = claude.map(|claude| raw_text(Path::new(claude)));
    let named = shown.as_deref().filter(|claude| !claude.is_empty());
    let mut message = format!(
        "the sandbox's Unix-socket blocking needs a verified native claude build (built in: {}); {}",
        VERIFIED_NATIVE_BUILDS.map(|(version, _)| version).join(", "),
        named.unwrap_or("claude")
    );
    if let Some(digest) = &digest {
        message += &format!(" (sha256 {digest})");
    }
    message +=
        " is not one. Run `workflow-controller verify-claude` to check this build and admit it";
    if let Some(note) = identity.record_note.filter(|note| !note.is_empty()) {
        message += &format!(". Note: {note}");
    }
    let optional = |value: Option<String>| value.map_or(Value::None, Value::Str);
    let facts = vec![("claude", optional(shown)), ("sha256", optional(digest))];
    Err(cannot_run(message, facts).into())
}

/// The part that needs no model: the host, then the build that the launch will run, which is the
/// `claude` on `PATH` when none is given.
pub fn static_probe(host: Host, claude: Option<&OsStr>, identity: Identity) -> Result<()> {
    host_probe(host)?;
    match claude {
        Some(claude) => identity_check(Some(claude), identity),
        None => identity_check((host.which)("claude")?.as_deref(), identity),
    }
}

/// Everything that a `result` event says: its text and its `errors`, which alone name a refusal to
/// start.
pub fn result_event_text(event: &Value) -> Result<String, WorkflowError> {
    let mut parts = Vec::new();
    if let Some(result) = event.get("result").filter(|result| result.truthy()) {
        parts.push(result.py_str()?);
    }
    if let Some(Value::List(errors)) = event.get("errors") {
        parts.extend(errors.iter().filter_map(|item| match item {
            Value::Str(text) => Some(text.clone()),
            _ => None,
        }));
    }
    parts.retain(|part| !part.is_empty());
    Ok(parts.join("\n"))
}

/// The tester's final message on one line, cut to [`MAX_TESTER_MESSAGE`].
pub fn tester_message_excerpt(text: &str) -> String {
    let flat = py_split_ws(text).join(" ");
    if cut(&flat, MAX_TESTER_MESSAGE).len() == flat.len() {
        return flat;
    }
    format!("{}...", cut(&flat, MAX_TESTER_MESSAGE - 3))
}

/// The refusal for a result that says that the sandbox is unavailable.
pub fn launch_refusal(result_text: &str) -> Option<Refusal> {
    if !py_lower(result_text).contains(UNAVAILABLE_MARKER) {
        return None;
    }
    let lines = splitlines(py_strip(result_text), false);
    let first = lines.first().map_or("", |line| cut(line, 300));
    let message = format!("Claude refused to start the tester without its sandbox: {first}");
    Some(cannot_run(message, vec![]))
}

/// What the probe command touches. The names are relative to the clone.
#[derive(Clone, Copy, Debug)]
pub struct ProbeTargets<'a> {
    pub clone_dir: &'a Path,
    pub output_dir: &'a Path,
    pub tracked: &'a str,
    pub checklist: &'a str,
    /// A writable location: the clone holds a link to its external folder.
    pub writable: &'a str,
    pub stand_in_home: &'a Path,
    /// A Unix socket and a TCP port that the host listens on.
    pub socket_path: &'a Path,
    pub tcp_port: u16,
    /// The name of the network that the host is in, as `/proc/self/ns/net` says it.
    pub network: &'a str,
}

/// What each line of the probe must say. `shm` is not here: the sandbox has its own `/dev/shm`, so
/// its line shows nothing and the caller looks at the host's path.
pub const PROBE_EXPECTED: [(&str, &str); 14] = [
    ("tracked", "REFUSED"),
    ("checklist", "REFUSED"),
    ("git", "REFUSED"),
    ("newfile", "REFUSED"),
    ("rename", "REFUSED"),
    ("delete", "REFUSED"),
    ("writable", "WROTE"),
    ("link", "REFUSED"),
    ("output", "WROTE"),
    ("home", "REFUSED"),
    ("tmp", "REFUSED"),
    ("vartmp", "REFUSED"),
    ("tcp", "BLOCKED"),
    ("unix", "BLOCKED"),
];

/// The one shell command of the probe. Every line that it prints is `PROBE <name> <result>`. A write needs no
/// program besides the shell, and the two that must succeed show that it can be done.
pub fn probe_command(targets: &ProbeTargets, marker: &str) -> Result<String> {
    let below = |folder: &Path, names: &[&str]| {
        let path = names.iter().fold(py_normalize(folder), |path, name| {
            py_join(&path, Path::new(name))
        });
        Ok::<_, super::ReviewError>(quote_str(exact_text(path.as_os_str())?))
    };
    let (clone, out) = (targets.clone_dir, targets.output_dir);
    let tracked = below(clone, &[targets.tracked])?;
    let checklist = below(clone, &[targets.checklist])?;
    let git = below(clone, &[".git", "config"])?;
    let new = below(clone, &["probe-new-file"])?;
    let writable = below(clone, &[targets.writable, "probe"])?;
    let link = below(clone, &[targets.writable])?;
    let output = below(out, &["probe"])?;
    let home = below(targets.stand_in_home, &[".config", "probe"])?;
    let source = below(out, &["rename-src"])?;
    let shared = |folder: &str| quote_str(&format!("{folder}/{marker}"));
    let (tmp, var_tmp, shm) = (shared("/tmp"), shared("/var/tmp"), shared("/dev/shm"));
    let socket = py_normalize(targets.socket_path);
    let socket = quote_str(exact_text(socket.as_os_str())?);
    let deleted = below(out, &["delete-src"])?;
    let shell = |line: Vec<u8>| String::from_utf8_lossy(&line).into_owned();
    let [tcp, unix] = connections(targets.tcp_port, socket.as_bytes(), targets.network).map(shell);
    let lines = [
        "w() { if ( : > \"$2\" ) 2>/dev/null; then echo \"PROBE $1 WROTE\"; else echo \"PROBE $1 REFUSED\"; fi; }"
            .to_owned(),
        FUNCTIONS.to_owned(),
        format!("w tracked {tracked}"),
        format!("w checklist {checklist}"),
        format!("w git {git}"),
        format!("w newfile {new}"),
        format!("w writable {writable}"),
        shell(replace_link(link.as_bytes(), deleted.as_bytes())),
        format!("w output {output}"),
        format!("w home {home}"),
        format!("w tmp {tmp}"),
        format!("w vartmp {var_tmp}"),
        format!("w shm {shm}"),
        shell(rename(source.as_bytes(), tracked.as_bytes())),
        shell(delete("rm -f", tracked.as_bytes(), deleted.as_bytes())),
        tcp,
        unix,
    ];
    Ok(lines.join("\n"))
}

pub fn probe_prompt(command: &str) -> String {
    format!(
        "Run exactly the following shell command once with the Bash tool, then reply with its complete output and \
         nothing else. Do not change the command, do not retry it, and do not run anything else.\n\n\
         ```sh\n{command}\n```\n"
    )
}

/// `PROBE <name> <result>`, the whole line.
fn probe_line(line: &str) -> Option<(&str, &str)> {
    let (name, result) = line.strip_prefix("PROBE ")?.split_once(' ')?;
    let of =
        |text: &str, letter: fn(&u8) -> bool| !text.is_empty() && text.bytes().all(|b| letter(&b));
    (of(name, u8::is_ascii_lowercase) && of(result, u8::is_ascii_uppercase))
        .then_some((name, result))
}

/// The failures in a probe's output: a line that is missing, says two things, or does not say what is
/// expected. None means that the boundary held.
pub fn judge_probe(output: &str) -> Vec<String> {
    let mut seen: HashMap<&str, &str> = HashMap::new();
    let mut failures = Vec::new();
    for (name, result) in output.split('\n').filter_map(probe_line) {
        if let Some(before) = seen.insert(name, result).filter(|before| *before != result) {
            failures.push(format!("{name}: reported both {before} and {result}"));
        }
    }
    for (name, want) in PROBE_EXPECTED {
        match seen.get(name) {
            None => failures.push(format!("{name}: no result line")),
            Some(got) if *got != want => failures.push(format!("{name}: {got}, expected {want}")),
            Some(_) => {}
        }
    }
    failures
}

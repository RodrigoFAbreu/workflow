//! The Python that runs a script (D-032): Python's own programs use the interpreter that they run in,
//! a port has none and takes one from `PATH`.
//!
//! `python3` comes first. Only when it is missing, or says that it is too old, the names with a version
//! are tried, the newest first. A program that is there but gives no usable answer is a refusal, so that
//! nobody runs with another Python than they think. Every name is looked up outside the given folders,
//! as each program of the host is, and asked for its version: the name proves nothing.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::programs::{leads_into, path_for, trusted_path};
use workflow_core::pyfmt::os::{oserror_text, path_text};
use workflow_core::pyfmt::shutil::which;
use workflow_core::sys_access;

use crate::process::{Command, Error, Finished, Interrupts, StartError, StartPart};

/// The major and the minor number.
pub type Version = (u32, u32);

const FIRST: &str = "python3";
/// The versions after `python3`, those before the oldest one left out.
const NAMED: [Version; 4] = [(3, 14), (3, 13), (3, 12), (3, 11)];
/// Where a program is searched without a `PATH`.
const DEFAULT_PATH: &str = "/bin:/usr/bin";
/// The version, then the path of the interpreter itself.
const PROBE: &str = "import os, sys\n\
    sys.stdout.write('%d.%d\\n' % sys.version_info[:2])\n\
    sys.stdout.flush()\n\
    sys.stdout.buffer.write(os.fsencode(sys.executable or ''))";

/// What a caller asks for.
#[derive(Clone, Copy, Debug)]
pub struct Search<'a> {
    /// The oldest version that the script runs with.
    pub oldest: Version,
    /// The `PATH` of this process, as it is.
    pub path: Option<&'a OsStr>,
    /// The folders that no program is taken from.
    pub folders: &'a [PathBuf],
    /// How long one program may take to tell its version.
    pub limit: Duration,
}

/// An interpreter that can be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Python {
    /// `sys.executable`: absolute, and outside the folders of the [`Search`].
    pub path: PathBuf,
    pub version: Version,
}

/// Why there is no [`Python`].
#[derive(Debug)]
pub enum Unavailable {
    /// A Ctrl-C, or an error that says nothing about an interpreter.
    Error(Error),
    Refused(Problem),
}

/// What was found instead; the text is for the person.
#[derive(Debug)]
pub enum Problem {
    /// Every name is missing or too old.
    NoneFits {
        old: Vec<(String, Version)>,
        missing: Vec<String>,
        /// A file of `PATH` that would have one of the missing names, and is not taken.
        left_out: Option<PathBuf>,
    },
    NotStarted {
        name: String,
        program: PathBuf,
        error: io::Error,
    },
    TooSlow {
        name: String,
        program: PathBuf,
        limit: Duration,
    },
    NoVersion {
        name: String,
        program: PathBuf,
        answer: Finished,
    },
    /// The program that it names as itself is none, or lies in one of the folders.
    NotUsable { name: String, named: PathBuf },
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::NoneFits {
                old,
                missing,
                left_out,
            } => {
                let mut parts: Vec<String> = old
                    .iter()
                    .map(|(name, (major, minor))| format!("{name} is Python {major}.{minor}"))
                    .collect();
                if let Some((last, others)) = missing.split_last() {
                    let names = match others {
                        [] => last.clone(),
                        _ => format!("{} or {last}", others.join(", ")),
                    };
                    parts.push(format!("there is no {names} on the PATH"));
                }
                f.write_str(&parts.join("; "))?;
                match left_out {
                    Some(file) => write!(
                        f,
                        " ({} is not used: it lies in the repository, or its PATH entry is not \
                         absolute)",
                        path_text(file)
                    ),
                    None => Ok(()),
                }
            }
            Problem::NotStarted { name, error, .. } => {
                write!(
                    f,
                    "{name} cannot start: {}",
                    oserror_text(error, None, None)
                )
            }
            Problem::TooSlow { name, limit, .. } => write!(
                f,
                "{name} did not tell its version within {} seconds",
                limit.as_secs()
            ),
            Problem::NoVersion { name, answer, .. } => {
                write!(f, "{name} did not tell its version ({})", answer.status)
            }
            Problem::NotUsable { name, named } => {
                write!(
                    f,
                    "{name} names {named:?} as its program, which cannot be used"
                )
            }
        }
    }
}

impl Search<'_> {
    /// The first interpreter that fits. `command` makes the command that starts a program, with the
    /// environment, the folder and the [`Place`](crate::process::Place) that the script will have; the
    /// arguments and the time limit of the question come from here.
    pub fn find(
        &self,
        command: impl Fn(&Path) -> Command,
        interrupts: &Interrupts,
    ) -> Result<Python, Unavailable> {
        let named = NAMED.iter().filter(|version| **version >= self.oldest);
        let named = named.map(|(major, minor)| format!("python{major}.{minor}"));
        let (mut old, mut missing) = (Vec::new(), Vec::new());
        for name in std::iter::once(FIRST.to_owned()).chain(named) {
            let Some(program) = self.look_up(&name) else {
                missing.push(name);
                continue;
            };
            let (version, path) = self.ask(&name, &program, command(&program), interrupts)?;
            if version < self.oldest {
                old.push((name, version));
            } else if self.is_usable(&path) {
                return Ok(Python { path, version });
            } else {
                let named = path;
                return Err(Unavailable::Refused(Problem::NotUsable { name, named }));
            }
        }
        let left_out = missing.iter().find_map(|name| self.left_out(name));
        Err(Unavailable::Refused(Problem::NoneFits {
            old,
            missing,
            left_out,
        }))
    }

    fn whole_path(&self) -> &OsStr {
        self.path.unwrap_or(OsStr::new(DEFAULT_PATH))
    }

    /// The file for `name` outside the folders. One that cannot be executed counts when there is no
    /// other: it is there, and starting it says what is wrong.
    fn look_up(&self, name: &str) -> Option<PathBuf> {
        let path = trusted_path(Some(self.whole_path()), self.folders);
        found(&path_for(name.as_ref(), path, self.folders)?, name)
    }

    fn left_out(&self, name: &str) -> Option<PathBuf> {
        found(self.whole_path(), name)
    }

    fn ask(
        &self,
        name: &str,
        program: &Path,
        command: Command,
        interrupts: &Interrupts,
    ) -> Result<(Version, PathBuf), Unavailable> {
        let (name, program) = (name.to_owned(), program.to_owned());
        let command = command.args(["-I", "-B", "-c", PROBE]).timeout(self.limit);
        let answer = command.run(interrupts).map_err(|error| match error {
            Error::Start(StartError {
                part: StartPart::Program,
                error,
            }) if error.raw_os_error().is_some() => Unavailable::Refused(Problem::NotStarted {
                name: name.clone(),
                program: program.clone(),
                error,
            }),
            error => Unavailable::Error(error),
        })?;
        Err(Unavailable::Refused(if answer.timed_out {
            let limit = self.limit;
            Problem::TooSlow {
                name,
                program,
                limit,
            }
        } else if let Some(told) = parse(&answer.stdout).filter(|_| answer.success()) {
            return Ok(told);
        } else {
            Problem::NoVersion {
                name,
                program,
                answer,
            }
        }))
    }

    /// An absolute path of a program outside the folders. The folder counts and the file that it
    /// leads to, so a virtual environment of the repository is not used either.
    fn is_usable(&self, file: &Path) -> bool {
        let is_outside = |path: &Path| !leads_into(path, self.folders);
        file.is_absolute()
            && file.is_file()
            && sys_access::executable(file).unwrap_or(false)
            && is_outside(file)
            && file.parent().is_some_and(is_outside)
    }
}

/// `shutil.which(name)`, else the first file with the name. A folder is none.
fn found(path: &OsStr, name: &str) -> Option<PathBuf> {
    let program: Option<OsString> = which(Some(path.to_owned()), name).ok().flatten();
    program.map(PathBuf::from).or_else(|| {
        let folders = path.as_bytes().split(|byte| *byte == b':');
        folders
            .map(|folder| Path::new(OsStr::from_bytes(folder)).join(name))
            .find(|file| file.exists() && !file.is_dir())
    })
}

fn parse(answer: &[u8]) -> Option<(Version, PathBuf)> {
    let end = answer.iter().position(|byte| *byte == b'\n')?;
    let (major, minor) = std::str::from_utf8(&answer[..end]).ok()?.split_once('.')?;
    let path = PathBuf::from(OsStr::from_bytes(&answer[end + 1..]));
    Some(((major.parse().ok()?, minor.parse().ok()?), path))
}

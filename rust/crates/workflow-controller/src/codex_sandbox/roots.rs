//! The folders that the sandbox makes readable, and the refusal of one that would open the job, a
//! credential or the operator's home.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{
    oserror, path_text, py_exists, py_is_file, py_normalize, py_parent, py_path_sort_key,
    py_realpath,
};
use workflow_core::temp::py_abspath;

use super::{string, Role, SandboxLayout};
use crate::functional_review::Interpreter;
use crate::review::{interpreter_dir, refuse, Result, ReviewError};
use crate::runtime::{self, path_repr, raw_text, relative_to};

/// The folders of the system that the profile makes readable, when they exist.
pub const SYSTEM_READ_DIRS: [&str; 6] = ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc"];

/// What runs the stand-ins of `gh`, `claude`, `codex` and `ssh` in the sandbox.
#[derive(Clone, Copy, Debug)]
pub struct StandIns<'a> {
    pub interpreter: Interpreter<'a>,
    /// The folders that the interpreter needs besides its own: `sys.prefix` and `sys.base_prefix` of a
    /// Python. The Controller's own program needs none.
    pub prefixes: &'a [&'a Path],
}

impl StandIns<'_> {
    /// The interpreter's file, links resolved.
    pub(super) fn program(&self) -> Result<PathBuf, WorkflowError> {
        py_realpath(Path::new(self.interpreter.python))
    }

    /// The folder of the program and the prefixes, links resolved.
    fn roots(&self) -> Result<Vec<PathBuf>, WorkflowError> {
        let mut roots = vec![py_parent(&self.program()?)];
        for prefix in self.prefixes {
            roots.push(py_realpath(prefix)?);
        }
        Ok(roots)
    }
}

fn refused_text(message: String, text: &OsStr) -> ReviewError {
    let entry = string(raw_text(Path::new(text)));
    refuse(message, vec![("check", string("path")), ("entry", entry)])
}

/// `value` as a basic string of TOML. One with a quote, a backslash or a control character, or that is
/// not UTF-8, refuses, so nothing in it needs an escape.
pub fn toml_string(value: &OsStr) -> Result<String> {
    let is_plain = |c: char| !matches!(c, '"' | '\\' | '\0'..='\x1f' | '\x7f');
    match value.to_str().filter(|text| text.chars().all(is_plain)) {
        Some(text) => Ok(format!("\"{text}\"")),
        None => {
            let shown = path_repr(value);
            let message = format!("the value {shown} cannot be written into the sandbox profile");
            Err(refused_text(message, value))
        }
    }
}

/// The same of a path, which must also be absolute.
pub fn quoted_path(path: &Path) -> Result<String> {
    let path = py_normalize(path);
    if !path.is_absolute() {
        let message = format!("the path {} is not absolute", path_repr(path.as_os_str()));
        return Err(refused_text(message, path.as_os_str()));
    }
    toml_string(path.as_os_str())
}

/// `Path(os.path.abspath(path))`
fn absolute(path: &Path) -> Result<PathBuf, WorkflowError> {
    let path = py_abspath(&py_normalize(path)).map_err(|e| oserror(&e, None, None))?;
    Ok(py_normalize(&path))
}

/// Python's `==` of two paths: unlike that of `Path`, it tells `//a` from `/a`.
fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str() == b.as_os_str()
}

/// The absolute path as it is written, and the one with its links resolved when that differs.
pub fn forms(path: &Path) -> Result<Vec<PathBuf>, WorkflowError> {
    let mut forms = vec![absolute(path)?];
    match py_realpath(path) {
        Ok(resolved) if !same(&resolved, &forms[0]) => forms.push(resolved),
        Err(error) if !error.is_a("OSError") => return Err(error),
        _ => {}
    }
    Ok(forms)
}

/// Whether `inner` is `outer` or lies below it, by the text of the two absolute paths.
pub fn contains(outer: &Path, inner: &Path) -> bool {
    relative_to(inner, outer).is_some()
}

/// The root of the package that holds `target`, the resolved program of Codex: the nearest folder with a
/// `package.json` below the nearest `node_modules`, else the program's own folder. So a `package.json`
/// above a program that is in no package is never found.
pub fn package_root(target: &Path) -> PathBuf {
    let own = py_parent(target);
    let is_modules = |folder: &&Path| folder.file_name() == Some(OsStr::new("node_modules"));
    if !own.ancestors().any(|folder| is_modules(&folder)) {
        return own;
    }
    let mut package = own.ancestors().take_while(|folder| !is_modules(folder));
    let root = package.find(|folder| py_is_file(&folder.join("package.json")));
    root.map(Path::to_owned).unwrap_or(own)
}

/// What the sandbox needs to start Codex: the folder of `binary`, that of its target, the package of the
/// target and the folder of its interpreter.
pub fn codex_install_roots(binary: &Path) -> Result<Vec<PathBuf>, WorkflowError> {
    let target = py_realpath(binary)?;
    let mut roots = vec![
        py_parent(&py_normalize(binary)),
        py_parent(&target),
        package_root(&target),
    ];
    roots.extend(interpreter_dir(binary));
    Ok(roots)
}

/// Refuses a readable folder that is or holds the job, the runtime root, the private Codex home or the
/// operator's home, that lies in the scratch folder or the private home, or that is `/`. A tree that is
/// written counts too, both ways. Both forms of each path count. Without `operator_home` it is that of
/// the current user.
pub fn check_roots<R: Role>(
    layout: &SandboxLayout<R>,
    roots: &[PathBuf],
    operator_home: Option<&Path>,
) -> Result<()> {
    let home = match operator_home {
        Some(home) => py_normalize(home),
        None => runtime::home()?,
    };
    let codex_home = layout.codex_home();
    let tree = R::WRITES_TREE.then(|| ("the worktree", layout.tree()));
    let mut protected = vec![("the job folder", layout.base())];
    protected.extend(tree.clone());
    protected.extend([
        ("the runtime root", layout.runtime_root().to_owned()),
        ("the Codex home", codex_home.clone()),
        ("the operator's home", home),
    ]);
    let with_forms = |(what, path): (&'static str, PathBuf)| {
        forms(&path).map(|forms| (what, path_text(&path), forms))
    };
    let protected = protected.into_iter().map(with_forms);
    let protected = protected.collect::<Result<Vec<_>, _>>()?;
    let mut closed = Vec::from_iter(tree);
    closed.extend([
        ("the scratch area", layout.scratch()),
        ("the Codex home", codex_home),
    ]);
    let closed = closed.into_iter().map(with_forms);
    let closed = closed.collect::<Result<Vec<_>, _>>()?;
    for root in roots {
        let shown = path_text(root);
        let refused = |why: String| {
            let evidence = vec![
                ("check", string("roots")),
                ("entry", string(shown.as_str())),
            ];
            Err(refuse(format!("the readable root {shown} {why}"), evidence))
        };
        for form in forms(root)? {
            if same(&form, Path::new("/")) {
                return refused("is the filesystem root".to_owned());
            }
            for (what, path, forms) in &protected {
                if forms.iter().any(|inner| contains(&form, inner)) {
                    return refused(format!("contains {what} ({path})"));
                }
            }
            for (what, _, forms) in &closed {
                if forms.iter().any(|outer| contains(outer, &form)) {
                    return refused(format!("lies inside {what}"));
                }
            }
        }
    }
    Ok(())
}

/// Every folder that the sandbox makes readable besides the tree, each once and in order: those of the
/// system that exist, of Codex, of what runs the stand-ins, the stand-ins themselves and `extra`.
/// [`check_roots`] has accepted them.
pub fn readable_roots<R: Role>(
    layout: &SandboxLayout<R>,
    binary: &Path,
    stand_ins: &StandIns,
    extra: &[PathBuf],
    system_dirs: &[&str],
    operator_home: Option<&Path>,
) -> Result<Vec<PathBuf>> {
    let system = system_dirs.iter().map(PathBuf::from);
    let mut roots: Vec<PathBuf> = system.filter(|folder| py_exists(folder)).collect();
    roots.extend(codex_install_roots(binary)?);
    roots.extend(stand_ins.roots()?);
    roots.push(layout.bin());
    roots.extend(extra.iter().cloned());
    let absolute = roots.iter().map(|root| absolute(root));
    let mut roots = absolute.collect::<Result<Vec<_>, _>>()?;
    roots.sort_by_cached_key(|root| py_path_sort_key(root));
    roots.dedup_by(|a, b| same(a, b));
    check_roots(layout, &roots, operator_home)?;
    Ok(roots)
}

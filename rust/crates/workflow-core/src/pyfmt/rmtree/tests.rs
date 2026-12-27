use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, FileTypeExt, PermissionsExt};
use std::process::Command;

use serde_json::{json, Value};

use super::*;
use crate::testdir::TestDir;

type Hook = Box<dyn FnMut(&Path)>;

thread_local! {
    static CHECKED: RefCell<Option<Hook>> = const { RefCell::new(None) };
    static WITHOUT_PROC: Cell<bool> = const { Cell::new(false) };
}

/// Called with each folder of a walk between its `lstat` and its `open`.
pub(crate) fn checked(path: &Path) {
    CHECKED.with_borrow_mut(|hook| {
        if let Some(hook) = hook {
            hook(path);
        }
    });
}

pub(super) fn without_proc() -> bool {
    WITHOUT_PROC.get()
}

/// Runs `body` with `hook` at each folder.
pub(crate) fn with_hook<T>(hook: impl FnMut(&Path) + 'static, body: impl FnOnce() -> T) -> T {
    CHECKED.set(Some(Box::new(hook)));
    let done = body();
    CHECKED.set(None);
    done
}

/// Runs `body` as if `/proc` were not mounted.
pub(crate) fn with_no_proc<T>(body: impl FnOnce() -> T) -> T {
    WITHOUT_PROC.set(true);
    let done = body();
    WITHOUT_PROC.set(false);
    done
}

fn hooked(path: &Path, how: &str, hook: impl FnMut(&Path) + 'static) -> Result<(), WorkflowError> {
    with_hook(hook, || run(path, how))
}

fn run(path: &Path, how: &str) -> Result<(), WorkflowError> {
    match how {
        "ignore" => {
            rmtree_ignore_errors(path);
            Ok(())
        }
        "path" => rmtree(path, Argument::PathObject),
        _ => rmtree(path, Argument::Str),
    }
}

pub(crate) fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What is at `path` and below it, without following a link: `null`, a kind, or the entries of a
/// folder by the hex of their names (`"?"` for a folder that cannot be listed). `open` first
/// gives every folder the mode 0700.
pub(crate) fn snapshot(path: &Path, open: bool) -> Value {
    let Ok(info) = fs::symlink_metadata(path) else {
        return Value::Null;
    };
    if !info.is_dir() {
        let kind = info.file_type();
        return json!(if kind.is_symlink() {
            "link"
        } else if kind.is_fifo() {
            "fifo"
        } else {
            "file"
        });
    }
    if open {
        chmod(path, 0o700);
    }
    let Ok(entries) = fs::read_dir(path) else {
        return json!("?");
    };
    let entries: BTreeMap<String, Value> = entries
        .map(|entry| entry.unwrap().file_name())
        .map(|name| (hex(name.as_bytes()), snapshot(&path.join(&name), open)))
        .collect();
    json!(entries)
}

fn outcome(done: Result<(), WorkflowError>) -> Value {
    match done {
        Ok(()) => Value::Null,
        Err(error) => json!([error.class(), error.message()]),
    }
}

/// True after a loud message when `python3` is not the reference (a failure in CI).
fn skip_without_python() -> bool {
    let check = "import sys; sys.exit(sys.version_info[:2] != (3, 14))";
    let found = Command::new("python3").args(["-c", check]).status();
    if found.is_ok_and(|status| status.success()) {
        return false;
    }
    let ci = std::env::var("CI").as_deref() == Ok("true");
    assert!(!ci, "CI is true but python3 is not 3.14");
    eprintln!("SKIP: python3 is not 3.14");
    true
}

/// Runs `body` after [`PRELUDE`]; it prints one JSON document.
fn python(body: &str, base: &Path) -> Value {
    let out = Command::new("python3")
        .args(["-I", "-B", "-c", &format!("{PRELUDE}\n{body}")])
        .arg(base)
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{errors}");
    // the two sides work in sibling folders
    let text = String::from_utf8(out.stdout).unwrap();
    serde_json::from_str(&text.replace("/py/", "/rs/")).unwrap()
}

const PRELUDE: &str = r#"
import json, os, pathlib, random, shutil, stat, sys
BASE = sys.argv[1]

def snapshot(path, open_up):
    try:
        mode = os.lstat(path).st_mode
    except OSError:
        return None
    if not stat.S_ISDIR(mode):
        return 'link' if stat.S_ISLNK(mode) else 'fifo' if stat.S_ISFIFO(mode) else 'file'
    if open_up:
        os.chmod(path, 0o700)
    try:
        names = os.listdir(path)
    except OSError:
        return '?'
    return {os.fsencode(n).hex(): snapshot(os.path.join(path, n), open_up) for n in names}

real_open = os.open
def hooked(path, how, hook):
    # shutil opens nothing but folders, by their names
    def opening(name, *args, **kwargs):
        hook(name)
        return real_open(name, *args, **kwargs)
    os.open = opening
    try:
        if how == 'ignore':
            shutil.rmtree(pathlib.Path(path), ignore_errors=True)
        else:
            shutil.rmtree(pathlib.Path(path) if how == 'path' else path)
    except OSError as error:
        return [type(error).__name__, str(error)]
    finally:
        os.open = real_open
"#;

/// Trees of files, links, FIFOs and folders of several modes under odd names. Before each folder
/// is opened, and at the end, both sides have removed the same entries, so the order is the same;
/// and the exception is the same.
#[test]
fn generated_trees_are_removed_as_python_removes_them() {
    if skip_without_python() {
        return;
    }
    let base = TestDir::new("rmtree-generated");
    let expected = python(
        r#"
NAMES = [b'a', b'b c', b"it's", b'"q\'', b'\xc3\xa9', b'\xff\x01', b'-rf', b'new\nline', b'...',
         b'\xe2\x80\xa8', b'back\\slash', b'n' * 255] + [b'f%d' % i for i in range(9)]

def build(path, rnd, depth, base):
    os.mkdir(path)
    for name in rnd.sample(NAMES, rnd.randint(0, 6)):
        child = os.path.join(path, name)
        kind = rnd.random()
        if kind < .45 and depth:
            build(child, rnd, depth - 1, base)
        elif kind < .7:
            open(child, 'w').close()
            os.chmod(child, rnd.choice([0, 0o400, 0o644]))
        elif kind < .8:
            os.mkfifo(child)
        else:
            os.symlink(rnd.choice([base + b'/kept', b'nowhere', b'.', name]), child)
    os.chmod(path, rnd.choice([0o700] * 12 + [0, 0o300, 0o400, 0o500, 0o555]))

results = []
for number in range(240):
    how = ['path', 'str', 'ignore'][number % 3]
    for side in ('rs', 'py'):
        case = f'{BASE}/{side}/{number}'
        os.makedirs(case + '/kept/folder')
        open(case + '/kept/folder/file', 'w').close()
        build(os.fsencode(case + '/top'), random.Random(number), 4, os.fsencode(case))
    steps = []
    error = hooked(case + '/top', how, lambda name: steps.append(snapshot(case, False)))
    results.append([how, error, steps, snapshot(case, True)])
print(json.dumps(results))
"#,
        &base,
    );
    let expected = expected.as_array().unwrap();
    let mut errors = 0;
    for (number, expected) in expected.iter().enumerate() {
        let case = base.join(format!("rs/{number}"));
        let how = expected[0].as_str().unwrap();
        let steps = Rc::new(RefCell::new(Vec::new()));
        let (seen, at) = (Rc::clone(&steps), case.clone());
        let done = hooked(&case.join("top"), how, move |_| {
            seen.borrow_mut().push(snapshot(&at, false));
        });
        errors += usize::from(done.is_err());
        let steps = steps.take();
        let found = json!([how, outcome(done), steps, snapshot(&case, true)]);
        assert_eq!(&found, expected, "tree {number}");
    }
    assert!(expected.len() == 240 && errors > 20, "{errors}");
}

/// A folder that becomes something else after its `lstat`, at the top and below it.
#[test]
fn an_entry_that_changes_its_kind_ends_as_in_python() {
    if skip_without_python() {
        return;
    }
    let base = TestDir::new("rmtree-changed");
    let expected = python(
        r#"
KINDS = ['link', 'dangling', 'loop', 'link to a file', 'file', 'fifo', 'folder', 'absent',
         'locked', 'locked link']

def change(at, case, kind):
    if kind == 'locked':
        return os.chmod(at, 0)
    os.rename(at, case + '/moved')
    if kind == 'link': os.symlink(case + '/other', at)
    if kind == 'dangling': os.symlink('nowhere', at)
    if kind == 'loop': os.symlink(at, at)
    if kind == 'link to a file': os.symlink(case + '/other/file', at)
    if kind == 'file': open(at, 'w').close()
    if kind == 'fifo': os.mkfifo(at)
    if kind == 'folder': os.rename(case + '/other', at)
    if kind == 'locked link':
        os.chmod(case + '/other', 0)
        os.symlink(case + '/other', at)

results = []
for kind in KINDS:
    for where in ('top', 'top/b'):
        for how in ('path', 'str', 'ignore'):
            for side in ('rs', 'py'):
                case = f'{BASE}/{side}/{len(results)}'
                for folder in ('other/folder', 'top/a', 'top/b/c', 'top/d'):
                    os.makedirs(f'{case}/{folder}')
                for file in ('other/file', 'other/folder/file', 'top/file', 'top/b/c/file'):
                    open(f'{case}/{file}', 'w').close()
            at = f'{case}/{where}'
            def hook(name):
                if os.path.basename(name) == os.path.basename(at):
                    change(at, case, kind)
            error = hooked(case + '/top', how, hook)
            results.append([kind, where, how, error, snapshot(case, True)])
print(json.dumps(results))
"#,
        &base,
    );
    let expected = expected.as_array().unwrap();
    assert_eq!(expected.len(), 60);
    for (number, expected) in expected.iter().enumerate() {
        let case = base.join(format!("rs/{number}"));
        let [kind, at, how] = [0, 1, 2].map(|i| expected[i].as_str().unwrap().to_owned());
        let (at, other, change) = (case.join(at), case.join("other"), kind.clone());
        let moved = case.join("moved");
        let done = hooked(&case.join("top"), &how, move |path| {
            if path != at {
                return;
            }
            if change == "locked" {
                return chmod(&at, 0);
            }
            fs::rename(&at, &moved).unwrap();
            match change.as_str() {
                "link" => symlink(&other, &at).unwrap(),
                "dangling" => symlink("nowhere", &at).unwrap(),
                "loop" => symlink(&at, &at).unwrap(),
                "link to a file" => symlink(other.join("file"), &at).unwrap(),
                "file" => fs::write(&at, "").unwrap(),
                "fifo" => assert!(Command::new("mkfifo").arg(&at).status().unwrap().success()),
                "folder" => fs::rename(&other, &at).unwrap(),
                "locked link" => {
                    chmod(&other, 0);
                    symlink(&other, &at).unwrap();
                }
                _ => assert_eq!(change, "absent"),
            }
        });
        let found = json!([kind, expected[1], how, outcome(done), snapshot(&case, true)]);
        assert_eq!(&found, expected);
    }
}

/// The one change that ends otherwise than in CPython, which empties the moved folder.
#[test]
fn a_folder_replaced_by_a_link_to_itself_is_refused() {
    let base = TestDir::new("rmtree-moved");
    let (at, moved) = (base.join("top/a"), base.join("moved"));
    fs::create_dir_all(at.join("folder")).unwrap();
    let (from, to) = (at.clone(), moved.clone());
    let error = hooked(&base.join("top"), "path", move |path| {
        if path == from {
            fs::rename(&from, &to).unwrap();
            symlink(&to, &from).unwrap();
        }
    })
    .unwrap_err();
    let message = format!("[Errno None] None: '{}'", at.display());
    assert_eq!((error.class(), error.message()), ("OSError", &*message));
    assert!(moved.join("folder").is_dir());
}

/// Nests `levels` folders named `name` below `top`; the last one, open.
pub(crate) fn nest(top: &Path, name: &str, levels: usize) -> File {
    fs::create_dir(top).unwrap();
    let mut held = File::open(top).unwrap();
    for _ in 0..levels {
        let next = fd_path(&held).join(name);
        fs::create_dir(&next).unwrap();
        held = File::open(next).unwrap();
    }
    held
}

#[test]
fn a_path_longer_than_path_max_is_removed_and_named() {
    let base = TestDir::new("rmtree-long");
    let top = base.join("top");
    let name = "d".repeat(100);
    let last = nest(&top, &name, 45);
    fs::write(fd_path(&last).join("file"), "").unwrap();
    last.set_permissions(fs::Permissions::from_mode(0o500))
        .unwrap();
    // root ignores the mode
    if fs::write(fd_path(&last).join("probe"), "").is_err() {
        let error = rmtree(&top, Argument::PathObject).unwrap_err();
        let path = format!("{}{}", top.display(), format!("/{name}").repeat(45));
        let message = format!("[Errno 13] Permission denied: '{path}'");
        assert_eq!(
            (error.class(), error.message()),
            ("PermissionError", &*message)
        );
    }
    last.set_permissions(fs::Permissions::from_mode(0o700))
        .unwrap();
    rmtree(&top, Argument::PathObject).unwrap();
    assert!(!top.exists());
}

#[test]
fn a_deep_tree_needs_one_descriptor_per_level() {
    let base = TestDir::new("rmtree-deep");
    let top = base.join("top");
    drop(nest(&top, "d", 300));
    let count = |id: &Path| {
        let own = fs::read_dir("/proc/self/fd").unwrap();
        own.filter(|fd| {
            fs::read_link(fd.as_ref().unwrap().path()).is_ok_and(|to| to.starts_with(id))
        })
        .count()
    };
    let most = Rc::new(Cell::new(0));
    let (seen, id) = (Rc::clone(&most), top.clone());
    hooked(&top, "path", move |_| seen.set(seen.get().max(count(&id)))).unwrap();
    assert_eq!((most.get(), count(&top)), (300, 0));
    assert!(!top.exists());
}

#[test]
fn a_str_path_is_normalised() {
    let base = TestDir::new("rmtree-str");
    fs::create_dir(base.join("folder")).unwrap();
    symlink("folder", base.join("link")).unwrap();
    let shown = base.display();
    let remove = |text: String| rmtree(Path::new(&text), Argument::Str);
    let error = remove(format!("{shown}//./link/")).unwrap_err();
    assert_eq!(
        error.message(),
        format!("[Errno None] None: '{shown}/link'")
    );
    remove(format!("{shown}//./folder/")).unwrap();
    assert!(!base.join("folder").exists());
}

#[test]
fn without_proc_nothing_is_removed() {
    let base = TestDir::new("rmtree-no-proc");
    let top = base.join("top");
    fs::create_dir_all(top.join("folder")).unwrap();
    fs::write(top.join("file"), "").unwrap();
    let before = snapshot(&top, false);
    let (link, empty) = (base.join("link"), base.join("empty"));
    symlink(&top, &link).unwrap();
    fs::create_dir(&empty).unwrap();
    rmtree_ignore_errors(&link);
    let error = with_no_proc(|| {
        rmtree_ignore_errors(&top);
        rmtree_ignore_errors(&empty);
        rmtree_ignore_errors(&base.join("absent"));
        rmtree(&top, Argument::PathObject).unwrap_err()
    });
    let note = format!(
        "temporary folders were left, because /proc/self/fd is not available: '{}'",
        top.display()
    );
    assert_eq!((left_note(), left_note()), (Some(note), None));
    assert!(!empty.exists());
    assert_eq!(
        (error.class(), error.message()),
        (
            "OSError",
            &*format!(
                "cannot remove PosixPath('{}'): /proc/self/fd is not available",
                top.display()
            )
        )
    );
    assert_eq!(snapshot(&top, false), before);
}

//! What no parity case of `install` can show: where a Ctrl-C is looked for.

use workflow_pyvalue::value::{dumps_with, DumpOptions};

use super::*;
use crate::package::mkdtemp;
use crate::release::STATE_TEMPLATES;

const NOW: Option<&str> = Some("2000-01-01T00:00:00Z");

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        os::rmtree_ignore_errors(&self.0);
    }
}

impl Scratch {
    /// An empty repository `t`, and the releases `one` and `two`: each has a file of its own.
    fn new() -> Self {
        let scratch = Scratch(mkdtemp(b"wm-install-", &std::env::temp_dir()).unwrap());
        fs::create_dir_all(scratch.target().join(".git")).unwrap();
        for name in ["one", "two"] {
            scratch.make_release(name);
        }
        scratch
    }

    fn target(&self) -> PathBuf {
        self.0.join("t")
    }

    fn make_release(&self, name: &str) {
        let root = self.0.join(name);
        fs::create_dir(&root).unwrap();
        let listed = |target: &str| {
            let location = target.replace('/', "_");
            fs::write(root.join(&location), format!("{name}\n")).unwrap();
            entry([
                ("target_path", string(target)),
                ("location", string(&location)),
                ("sha256", string(&sha256(format!("{name}\n").as_bytes()))),
                ("size", Value::int(4)),
                ("executable", Value::Bool(false)),
                ("category", string("distribution")),
            ])
        };
        let artifacts = ["both", name].map(|name| listed(&format!("scripts/{name}")));
        let merged = [GITIGNORE_TEMPLATE, CLAUDE_TEMPLATE];
        let templates = STATE_TEMPLATES.iter().chain(&merged).map(|t| listed(t));
        let manifest = entry([
            ("workflow_version", string(name)),
            ("upstream", Value::Dict(Vec::new())),
            ("artifacts", Value::List(artifacts.into())),
            ("templates", Value::List(templates.collect())),
        ]);
        let text = dumps_with(&manifest, &DumpOptions::INDENT2).unwrap();
        fs::write(root.join("manifest.json"), text).unwrap();
    }

    fn release(&self, name: &str) -> Release {
        Release::new(&self.0.join(name)).unwrap()
    }

    fn bootstrap(&self, interrupts: &Interrupts) -> Result<Installation> {
        let release = &self.release("one");
        let from = Origin {
            release,
            source: &Value::None,
        };
        bootstrap(&self.target(), from, "full", false, NOW, interrupts)
    }

    fn update(&self, interrupts: &Interrupts) -> Result<Installation> {
        let release = &self.release("two");
        let from = Origin {
            release,
            source: &Value::None,
        };
        let done = update(&self.target(), from, None, false, NOW, interrupts);
        done.map(|(installation, _)| installation)
    }

    /// The files of the target.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let (mut found, mut folders) = (BTreeMap::new(), vec![self.target()]);
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    let data = fs::read(&path).unwrap();
                    found.insert(path, data);
                }
            }
        }
        found
    }
}

/// Every look for a Ctrl-C, its Git calls' included, stops `operation` with nothing changed.
/// Gives the number of looks.
fn looks_only_before<T: fmt::Debug>(
    scratch: &Scratch,
    operation: impl Fn(&Interrupts) -> Result<T>,
) -> u32 {
    let before = scratch.files();
    for press in 1.. {
        match operation(&Interrupts::at_checks(&[press])) {
            Err(InstallError::Interrupted) => assert_eq!(scratch.files(), before),
            done => {
                done.unwrap();
                assert!(press > 1);
                assert_ne!(scratch.files(), before);
                return press - 1;
            }
        }
    }
    unreachable!("an operation makes a finite number of looks")
}

#[test]
fn an_operation_looks_for_a_ctrl_c_only_before_it_changes_anything() {
    let scratch = Scratch::new();
    looks_only_before(&scratch, |i| scratch.bootstrap(i));
    looks_only_before(&scratch, |i| scratch.update(i));
    looks_only_before(&scratch, |i| uninstall(&scratch.target(), i));
}

#[test]
fn a_refusal_comes_before_a_ctrl_c() {
    // The last look of each operation is its own, the one before its first write.
    let other = Scratch::new();
    let bootstrap = looks_only_before(&other, |i| other.bootstrap(i));
    let update = looks_only_before(&other, |i| other.update(i));

    let scratch = Scratch::new();
    let own = scratch.target().join("scripts/one");
    fs::create_dir(own.parent().unwrap()).unwrap();
    fs::write(&own, "own").unwrap();
    let refused = scratch.bootstrap(&Interrupts::at_checks(&[bootstrap]));
    assert!(
        matches!(refused, Err(InstallError::Collision { .. })),
        "{refused:?}"
    );

    fs::remove_file(&own).unwrap();
    scratch.bootstrap(&Interrupts::never()).unwrap();
    fs::write(&own, "own").unwrap();
    let refused = scratch.update(&Interrupts::at_checks(&[update]));
    assert!(
        matches!(refused, Err(InstallError::Drift { .. })),
        "{refused:?}"
    );
}

#[test]
fn without_a_time_the_record_has_the_present() {
    let scratch = Scratch::new();
    let release = &scratch.release("one");
    let from = Origin {
        release,
        source: &Value::None,
    };
    let never = Interrupts::never();
    let done = bootstrap(&scratch.target(), from, "full", false, None, &never).unwrap();
    let Value::Str(stamp) = &done.installed_at else {
        panic!("{:?}", done.installed_at);
    };
    let shape: String = stamp.replace(|c: char| c.is_ascii_digit(), "0");
    assert_eq!(shape, "0000-00-00T00:00:00Z");
    assert_eq!(done.installed_at, done.updated_at);
}

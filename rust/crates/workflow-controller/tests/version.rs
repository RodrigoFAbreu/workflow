//! `version::package_version` against CPython's `importlib.metadata`, `email` and `csv` on generated
//! metadata. The other scenarios of `tests/test_version_authority.py` are the `c3-` parity cases.

#[path = "../../workflow-pyvalue/tests/python/mod.rs"]
mod python;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::json;
use workflow_controller::version::package_version;

/// A new directory, removed at the end, a failed assertion included.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wc-c3-version-{}-{n}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Scratch(dir.canonicalize().unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The body of Python's `package_version`, up to its last check.
const PACKAGE_VERSION: &str = r#"
import importlib.metadata, re
for root in CASES:
    try:
        owners = []
        for dist in importlib.metadata.distributions(path=[root]):
            name = dist.metadata.get("Name") if dist.metadata is not None else None
            if not name or re.sub(r"[-_.]+", "-", name).lower() != "workflow-controller":
                continue
            if any(f.as_posix() == "controller/__init__.py" for f in dist.files or []):
                owners.append(dist)
        if len(owners) != 1:
            out.append("%d distributions" % len(owners))
        else:
            out.append(["version", repr(owners[0].metadata.get("Version"))])
    except Exception as exc:
        out.append("%s: %s" % (type(exc).__name__, exc))
"#;

#[test]
fn metadata_and_record_are_read_as_python_reads_them() {
    if !python::available() {
        return;
    }
    let mut rng = python::Rng(3);
    let dir = Scratch::new();
    let metadata = "Metadata-Version: 2.1\nName: workflow-controller\nVersion: 1.2.3\n\nbody\n";
    let record = "controller/__init__.py,sha256=x,12\n\"a,b\",,\nx/y.py,,3\n";
    let in_metadata: Vec<char> = "\n\n\n\r\t  ::-_.nNVv1\u{a0}\u{2028}\u{1f}\u{1c}é\""
        .chars()
        .collect();
    let in_record: Vec<char> = "\n\n\r,,\"\"\"\"./ x1_+\u{2028}\u{0}\u{661}"
        .chars()
        .collect();
    let lines = [
        "Name: workflow-controller\n",
        "name:Workflow_Controller\n",
        "Version: 1.2.3\n",
        "VERSION:  2.0.0  \n",
        " folded\n",
        "\t\tdeeper\n",
        "        eight\n",
        " \n",
        "\n",
        "From somewhere\n",
        "From: x\n",
        ": no name\n",
        "no colon\n",
        "Nam\u{e9}: x\n",
        "\u{3000}x: y\n",
    ];
    let mut roots = Vec::new();
    for i in 0..3000 {
        let root = dir.0.join(i.to_string());
        let egg = rng.below(6) == 0;
        let kind = if egg { "egg" } else { "dist" };
        let info = root.join(format!("workflow_controller-1.{kind}-info"));
        std::fs::create_dir_all(root.join("controller")).unwrap();
        std::fs::write(root.join("controller/__init__.py"), "").unwrap();
        std::fs::create_dir(&info).unwrap();
        let text = match rng.below(3) {
            0 => metadata.to_owned(),
            1 => rng.mutate(metadata, &in_metadata),
            _ => (0..rng.below(9)).map(|_| *rng.pick(&lines)).collect(),
        };
        let name = if egg { "PKG-INFO" } else { "METADATA" };
        std::fs::write(info.join(name), text).unwrap();
        let (name, base) = match (egg, rng.below(2)) {
            (false, _) => ("RECORD", record),
            (true, 0) => ("SOURCES.txt", "setup.py\ncontroller/__init__.py\n"),
            (true, _) => (
                "installed-files.txt",
                "../controller/__init__.py\nPKG-INFO\n",
            ),
        };
        // `resolve` of a name with a NUL raises, with another text than `str(path)`.
        let alphabet = if egg {
            &in_record[..17]
        } else {
            &in_record[..]
        };
        let text = match rng.below(3) {
            0 => base.to_owned(),
            _ => rng.mutate(base, alphabet),
        };
        std::fs::write(info.join(name), text).unwrap();
        roots.push(root);
    }
    let cases: Vec<_> = roots.iter().map(|root| json!(root)).collect();
    let expected = python::answers(PACKAGE_VERSION, &cases);
    let mut differences = Vec::new();
    for (root, expected) in roots.iter().zip(expected) {
        let ours = package_version(root);
        let ours = ours.map_err(|e| format!("{}: {}", e.class(), e.message()));
        let shown = root.display();
        let same = match (&expected, &ours) {
            (serde_json::Value::Array(version), Ok(ours)) => version[1] == format!("'{ours}'"),
            (serde_json::Value::Array(version), Err(ours)) => {
                let place = "the workflow-controller distribution metadata Version in";
                let version = version[1].as_str().unwrap();
                *ours == format!("ValueError: {place} {shown} is {version}, not MAJOR.MINOR.PATCH")
            }
            (expected, Err(ours)) => {
                let expected = expected.as_str().unwrap();
                match expected.strip_suffix(" distributions") {
                    Some(n) => ours.starts_with(&format!(
                        "ValueError: {shown} holds {n} workflow-controller distributions "
                    )),
                    None => ours == expected,
                }
            }
            _ => false,
        };
        if !same {
            differences.push(format!("{shown}: {expected} but {ours:?}"));
        }
    }
    python::report(roots.len(), &differences);
}

#[test]
fn an_overlong_field_is_refused_as_by_csv() {
    let dir = Scratch::new();
    let info = dir.0.join("workflow_controller-1.dist-info");
    std::fs::create_dir(&info).unwrap();
    std::fs::write(
        info.join("METADATA"),
        "Name: workflow-controller\nVersion: 1.2.3\n",
    )
    .unwrap();
    for (length, class) in [(131_072, "ValueError"), (131_073, "Error")] {
        std::fs::write(info.join("RECORD"), "x".repeat(length)).unwrap();
        assert_eq!(package_version(&dir.0).unwrap_err().class(), class);
    }
}

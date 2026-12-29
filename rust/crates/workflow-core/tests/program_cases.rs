//! The cases that the Workflow, the Workflow Manager and the Workflow Controller share for the look-up of
//! a program and for the variables that it gets: `data/program_cases.json`, as the Python programs have it.

mod scene;

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use scene::write_program;
use serde_json::Value;
use workflow_core::git_environment::is_kept;
use workflow_core::programs::{path_for, program_for, repository_folders, trusted_path};
use workflow_core::pyfmt::os::py_realpath;
use workflow_core::pyfmt::shutil::which;

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn items(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}

impl Folder {
    fn new(layout: &Value) -> Folder {
        let name = format!("wf-program-cases-{}", std::process::id());
        let top = std::env::temp_dir().canonicalize().unwrap().join(name);
        let _ = std::fs::remove_dir_all(&top);
        let folder = Folder(top);
        for name in items(&layout["folders"]) {
            std::fs::create_dir_all(folder.at(text(name))).unwrap();
        }
        for (name, content) in layout["files"].as_object().unwrap() {
            std::fs::write(folder.at(name), folder.filled(text(content))).unwrap();
        }
        for name in items(&layout["programs"]) {
            write_program(&folder.at(text(name)), "#!/bin/sh\n");
        }
        for link in items(&layout["links"]) {
            symlink(text(&link[1]), folder.at(text(&link[0]))).unwrap();
        }
        folder
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn filled(&self, content: &str) -> String {
        content.replace("{top}", self.0.to_str().unwrap())
    }

    /// The folders of the place of a case, which always has a home folder.
    fn folders(&self, case: &Value) -> Vec<PathBuf> {
        let home = case["home"].as_str().unwrap_or("plain");
        std::env::set_var("HOME", self.at(home));
        repository_folders(&py_realpath(&self.at(text(&case["place"]))).unwrap())
    }

    fn path(&self, value: &Value) -> Option<OsString> {
        value.as_str().map(|path| self.filled(path).into())
    }
}

/// One test, because it sets `HOME`.
#[test]
fn the_shared_cases_hold() {
    let cases = include_str!("data/program_cases.json");
    let cases: Value = serde_json::from_str(cases).unwrap();
    let folder = Folder::new(&cases["layout"]);
    for case in items(&cases["folders"]) {
        let found: BTreeSet<PathBuf> = folder.folders(case).into_iter().collect();
        let own = found.into_iter().filter(|it| it.starts_with(&folder.0));
        let wanted = items(&case["is"]).iter().map(|name| folder.at(text(name)));
        let wanted: BTreeSet<PathBuf> = wanted.collect();
        assert_eq!(own.collect::<BTreeSet<_>>(), wanted, "{case}");
    }
    for case in items(&cases["path"]) {
        let path = folder.path(&case["path"]);
        let kept = trusted_path(path.as_deref(), &folder.folders(case));
        assert_eq!(kept, folder.path(&case["is"]), "{case}");
    }
    let tool = OsStr::new("tool");
    for case in items(&cases["program"]) {
        let folders = folder.folders(case);
        let path = folder.path(&case["path"]);
        let path = trusted_path(path.as_deref(), &folders);
        let found = which(path_for(tool, path.clone(), &folders), "tool").unwrap();
        let wanted = case["is"].as_str().map(|name| folder.at(name));
        assert_eq!(found.as_deref().map(Path::new), wanted.as_deref(), "{case}");
        let is_named = program_for(tool, path.as_ref(), &folders) != tool;
        assert_eq!(is_named, case["options"].as_bool().unwrap(), "{case}");
    }
    for (names, stays) in [("kept", true), ("not_kept", false)] {
        for name in items(&cases[names]) {
            assert_eq!(is_kept(text(name).as_bytes()), stays, "{name}");
        }
    }
}

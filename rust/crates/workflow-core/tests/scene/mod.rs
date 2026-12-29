//! A repository with a linked worktree, both with programs of their own, and the ways in which
//! `PATH` can lead to those programs.

#![allow(dead_code)] // not every test file uses all of it

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The programs that the Workflow starts by their names.
pub const PROGRAMS: [&str; 7] = ["git", "gh", "python3", "tar", "gzip", "mkdir", "zstd"];

pub struct Scene {
    base: PathBuf,
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

/// Write an executable script. Another process writes it: while this one has the file open, a child
/// that another test starts can have it too, and then the script cannot be run ("Text file busy").
pub fn write_program(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = writer.stdin.take().unwrap();
    stdin.write_all(text.as_bytes()).unwrap();
    drop(stdin);
    assert!(writer.wait().unwrap().success());
}

/// The ordinary `PATH`.
pub fn ordinary() -> OsString {
    std::env::var_os("PATH").unwrap()
}

impl Scene {
    /// `main` holds `files`, and `linked` is a worktree of it. Every program there writes its name
    /// down and fails.
    pub fn new(tag: &str, files: &[(&str, &str)]) -> Scene {
        let name = format!("wf-{tag}-{}", std::process::id());
        let base = std::env::temp_dir().canonicalize().unwrap().join(name);
        let _ = fs::remove_dir_all(&base);
        let scene = Scene { base };
        let main = scene.at("main");
        for (name, text) in files {
            write_program(&main.join(name), text);
        }
        let started = scene.at("started");
        for name in PROGRAMS {
            let text = format!(
                "#!/bin/sh\necho {name} >> '{}'\nexit 97\n",
                started.display()
            );
            write_program(&main.join("bin").join(name), &text);
            write_program(&main.join(name), &text);
        }
        scene.git(&["init", "-q", "-b", "main"]);
        scene.git(&["add", "."]);
        scene.git(&["commit", "-q", "-m", "one"]);
        scene.git(&["worktree", "add", "-q", "--detach", "../linked"]);
        let origin = "https://github.com/acme/widgets.git";
        scene.git(&["remote", "add", "origin", origin]);
        // Outside the repository: a link to the folder, and a folder of links to the programs.
        symlink(main.join("bin"), scene.at("folder")).unwrap();
        fs::create_dir(scene.at("links")).unwrap();
        for name in PROGRAMS {
            symlink(main.join(name), scene.at("links").join(name)).unwrap();
        }
        scene
    }

    pub fn at(&self, name: &str) -> PathBuf {
        self.base.join(name)
    }

    pub fn git(&self, args: &[&str]) -> String {
        let done = Command::new("git")
            .args(["-c", "user.name=a", "-c", "user.email=a@b"])
            .args(args)
            .current_dir(self.at("main"))
            .output()
            .unwrap();
        assert!(done.status.success(), "{args:?}: {done:?}");
        String::from_utf8(done.stdout).unwrap().trim().to_owned()
    }

    /// The entries that lead to the programs of the repository, for a command in `main` or `linked`.
    pub fn entries(&self) -> Vec<OsString> {
        let mut entries: Vec<OsString> = ["bin", "./bin", ""].map(OsString::from).into();
        let absolute = ["main/bin", "main", "linked/bin", "folder", "links"];
        entries.extend(absolute.map(|name| self.at(name).into_os_string()));
        entries
    }

    /// Which programs of the repository ran since the last call.
    pub fn started(&self) -> String {
        let file = self.at("started");
        let names = fs::read_to_string(&file).unwrap_or_default();
        let _ = fs::remove_file(file);
        names
    }
}

/// `entry` before `rest`.
pub fn first(entry: &OsStr, rest: &OsStr) -> OsString {
    [entry, rest].join(OsStr::new(":"))
}

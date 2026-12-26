use std::cell::Cell;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::process::Command;
use std::rc::Rc;

use super::*;
use crate::pyfmt::rmtree::tests::{chmod, nest, snapshot, with_hook, with_no_proc};
use crate::testdir::TestDir;

fn text(errors: &[u8]) -> String {
    String::from_utf8_lossy(errors).into_owned()
}

/// True after a loud message when `rm` is not the reference (a failure in CI).
fn skip_without_gnu_rm() -> bool {
    let version = Command::new("rm").arg("--version").output();
    if version.is_ok_and(|out| text(&out.stdout).contains("GNU coreutils")) {
        return false;
    }
    let ci = std::env::var("CI").as_deref() == Ok("true");
    assert!(!ci, "CI is true but rm is not that of GNU coreutils");
    eprintln!("SKIP: rm is not that of GNU coreutils");
    true
}

/// The messages of the real rm; its status goes with them.
fn gnu_rm(paths: &[&Path]) -> Vec<u8> {
    let out = Command::new("rm")
        .args(["-rf", "--"])
        .args(paths)
        .env("LC_ALL", "C.UTF-8")
        .env_remove("LANGUAGE")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(i32::from(!out.stderr.is_empty())));
    out.stderr
}

/// Fills `top` with files, links and folders of several modes; `seed` decides which.
fn build(top: &Path, seed: &mut u64, depth: u32) {
    let mut next = |below: u64| {
        *seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (*seed >> 33) % below
    };
    fs::create_dir(top).unwrap();
    for name in [
        "a",
        "b c",
        "it's",
        "\"q\"",
        "é",
        "new\nline",
        "-rf",
        "back\\slash",
    ] {
        let child = top.join(name);
        match next(8) {
            0..=2 if depth > 0 => build(&child, &mut next(u64::MAX), depth - 1),
            // never an empty folder: rm 8.32 passes over the entry after one that it cannot remove
            3 | 4 => fs::write(&child, "").unwrap(),
            5 => symlink(["../kept", ".", "nowhere"][next(3) as usize], &child).unwrap(),
            _ => {}
        }
    }
    fs::write(top.join("last"), "").unwrap();
    let modes = [0o700, 0o700, 0o700, 0o700, 0, 0o300, 0o400, 0o500];
    chmod(top, modes[next(8) as usize]);
}

#[test]
fn generated_trees_are_removed_as_rm_removes_them() {
    if skip_without_gnu_rm() {
        return;
    }
    let base = TestDir::new("rm-generated");
    let mut failed = 0;
    for number in 0..150 {
        let case = base.join(number.to_string());
        let mut outcomes = Vec::new();
        for rm in [gnu_rm, |paths: &[&Path]| rm_rf(paths, true)] {
            fs::create_dir_all(case.join("kept/folder")).unwrap();
            let (top, second) = (case.join("top"), case.join("second"));
            build(&top, &mut (number + 1), 3);
            build(&second, &mut (number + 1000), 1);
            let errors = rm(&[&top, &case.join("absent"), &second]);
            outcomes.push((text(&errors), snapshot(&case, true)));
            fs::remove_dir_all(&case).unwrap();
        }
        failed += usize::from(!outcomes[0].0.is_empty());
        assert_eq!(outcomes[1], outcomes[0], "tree {number}");
    }
    assert!(failed > 20, "{failed}");
}

#[test]
fn a_top_that_is_no_folder() {
    let base = TestDir::new("rm-tops");
    let at = |name: &str| base.join(name);
    fs::create_dir(at("folder")).unwrap();
    for name in ["folder/file", "file"] {
        fs::write(at(name), "").unwrap();
    }
    symlink("folder", at("link")).unwrap();
    symlink("nowhere", at("dangling")).unwrap();
    let paths = [
        "link",
        "dangling",
        "absent",
        "file",
        "file/below",
        "absent/below",
    ]
    .map(at);
    assert_eq!(text(&rm_rf(&paths.each_ref().map(|p| &**p), true)), "");
    let left = snapshot(&base, false);
    assert_eq!(
        left,
        serde_json::json!({"666f6c646572": {"66696c65": "file"}})
    );
}

/// The outcomes are those of rm 8.32 for the same changes between its `lstat` and its `open`,
/// except for `folder`, which rm empties.
#[test]
fn an_entry_that_changes_its_kind() {
    for (kind, where_, left) in [
        ("link", "top/b", Some("top")),
        ("file", "top/b", Some("top")),
        ("absent", "top/b", None),
        ("folder", "top/b", Some("top/b")),
        ("empty folder", "top/b", None),
        ("link", "top", None),
        ("file", "top", None),
        ("folder", "top", Some("top")),
    ] {
        let base = TestDir::new("rm-changed");
        for folder in ["other/folder", "top/a", "top/b/c"] {
            fs::create_dir_all(base.join(folder)).unwrap();
        }
        for file in [
            "other/file",
            "other/folder/file",
            "top/file",
            "top/b/c/file",
        ] {
            fs::write(base.join(file), "").unwrap();
        }
        let (at, other, moved) = (base.join(where_), base.join("other"), base.join("moved"));
        let before = snapshot(&other, false);
        let change = {
            let (at, other, moved) = (at.clone(), other.clone(), moved.clone());
            move |path: &Path| {
                if path != at {
                    return;
                }
                fs::rename(&at, &moved).unwrap();
                match kind {
                    "link" => symlink(&other, &at).unwrap(),
                    "file" => fs::write(&at, "").unwrap(),
                    "folder" => fs::rename(&other, &at).unwrap(),
                    "empty folder" => fs::create_dir(&at).unwrap(),
                    _ => assert_eq!(kind, "absent"),
                }
            }
        };
        let errors = with_hook(change, || rm_rf(&[&base.join("top")], true));
        let expected = left.map_or(String::new(), |left| {
            let left = base.join(left);
            format!(
                "rm: cannot remove '{}': Directory not empty\n",
                left.display()
            )
        });
        assert_eq!(text(&errors), expected, "{kind} at {where_}");
        let other = if kind == "folder" { &at } else { &other };
        assert_eq!(snapshot(other, false), before, "{kind} at {where_}");
        let kept = if where_ == "top" { "a" } else { "c" };
        assert!(moved.join(kept).is_dir(), "{kind} at {where_}");
    }
}

fn open_below(id: &Path) -> usize {
    let own = fs::read_dir("/proc/self/fd").unwrap();
    own.filter(|fd| fs::read_link(fd.as_ref().unwrap().path()).is_ok_and(|to| to.starts_with(id)))
        .count()
}

/// Deeper than the usual limit on open files, and longer than `PATH_MAX`.
#[test]
fn a_deep_tree_needs_few_descriptors() {
    let base = TestDir::new("rm-deep");
    let top = base.join("top");
    let last = nest(&top, "level", 1100);
    fs::write(fd_path(&last).join("file"), "").unwrap();
    last.set_permissions(fs::Permissions::from_mode(0o500))
        .unwrap();
    // root ignores the mode
    if fs::write(fd_path(&last).join("probe"), "").is_err() {
        let path = format!("{}{}/file", top.display(), "/level".repeat(1100));
        let expected = format!("rm: cannot remove '{path}': Permission denied\n");
        assert_eq!(text(&rm_rf(&[&top], true)), expected);
    }
    last.set_permissions(fs::Permissions::from_mode(0o700))
        .unwrap();
    drop(last);
    let most = Rc::new(Cell::new(0));
    let (seen, id) = (Rc::clone(&most), top.clone());
    let count = move |_: &Path| seen.set(seen.get().max(open_below(&id)));
    assert_eq!(text(&with_hook(count, || rm_rf(&[&top], true))), "");
    assert_eq!((most.get(), open_below(&top)), (HELD + 1, 0));
    assert!(!top.exists());
}

#[test]
fn a_lost_way_back_ends_the_whole_call() {
    let base = TestDir::new("rm-lost");
    let (top, second) = (base.join("top"), base.join("second"));
    drop(nest(&top, "d", 8));
    fs::write(top.join("d/d/file"), "").unwrap();
    fs::create_dir(&second).unwrap();
    let (last, from, to) = (
        top.join("d/d/d/d/d/d/d/d"),
        top.join("d/d/d"),
        base.join("moved"),
    );
    let errors = with_hook(
        move |path| {
            if path == last {
                fs::rename(&from, &to).unwrap();
            }
        },
        || rm_rf(&[&top, &second], true),
    );
    assert_eq!(
        text(&errors),
        "rm: fts_read failed: No such file or directory\n"
    );
    assert!(second.is_dir() && top.join("d/d").is_dir());
    assert_eq!(snapshot(&base.join("moved"), false), serde_json::json!({}));
}

#[test]
fn without_proc_no_folder_is_removed() {
    let base = TestDir::new("rm-no-proc");
    let (top, file) = (base.join("top"), base.join("file"));
    fs::create_dir(&top).unwrap();
    fs::write(&file, "").unwrap();
    let errors = with_no_proc(|| rm_rf(&[&top, &file], true));
    let expected = format!(
        "rm: cannot remove '{}': /proc/self/fd is not available\n",
        top.display()
    );
    assert_eq!(text(&errors), expected);
    assert!(top.is_dir() && !file.exists());
}

/// On each read-only mount of this machine, if it has one.
#[test]
fn a_missing_folder_is_no_error_where_nothing_can_be_removed() {
    let mounts = fs::read_to_string("/proc/self/mounts").unwrap();
    for mount in mounts.lines() {
        let words: Vec<_> = mount.split(' ').collect();
        if words[3].split(',').any(|option| option == "ro") {
            let absent = Path::new(words[1]).join("wc-absent");
            if matches!(fs::symlink_metadata(&absent), Err(e) if is_not_found(&e)) {
                assert_eq!(text(&rm_rf(&[&absent], true)), "", "{mount}");
            }
        }
    }
}

/// The quotes are those of rm 8.32 under `LC_ALL=C.UTF-8` and `LC_ALL=C`.
#[test]
fn names_are_quoted_as_coreutils_quotes_them() {
    for (name, utf8, c) in [
        ("a b", "'a b'", "'a b'"),
        ("it's", "\"it's\"", "\"it's\""),
        ("it's $x", "'it'\\''s $x'", "'it'\\''s $x'"),
        ("a\nb", "'a'$'\\n''b'", "'a'$'\\n''b'"),
        ("\x07\x1b", "''$'\\a\\033'", "''$'\\a\\033'"),
        ("\n'x", "''$'\\n'\\''x'", "''$'\\n'\\''x'"),
        ("é", "'é'", "''$'\\303\\251'"),
        ("é'x", "\"é'x\"", "''$'\\303\\251'\\''x'"),
        ("back\\slash", "'back\\slash'", "'back\\slash'"),
    ] {
        assert_eq!(text(&quoteaf(name.as_bytes(), true)), utf8);
        assert_eq!(text(&quoteaf(name.as_bytes(), false)), c);
    }
    assert_eq!(text(&quoteaf(b"a\xff", true)), "'a'$'\\377'");
}

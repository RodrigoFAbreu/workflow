//! Which files that this process inherited are kept from the programs that it starts.
#![cfg(target_os = "linux")]

use std::fs;
use std::process::Command;

use workflow_core::sys_access::keep_open_files;

const NAME: &str = "every_file_but_the_standard_streams_is_kept";
const INNER: &str = "WF_TEST_OPEN_FILES";
/// The first number after the standard streams, and one more.
const FILES: [u8; 2] = [3, 9];

/// The test starts itself with the files, as a shell hands them on.
#[test]
fn every_file_but_the_standard_streams_is_kept() {
    if std::env::var_os(INNER).is_none() {
        let script = format!("exec 3</dev/zero 9<&3; exec \"$0\" --exact {NAME}");
        let mut own = Command::new("/bin/sh");
        own.args(["-c", &script])
            .arg(std::env::current_exe().unwrap());
        assert!(own.env(INNER, "1").status().unwrap().success());
        return;
    }
    const CLOSE_ON_EXEC: i32 = 0o2_000_000;
    let kept = |fd: u8| {
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{fd}")).unwrap();
        let line = info.lines().find(|line| line.starts_with("flags:"));
        let flags = line.unwrap().split_whitespace().last().unwrap();
        i32::from_str_radix(flags, 8).unwrap() & CLOSE_ON_EXEC != 0
    };
    assert_eq!(FILES.map(kept), [false, false]);
    keep_open_files().unwrap();
    assert_eq!(FILES.map(kept), [true, true]);
    assert_eq!([0, 1, 2].map(kept), [false, false, false]);
}

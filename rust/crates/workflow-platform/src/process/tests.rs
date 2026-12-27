//! What needs no signal and no process group. The rest is in `tests/process.rs`.

use std::cell::Cell;
use std::ffi::OsStr;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use workflow_core::sys_access;

use super::launcher::{first_that_starts, own_number, Report};
use super::*;

const SHORT: Duration = Duration::from_millis(20);

#[test]
fn a_test_source_fires_at_the_chosen_checks() {
    let interrupts = Interrupts::at_checks(&[2, 3]);
    let seen: Vec<bool> = (0..5).map(|_| interrupts.check().is_err()).collect();
    assert_eq!(seen, [false, true, true, false, false]);

    let interrupts = Interrupts::at_checks(&[2]);
    interrupts.sleep(SHORT).unwrap();
    let started = Instant::now();
    assert_eq!(interrupts.sleep(Duration::from_secs(60)), Err(Interrupted));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(Interrupts::never().check().is_ok());
}

#[test]
fn a_wait_ends_with_a_descriptor_or_the_time() {
    let interrupts = Interrupts::never();
    let (read, write) = sys_access::pipe().unwrap();
    let mut fds = [PollFd::readable(&read)];
    assert!(!interrupts.wait(&mut fds, Some(SHORT)).unwrap());
    std::fs::File::from(write).write_all(b"x").unwrap();
    assert!(interrupts.wait(&mut fds, None).unwrap());
    let fired = Interrupts::at_checks(&[1]).wait(&mut fds, None);
    assert!(matches!(fired, Err(Error::Interrupted)));
}

#[test]
fn a_lock_is_tried_until_it_is_free_or_a_check_fires() {
    let attempts = Cell::new(0);
    let attempt = |free_at: u32| {
        attempts.set(attempts.get() + 1);
        Ok::<_, Error>((attempts.get() == free_at).then_some("lock"))
    };
    // A free lock needs no check.
    let lock = Interrupts::at_checks(&[1]).lock(|| attempt(1));
    assert_eq!(lock.unwrap(), "lock");
    attempts.set(0);
    assert_eq!(Interrupts::never().lock(|| attempt(3)).unwrap(), "lock");
    attempts.set(0);
    let lock = Interrupts::at_checks(&[2]).lock(|| attempt(9));
    assert!(matches!(lock, Err(Error::Interrupted)));
    assert_eq!(attempts.get(), 2);
    let failed = Interrupts::never().lock(|| Err::<Option<()>, _>(io::Error::other("x").into()));
    assert!(matches!(failed, Err(Error::Os(_))));
}

#[test]
fn a_program_is_searched_like_popen_does() {
    // The errors of the places in order, 0 for a start, and the outcome.
    let cases: [(&[i32], Result<usize, i32>); 5] = [
        (&[2, 0, 13], Ok(1)),
        (&[2, 20, 2], Err(2)),
        (&[2, 13, 2], Err(13)),
        (&[13, 8, 2], Err(13)),
        (&[13, 2, 0], Ok(2)),
    ];
    for (errors, expected) in cases {
        let mut tried = Vec::new();
        let got = first_that_starts(OsStr::new("x"), Some(OsStr::new("/a::/b/")), |path| {
            tried.push(path.to_owned());
            match errors[tried.len() - 1] {
                0 => Ok(tried.len() - 1),
                errno => Err(io::Error::from_raw_os_error(errno)),
            }
        });
        assert_eq!(got.map_err(|e| e.raw_os_error().unwrap()), expected);
        let places = ["/a/x", "./x", "/b/x"].map(Path::new);
        assert_eq!(tried, places[..tried.len()]);
    }
    let direct = first_that_starts(OsStr::new("d/x"), None, |path| Ok(path.to_owned()));
    assert_eq!(direct.unwrap(), Path::new("d/x"));
}

#[test]
fn the_own_number_is_the_one_that_proc_shows() {
    let own = own_number(Path::new("/proc")).unwrap();
    let name = format!("wp-own-number-{}", std::process::id());
    let folder = std::env::temp_dir().join(name);
    std::fs::create_dir(&folder).unwrap();
    let missing = own_number(&folder).unwrap_err();
    let shown = ["41", "41/task", "x"].map(|target| {
        let link = folder.join("self");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(target, &link).unwrap();
        own_number(&folder).ok()
    });
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(Path::new("/proc").join(own.to_string()).exists());
    assert_eq!(missing.raw_os_error(), None);
    assert_eq!(shown, [Some(41), None, None]);
}

#[test]
fn a_launcher_that_ends_early_is_reported() {
    let report = Report::new().unwrap();
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let outcome = report.wait(child.id() as i32).unwrap();
    child.wait().unwrap();
    assert_eq!(outcome.unwrap_err().part, StartPart::Launcher);
}

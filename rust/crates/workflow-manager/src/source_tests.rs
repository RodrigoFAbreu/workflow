//! What no parity case of `source` can show.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

fn scratch() -> TempTree {
    TempTree(mkdtemp(b"wm-source-", &std::env::temp_dir()).unwrap())
}

fn pins(releases: &str) -> Pins {
    let text = format!(r#"{{"schema_version": 1, "repository": "a/b", "releases": {releases}}}"#);
    Pins::parse(&text, Path::new("pins.json")).unwrap()
}

/// Until the transfers are ported, no command can take their absence for "offline".
#[test]
fn a_transfer_from_a_url_is_a_failure_of_its_own() {
    let dir = scratch();
    let digest = "a".repeat(64);
    let pins = pins(&format!(
        r#"{{"1.0.0": {{"archive": "workflow-1.0.0.tar.gz", "sha256": "{digest}",
            "manifest_sha256": "{digest}"}}}}"#
    ));
    fn stops<T>(result: Result<T>) {
        assert!(matches!(result.err(), Some(SourceError::NotPorted(_))));
    }
    let deadline = Deadline::default();
    let source = ReleaseSource::select(None, &|_| None, &NotPorted).unwrap();
    stops(source.read("1.0.0", SUMS_NAME, 1, None));
    stops(source.fetch("1.0.0", SUMS_NAME, &dir.0.join("x")));
    stops(source.inspect("1.0.0", None));
    stops(source.listing("a/b", &deadline));

    let mut cache = ReleaseCache::new(&dir.0, Some(source), &pins);
    cache.discover = true;
    for version in ["1.0.0", "2.0.0"] {
        let version = Value::Str(version.to_owned());
        stops(cache.ensure(&version));
        stops(cache.resolve(&version, None, false));
    }
    let mut chooser = Chooser::new(&cache, [], None);
    stops(chooser.next().unwrap());
    assert!(chooser.next().is_none() && chooser.offline.is_none());
    let left = os::scandir_names(&dir.0).unwrap();
    assert!(left
        .iter()
        .all(|name| name.to_string_lossy().ends_with(".lock")));
}

#[test]
fn a_manifest_replaced_after_the_check_is_not_served() {
    let dir = scratch();
    fs::create_dir(dir.0.join(TREE_NAME)).unwrap();
    let path = dir.0.join(TREE_NAME).join(MANIFEST_NAME);
    let pin = Pin {
        version: "1.0.0".to_owned(),
        archive: String::new(),
        sha256: String::new(),
        manifest_sha256: sha256(b"checked"),
    };
    fs::write(&path, "checked").unwrap();
    assert_eq!(pinned_manifest(&dir.0, &pin).unwrap(), b"checked");
    fs::write(&path, "replaced").unwrap();
    assert_eq!(pinned_manifest(&dir.0, &pin), None);
}

#[test]
fn a_source_that_is_not_utf_8_is_refused() {
    let refused = |result: Result<String>| {
        let text = result.unwrap_err().to_string();
        assert!(text.contains("is not UTF-8"), "{text}");
    };
    let odd = OsStr::from_bytes(b"a\xff");
    let selected = ReleaseSource::select(None, &|_| Some(odd.to_owned()), &NotPorted);
    refused(selected.map(|source| source.value));
    let mut source = ReleaseSource::new("a", &NotPorted).unwrap();
    source.directory = Some(odd.into());
    refused(source.identity("a/b"));
}

/// The answers are those of `Path.home()`.
#[test]
fn the_home_directory_is_pythons() {
    let found = |variable: &str| home(Some(variable.into())).map(|home| os::path_text(&home));
    for (variable, expected) in [
        ("", "/"),
        ("///", "/"),
        ("/home/x//", "/home/x"),
        ("./~", "~"),
        ("~x", "~x"),
    ] {
        assert_eq!(found(variable).unwrap(), expected);
    }
    for variable in ["~", "~/"] {
        let text = found(variable).unwrap_err().to_string();
        assert_eq!(text, "Could not determine home directory.");
    }
}

#[test]
fn a_request_waits_for_what_remains() {
    let timeout = |seconds| Deadline::after(Duration::from_secs(seconds)).timeout();
    let whole = Duration::from_secs(DISCOVERY_TIMEOUT_SECONDS);
    assert_eq!(timeout(100).unwrap(), whole);
    let left = timeout(3).unwrap();
    assert!(left <= Duration::from_secs(3) && left > Duration::from_secs(1));
    assert!(matches!(timeout(0), Err(SourceError::Discovery(e)) if e.expired));
}

/// One byte at a time, and then a failure.
struct Slow(usize);

impl Read for Slow {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        std::thread::sleep(Duration::from_millis(2));
        self.0 = self.0.checked_sub(1).ok_or_else(|| os::errno_error(5))?;
        buffer[0] = b'x';
        Ok(1)
    }
}

#[test]
fn a_slow_stream_is_bounded() {
    let deadline = Deadline::after(Duration::from_millis(30));
    let slow = read_capped(&mut Slow(5000), 5000, "x", Some(&deadline));
    assert!(matches!(slow, Err(SourceError::Discovery(e)) if e.expired));
    let long = read_capped(&mut Slow(9), 8, "x", None).unwrap_err();
    assert_eq!(long.to_string(), "x is larger than 8 bytes");
    let broken = read_capped(&mut Slow(3), 8, "x", None).unwrap_err();
    assert_eq!(broken.to_string(), "[Errno 5] Input/output error");
}

/// Serves the fixture releases below `https://mirror.invalid/<version>/`.
struct Mirror<'a> {
    archives: &'a AtomicUsize,
    /// Added to the `SHA256SUMS` that are copied, but not to those that are read.
    changed: &'a [u8],
}

const MIRROR: &str = "https://mirror.invalid/{version}";

impl Transport for Mirror<'_> {
    fn read(
        &self,
        url: &str,
        _cap: usize,
        _deadline: Option<&Deadline>,
        _accept: Option<&str>,
    ) -> Result<Vec<u8>> {
        let name = url.strip_prefix("https://mirror.invalid/").unwrap();
        let releases = "../../parity/components/manager/fixtures/releases";
        let releases = Path::new(env!("CARGO_MANIFEST_DIR")).join(releases);
        Ok(fs::read(releases.join(name)).unwrap())
    }

    fn copy(&self, url: &str, dest: &Path) -> Result<()> {
        let mut data = self.read(url, 0, None, None)?;
        if url.ends_with(SUMS_NAME) {
            data.extend(self.changed);
        } else if url.ends_with(".tar.gz") {
            self.archives.fetch_add(1, Ordering::Relaxed);
        }
        fs::write(dest, data).unwrap();
        Ok(())
    }
}

fn mirrored(root: &Path, changed: &[u8], archives: &AtomicUsize) -> Result<String> {
    let (mirror, pins) = (Mirror { archives, changed }, pins("{}"));
    let source = ReleaseSource::new(MIRROR, &mirror)?;
    let mut cache = ReleaseCache::new(root, Some(source), &pins);
    cache.discover = true;
    let release = cache.resolve(&Value::Str("90.1.0".to_owned()), None, false)?;
    assert!(release.verify().unwrap().is_empty());
    Ok(dumps(&release.source)?)
}

#[test]
fn resolves_at_the_same_time_fetch_once() {
    let (dir, archives) = (scratch(), AtomicUsize::new(0));
    std::thread::scope(|scope| {
        let resolve = || mirrored(&dir.0, b"", &archives).unwrap();
        let running = [(); 4].map(|()| scope.spawn(resolve));
        for thread in running {
            let from = r#""from": "template:https://mirror.invalid/{version}""#;
            assert!(thread.join().unwrap().contains(from));
        }
    });
    assert_eq!(archives.into_inner(), 1);
}

#[test]
fn sums_that_gain_a_line_before_the_fetch_are_refused() {
    let dir = scratch();
    let extra = format!("{}  other\n", "0".repeat(64));
    let refused = mirrored(&dir.0, extra.as_bytes(), &AtomicUsize::new(0)).unwrap_err();
    assert!(refused.to_string().contains("not exactly"), "{refused}");
    assert!(!dir.0.join("90.1.0").exists());
}

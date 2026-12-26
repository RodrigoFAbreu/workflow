//! The certificates that servers are checked against: the system store, found as Python's
//! `ssl.create_default_context` (OpenSSL) finds it.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;

use super::certificate::{Certificate, Name};
use super::error::{Error, ErrorKind};

/// Where the Python that the Rust ports are compared with looks for `cert.pem` and for `certs/`: each
/// is taken from the first that has it.
const OPENSSL_DIRS: [&str; 2] = ["/etc/ssl", "/etc/pki/tls"];

/// `SSL_CERT_FILE` and `SSL_CERT_DIR` of the caller's environment.
#[derive(Debug, Clone, Default)]
pub(super) struct TrustSettings {
    pub file: Option<OsString>,
    pub dir: Option<OsString>,
}

impl TrustSettings {
    pub fn new(env: &[(OsString, OsString)]) -> TrustSettings {
        let get = |wanted: &str| {
            env.iter()
                .find(|(name, _)| name == wanted)
                .map(|(_, value)| value.clone())
        };
        TrustSettings {
            file: get("SSL_CERT_FILE"),
            dir: get("SSL_CERT_DIR"),
        }
    }

    /// Load the store. Each variable replaces its own default only, as in OpenSSL: with
    /// `SSL_CERT_FILE` alone the system's directory still counts. A place that cannot be
    /// read is skipped as long as another gives a certificate.
    pub fn load(&self) -> Result<Store, Error> {
        let file = match &self.file {
            Some(file) => Some(PathBuf::from(file)),
            None => default_place(&OPENSSL_DIRS, "cert.pem"),
        };
        let dirs: Vec<PathBuf> = match &self.dir {
            Some(dirs) => std::env::split_paths(dirs).collect(),
            None => default_place(&OPENSSL_DIRS, "certs").into_iter().collect(),
        };
        let mut problems = Vec::new();
        let mut places = Vec::new();
        let mut strays = BTreeSet::new();
        let named = |path: &PathBuf| !path.as_os_str().is_empty();
        if let Some(file) = file.filter(named) {
            places.push(read_file(&file, &mut problems));
        }
        for dir in dirs.iter().filter(|dir| named(dir)) {
            places.push(read_directory(dir, &mut strays, &mut problems));
        }
        if places.iter().all(|place| place.certs.is_empty()) {
            let mut detail = "the system certificate store has no usable certificate".to_string();
            if let Some(first) = problems.first() {
                detail.push_str(&format!(" ({first})"));
            }
            return Err(Error::new(ErrorKind::CertificateStore, detail));
        }
        Ok(Store { places, strays })
    }
}

#[derive(Debug)]
pub(super) struct Store {
    /// The file, then the directories.
    places: Vec<Place>,
    /// The hashes of the names whose certificates lie in a file of a directory that is for another
    /// name. OpenSSL knows them once it has read that file.
    strays: BTreeSet<String>,
}

#[derive(Debug, Default)]
struct Place {
    certs: Vec<Trusted>,
    /// What OpenSSL may read here and this module does not.
    doubt: Doubt,
}

#[derive(Debug, Default)]
enum Doubt {
    #[default]
    None,
    /// Certificates with a name of these hashes.
    Hashes(BTreeSet<String>),
    Any,
}

#[derive(Debug)]
struct Trusted {
    der: CertificateDer<'static>,
    subject: Name,
}

impl Store {
    /// The certificates for `name`. The first place that has one hides the later places, whatever
    /// the certificate is worth: OpenSSL looks no further. `None` if a place cannot tell, and for a
    /// name with a stray certificate: which one counts depends on what OpenSSL has read before.
    pub fn named(&self, name: &Name) -> Option<Vec<Certificate<'_>>> {
        let hash = name.file_name();
        if self.strays.contains(&hash) {
            return None;
        }
        for place in &self.places {
            let certs = place.certs.iter().filter(|cert| cert.subject == *name);
            let found: Vec<_> = certs.filter_map(|c| Certificate::read(&c.der)).collect();
            let doubt = match &place.doubt {
                Doubt::None => false,
                Doubt::Hashes(hashes) => hashes.contains(&hash),
                Doubt::Any => true,
            };
            if doubt {
                return None;
            }
            if !found.is_empty() {
                return Some(found);
            }
        }
        Some(Vec::new())
    }
}

/// How the reading of a PEM file ended.
enum End {
    Whole,
    /// At a certificate that is broken for OpenSSL too.
    Broken,
    /// OpenSSL may read more in the file, or less.
    Doubt,
}

/// The certificates of a PEM file, up to the first one that is broken. `None` if the file cannot be
/// opened or read.
fn read_pem(path: &Path, problems: &mut Vec<String>) -> Option<(Vec<Trusted>, End)> {
    let text = match std::fs::read(path) {
        Ok(text) => text,
        Err(e) => {
            problems.push(format!("{e} at '{}'", path.display()));
            return None;
        }
    };
    let mut found = Vec::new();
    let mut end = if is_plain(&text) {
        End::Whole
    } else {
        End::Doubt
    };
    if matches!(end, End::Whole) {
        for der in CertificateDer::pem_slice_iter(&text) {
            let der = der.unwrap_or_else(|_| Vec::new().into());
            if let Some(cert) = Certificate::read(&der) {
                let subject = cert.subject;
                found.push(Trusted { der, subject });
                continue;
            }
            // What starts as a certificate does may be one for OpenSSL.
            end = if der.first() == Some(&0x30) {
                End::Doubt
            } else {
                End::Broken
            };
            break;
        }
    }
    match end {
        End::Whole => {}
        End::Broken => problems.push(format!("a broken certificate in '{}'", path.display())),
        End::Doubt => problems.push(format!("'{}' is not plain PEM", path.display())),
    }
    Some((found, end))
}

/// Whether a file holds, between lines of text, only blocks with the label `CERTIFICATE`, without
/// headers and empty lines, and with all of their padding. OpenSSL reads this form as every other
/// reader does.
fn is_plain(text: &[u8]) -> bool {
    let mut inside = false;
    let mut digits = 0;
    for line in text.split_inclusive(|byte| *byte == b'\n') {
        // OpenSSL takes 254 bytes at once, and stops where they start with a zero.
        let stops = line.chunks(254).any(|part| part[0] == 0);
        let marked = line.windows(10).any(|part| part == b"-----BEGIN");
        let base64 = |byte: &u8| byte.is_ascii_alphanumeric() || b"+/=".contains(byte);
        match (inside, line.trim_ascii_end()) {
            (false, b"-----BEGIN CERTIFICATE-----") => (inside, digits) = (true, 0),
            (true, b"-----END CERTIFICATE-----") if digits % 4 == 0 => inside = false,
            (false, _) if !marked && !stops => {}
            (true, line) if !line.is_empty() && line.iter().all(base64) => digits += line.len(),
            _ => return false,
        }
    }
    !inside
}

/// The certificates of `SSL_CERT_FILE`. As in OpenSSL, one that is broken spoils the whole file.
fn read_file(path: &Path, problems: &mut Vec<String>) -> Place {
    let (certs, doubt) = match read_pem(path, problems) {
        Some((certs, End::Whole)) => (certs, Doubt::None),
        Some((_, End::Doubt)) => (Vec::new(), Doubt::Any),
        _ => (Vec::new(), Doubt::None),
    };
    Place { certs, doubt }
}

/// The certificates that OpenSSL finds in a directory: those in `HASH.0`, `HASH.1` and so on, up
/// to the first number that is missing, where HASH is that of their subject. The hashes of those with
/// another subject go to `strays`.
fn read_directory(dir: &Path, strays: &mut BTreeSet<String>, problems: &mut Vec<String>) -> Place {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            problems.push(format!("{e} at '{}'", dir.display()));
            // OpenSSL can open a file in a directory that it cannot list.
            let closed = e.kind() == std::io::ErrorKind::PermissionDenied;
            let doubt = if closed { Doubt::Any } else { Doubt::None };
            let certs = Vec::new();
            return Place { certs, doubt };
        }
    };
    let names = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok());
    let hashes: BTreeSet<String> = names
        .filter_map(|name| Some(name.strip_suffix(".0")?.to_owned()))
        .filter(|hash| hash.len() == 8 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .collect();
    let mut certs = Vec::new();
    let mut doubts = BTreeSet::new();
    for hash in hashes {
        let paths = (0..).map(|number| dir.join(format!("{hash}.{number}")));
        // A file that is there but cannot be read does not end the search.
        for path in paths.take_while(|path| path.symlink_metadata().is_ok()) {
            let Some((found, end)) = read_pem(&path, problems) else {
                continue;
            };
            for cert in found {
                match cert.subject.file_name() {
                    own if own == hash => certs.push(cert),
                    other => {
                        strays.insert(other);
                    }
                }
            }
            if matches!(end, End::Doubt) {
                doubts.insert(hash.clone());
            }
        }
    }
    let doubt = Doubt::Hashes(doubts);
    Place { certs, doubt }
}

fn default_place(dirs: &[&str], name: &str) -> Option<PathBuf> {
    dirs.iter()
        .map(|dir| Path::new(dir).join(name))
        .find(|path| path.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_default_place_is_the_first_that_exists() {
        assert_eq!(OPENSSL_DIRS, ["/etc/ssl", "/etc/pki/tls"]);
        let testdata = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata");
        let tls = format!("{testdata}/tls");
        let place = |dirs: [&str; 2], name| default_place(&dirs, name);
        let in_tls = Some(Path::new(&tls).join("ca.pem"));
        assert_eq!(place([testdata, &tls], "ca.pem"), in_tls);
        assert_eq!(place([&tls, testdata], "ca.pem"), in_tls);
        let first = Some(Path::new(testdata).join("tls"));
        assert_eq!(place([testdata, &tls], "tls"), first);
        assert_eq!(place([testdata, &tls], "none"), None);
    }

    /// With a system store of its own: the test runs itself again where one is mounted.
    #[test]
    fn each_variable_replaces_its_own_default_only() {
        const INNER: &str = "WFP_TEST_SYSTEM_STORE";
        let tls = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/tls");
        if std::env::var_os(INNER).is_none() {
            let dir = std::env::temp_dir().join(format!("wfp-{}-system", std::process::id()));
            std::fs::create_dir_all(dir.join("certs")).unwrap();
            std::fs::copy(tls.join("self-signed.pem"), dir.join("cert.pem")).unwrap();
            // `openssl x509 -subject_hash`
            std::fs::copy(tls.join("ca.pem"), dir.join("certs/17d31575.0")).unwrap();
            let name = "https::trust::tests::each_variable_replaces_its_own_default_only";
            let script =
                format!("mount --bind \"$1\" /etc/ssl && {INNER}=1 exec \"$2\" --exact {name}");
            let user = ["unshare", "--user", "--map-root-user", "--mount"];
            let sudo = ["sudo", "-n", "unshare", "--mount"];
            let start = |unshare: &[&str; 4], args: &[&std::ffi::OsStr]| {
                let mut command = std::process::Command::new(unshare[0]);
                command.args(&unshare[1..]).args(args).output().unwrap()
            };
            let works = |unshare: &&[&str; 4]| {
                std::process::Command::new(unshare[0])
                    .args(&unshare[1..])
                    .arg("true")
                    .output()
                    .is_ok_and(|out| out.status.success())
            };
            // `sudo` in CI only, where an ordinary user may not.
            let in_ci = std::env::var_os("CI").is_some();
            let ways = [Some(&user), in_ci.then_some(&sudo)];
            let ran = ways.into_iter().flatten().find(works).map(|unshare| {
                let own = std::env::current_exe().unwrap();
                let words = ["sh", "-c", &script, "sh"].map(std::ffi::OsStr::new);
                start(
                    unshare,
                    &[&words[..], &[dir.as_ref(), own.as_ref()]].concat(),
                )
            });
            std::fs::remove_dir_all(&dir).unwrap();
            match ran {
                None if in_ci => panic!("no mount namespace can be made here"),
                None => eprintln!("skipped: no mount namespace can be made here"),
                Some(out) => {
                    let text = String::from_utf8_lossy(&out.stdout);
                    assert!(text.contains(" 1 passed"), "{text}");
                }
            }
            return;
        }
        let found = |file: Option<&str>, dir: Option<&str>| {
            let file = file.map(|file| match file {
                "" => OsString::new(),
                name => tls.join(name).into(),
            });
            let dir = dir.map(OsString::from);
            let store = TrustSettings { file, dir }.load().unwrap();
            ["self-signed.pem", "ca.pem", "unknown-ca.pem"].map(|name| {
                let der = CertificateDer::from_pem_file(tls.join(name)).unwrap();
                let subject = Certificate::read(&der).unwrap().subject;
                store.named(&subject).is_some_and(|found| !found.is_empty())
            })
        };
        assert_eq!(found(None, None), [true, true, false]);
        assert_eq!(found(Some("unknown-ca.pem"), None), [false, true, true]);
        assert_eq!(found(Some(""), None), [false, true, false]);
        assert_eq!(found(None, Some("")), [true, false, false]);
    }
}

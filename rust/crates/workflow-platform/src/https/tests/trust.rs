//! Which servers are trusted, against CPython 3.14's answers, recorded in `testdata/tls/trust.txt`
//! by `tools/gen_trust_table.py`.

use std::collections::{BTreeMap, BTreeSet};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;

use super::server::{ok, say, Server};
use super::tls::Dir;
use super::*;

/// What Python trusts and this module does not. `docs/HTTPS.md` names them.
const STRICTER: [&str; 37] = [
    "directory-old-root-in-a-file-of-no-name",
    "directory-old-root-in-another-file-root-in-file",
    "directory-root-in-another-file",
    "directory-trusted-certificate",
    "directory-two-of-one-name-one-without-padding",
    "directory-with-another-without-padding",
    "file-with-a-byte-after-the-certificate",
    "file-with-a-byte-order-mark",
    "file-with-a-name-as-bit-string-of-the-authority",
    "file-with-a-name-as-bit-string-of-the-highest-authority",
    "file-with-a-name-as-sequence-of-the-authority",
    "file-with-a-name-as-sequence-of-the-highest-authority",
    "file-with-trusted-certificate",
    "file-with-x509-certificate",
    "file-with-no-end-directory-good",
    "file-without-padding-directory-good",
    "middle-constrains-mail-permitted",
    "middle-directory-names-permitted",
    "middle-names-with-registered-id",
    "middle-path-length-self-issued",
    "middle-policies-critical",
    "middle-policy-constraints-critical",
    "middle-unique-id",
    "middles-7",
    "root-constrains-mail-permitted",
    "root-directory-names-permitted",
    "root-names-with-registered-id",
    "root-unique-id",
    "root-with-a-new-key",
    "roots-of-one-key-one-unfit-other-order",
    "self-signed-in-store-an-authority",
    "server-in-store-authority-unknown",
    "server-is-an-authority",
    "server-issuer-as-printable-string",
    "server-issuer-in-capitals",
    "server-names-with-registered-id",
    "server-no-names",
];

struct Case<'a> {
    name: &'a str,
    host: &'a str,
    python: &'a str,
    file: Vec<u8>,
    /// Each file's name, its parts and what they hold.
    dirs: Vec<(&'a str, &'a str, Vec<u8>)>,
    server: Vec<u8>,
}

fn table() -> String {
    std::fs::read_to_string(testdata("tls/trust.txt")).unwrap()
}

fn cases(table: &str) -> Vec<Case<'_>> {
    let mut blocks = table.trim_end().split("\n\n");
    let certs: BTreeMap<&str, &str> = blocks
        .next()
        .unwrap()
        .lines()
        .map(|line| line.strip_prefix("cert ").unwrap().split_once(' ').unwrap())
        .collect();
    let pem = |label: &str, der: &str| {
        let lines: Vec<_> = der.as_bytes().chunks(64).collect();
        let text = String::from_utf8(lines.join(&b'\n')).unwrap();
        format!("-----BEGIN {label}-----\n{text}\n-----END {label}-----\n")
    };
    let expand = |parts: &str| -> Vec<u8> {
        let part = |part: &str| match (part, part.split_once('/')) {
            ("text", _) => b"# A comment\n=====\n".to_vec(),
            ("junk", _) => pem("CERTIFICATE", "AAAA").into(),
            ("folder" | "dangling", _) => Vec::new(),
            (text, _) if text.starts_with('=') => {
                let block = pem("CERTIFICATE", &text[1..]);
                let text = CertificateDer::from_pem_slice(block.as_bytes());
                text.unwrap().to_vec()
            }
            (_, Some((number, word))) => pem(&format!("{word} CERTIFICATE"), certs[number]).into(),
            (number, None) => pem("CERTIFICATE", certs[number]).into(),
        };
        parts.split_whitespace().flat_map(part).collect()
    };
    blocks
        .map(|block| {
            let lines = block.lines().map(|line| line.split_once(' ').unwrap());
            let lines: Vec<_> = lines.collect();
            let get = |word: &str| lines.iter().find(|(key, _)| *key == word).unwrap().1;
            let dirs = lines.iter().filter(|(key, _)| *key == "dir");
            Case {
                name: get("case"),
                host: get("host"),
                python: get("python"),
                file: expand(get("file")),
                dirs: dirs
                    .map(|(_, rest)| rest.split_once(' ').unwrap())
                    .map(|(name, parts)| (name, parts, expand(parts)))
                    .collect(),
                server: expand(get("server")),
            }
        })
        .collect()
}

fn ask(case: &Case) -> Result<(), Error> {
    let dir = Dir::new(&format!("trust-{}", case.name));
    let (file, certs) = (dir.0.join("file.pem"), dir.0.join("certs"));
    std::fs::write(&file, &case.file).unwrap();
    std::fs::create_dir(&certs).unwrap();
    for (name, parts, text) in &case.dirs {
        let path = certs.join(name);
        match *parts {
            "folder" => std::fs::create_dir(path),
            "dangling" => std::os::unix::fs::symlink("nothing", path),
            _ => std::fs::write(path, text),
        }
        .unwrap();
    }
    let chain = CertificateDer::pem_slice_iter(&case.server);
    let chain = chain.map(Result::unwrap).collect();
    let server = Server::with_chain(chain, |_, peer| say(peer, &ok("safe")));
    let mut client = Client::new([
        ("SSL_CERT_FILE".into(), file.into()),
        ("SSL_CERT_DIR".into(), certs.into()),
    ]);
    let port = server.port;
    client.lookup = Arc::new(move |_, _| Ok(vec![([127, 0, 0, 1], port).into()]));
    let request = Request::get(server.url_at(case.host, "/"));
    let answer = fetch(&client, &request, &options());
    assert_eq!(server.got().len(), usize::from(answer.is_ok()));
    answer.map(|(_, body)| assert_eq!(body, b"safe"))
}

/// Whether an error that names one of these reasons names the one in Python's words. An error may
/// also leave it open: the certificate or the store has a part that is not understood.
fn same_reason(python: &str, e: &Error) -> bool {
    let named = [
        ("certificate has expired", TlsProblem::Expired),
        ("is not yet valid", TlsProblem::NotYetValid),
        ("mismatch, certificate is not", TlsProblem::WrongHostName),
        ("local issuer certificate", TlsProblem::UnknownIssuer),
    ];
    let reason = named.iter().find(|(words, _)| python.contains(words));
    let open = e.to_string().contains("store cannot be read");
    let ours = e
        .tls()
        .filter(|ours| !open && named.iter().any(|(_, r)| r == ours));
    match (reason, ours) {
        (Some((_, reason)), Some(ours)) => *reason == ours,
        _ => true,
    }
}

/// Python looks at the name before it looks for the authority.
const OTHER_REASON: &str = "server-in-store-other-name";

#[test]
fn servers_are_trusted_as_python_trusts_them() {
    let table = table();
    let mut wrong = Vec::new();
    let mut stricter = BTreeSet::new();
    for case in cases(&table) {
        let answer = ask(&case);
        match (case.python, &answer) {
            ("trusted", Ok(())) => {}
            ("trusted", Err(_)) => {
                stricter.insert(case.name);
            }
            (python, Err(e))
                if matches!(e.kind(), ErrorKind::Tls | ErrorKind::CertificateStore)
                    && (same_reason(python, e) || case.name == OTHER_REASON) => {}
            _ => wrong.push((case.name, case.python, answer)),
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(stricter, BTreeSet::from(STRICTER));
}

/// A directory that can be entered but not listed may have the certificate, so no later one counts.
#[test]
fn a_directory_that_cannot_be_listed_leaves_a_doubt() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Dir::new("trust-unlisted");
    let closed = dir.0.join("closed");
    std::fs::create_dir(&closed).unwrap();
    let mode = |mode| std::fs::set_permissions(&closed, PermissionsExt::from_mode(mode)).unwrap();
    mode(0o300);
    let listed = std::fs::read_dir(&closed).is_ok();
    let ask = |file: &str| {
        let server = Server::https("server.pem", |_, peer| say(peer, &ok("safe")));
        let client = Client::new([
            ("SSL_CERT_FILE".into(), testdata(file).into()),
            ("SSL_CERT_DIR".into(), closed.clone().into()),
        ]);
        let request = Request::get(server.url_at("localhost", "/"));
        fetch(&client, &request, &options()).map(|_| ())
    };
    let (good, other) = (ask("tls/ca.pem"), ask("tls/self-signed.pem"));
    mode(0o700);
    good.unwrap();
    // The superuser lists every directory.
    let words = if listed {
        "unknown authority"
    } else {
        "cannot be read"
    };
    assert!(other.unwrap_err().to_string().contains(words));
}

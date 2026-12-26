//! Certificates.

use std::io::Write;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::version::{TLS12, TLS13};

use super::server::{ok, say, Server};
use super::*;

fn server(cert: &str) -> Server {
    Server::https(cert, |_, peer| say(peer, &ok("safe")))
}

fn problem(client: &Client, url: &str) -> TlsProblem {
    let e = failure(client, url, &options());
    assert_eq!(e.kind(), ErrorKind::Tls, "{e}");
    e.tls().unwrap()
}

#[test]
fn a_known_authority_and_the_right_name_are_accepted() {
    let server = server("server.pem");
    for host in ["localhost", "127.0.0.1", "LOCALHOST"] {
        let request = Request::get(server.url_at(host, "/"));
        assert_eq!(fetch(&client(), &request, &options()).unwrap().1, b"safe");
    }
    let mut client = client();
    let port = server.port;
    // [::1] may not exist here: the name is checked, the connection goes to 127.0.0.1.
    client.lookup = Arc::new(move |host, _| {
        assert_eq!(host, "[::1]");
        Ok(vec![([127, 0, 0, 1], port).into()])
    });
    fetch(&client, &Request::get("https://[::1]/"), &options()).unwrap();
}

#[test]
fn bad_certificates_are_refused_and_told_apart() {
    let good = server("server.pem");
    let stranger = client_with("unknown-ca.pem", &[]);
    assert_eq!(
        problem(&stranger, &good.url("/")),
        TlsProblem::UnknownIssuer
    );
    let wrong = server("wrong-name.pem");
    assert_eq!(
        problem(&client(), &wrong.url("/")),
        TlsProblem::WrongHostName
    );
    let expired = server("expired.pem");
    assert_eq!(problem(&client(), &expired.url("/")), TlsProblem::Expired);
    for server in [good, wrong, expired] {
        assert!(server.got().is_empty(), "no request reaches a bad server");
    }
}

/// Everybody can send the certificate of another server; only that server has its key.
#[test]
fn a_server_without_the_key_of_its_certificate_is_refused() {
    let file = |name: &str| testdata("tls").join(name);
    let own = || PrivateKeyDer::from_pem_file(file("test-only-server.key.pem")).unwrap();
    let other = || {
        let random = SystemRandom::new();
        let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &random);
        PrivatePkcs8KeyDer::from(key.unwrap().as_ref().to_vec()).into()
    };
    let server = |version, key| {
        let cert = CertificateDer::from_pem_file(file("server.pem")).unwrap();
        Server::with_key(vec![cert], key, &[version], |_, peer| {
            say(peer, &ok("safe"))
        })
    };
    for version in [&TLS12, &TLS13] {
        let good = server(version, own());
        let request = Request::get(good.url("/"));
        assert_eq!(fetch(&client(), &request, &options()).unwrap().1, b"safe");
        let bad = server(version, other());
        assert_eq!(
            problem(&client(), &bad.url("/")),
            TlsProblem::BadCertificate,
            "{version:?}"
        );
        assert!(bad.got().is_empty(), "{version:?}");
    }
}

/// Python accepts this one: OpenSSL takes any certificate of the store as it is.
#[test]
fn an_authority_certificate_as_server_certificate_is_refused() {
    let server = server("self-signed.pem");
    let client = client_with("self-signed.pem", &[]);
    assert_eq!(
        problem(&client, &server.url("/")),
        TlsProblem::BadCertificate
    );
}

#[test]
fn a_server_with_nothing_in_common_is_named_so() {
    // The alerts `handshake_failure` and `protocol_version`.
    for alert in [40, 70] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap().0;
            assert!(stream.read(&mut [0; 4096]).unwrap() > 0);
            stream.write_all(&[21, 3, 3, 0, 2, 2, alert]).unwrap();
            // Until the client has read it.
            let _ = stream.read(&mut [0; 4096]);
        });
        let e = failure(
            &store(Some(testdata("tls/ca.pem").into()), None),
            &url,
            &options(),
        );
        assert_eq!(e.tls(), Some(TlsProblem::Handshake));
        assert!(
            e.to_string()
                .contains("no TLS version, cipher or kind of key"),
            "{e}"
        );
        server.join().unwrap();
    }
}

#[test]
fn a_server_without_tls_is_a_tls_error() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0; 4096]);
            say(&mut stream, b"HTTP/1.1 400 Bad Request\r\n\r\n");
        }
    });
    let url = format!("https://localhost:{port}/");
    assert_eq!(problem(&client(), &url), TlsProblem::Handshake);
}

/// A store of its own, removed at the end.
pub struct Dir(pub PathBuf);

impl Dir {
    pub fn new(name: &str) -> Dir {
        let path = std::env::temp_dir().join(format!("wfp-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Dir(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn store(file: Option<OsString>, dir: Option<OsString>) -> Client {
    let mut env = Vec::new();
    env.extend(file.map(|f| ("SSL_CERT_FILE".into(), f)));
    env.extend(dir.map(|d| ("SSL_CERT_DIR".into(), d)));
    Client::new(env)
}

#[test]
fn the_store_is_found_through_the_two_variables() {
    let server = server("server.pem");
    let get = |client: &Client| fetch(client, &Request::get(server.url("/")), &options());
    let ca = testdata("tls/ca.pem");
    let (full, empty) = (Dir::new("full"), Dir::new("empty"));
    // `openssl x509 -subject_hash`
    std::fs::copy(&ca, full.0.join("17d31575.0")).unwrap();
    let missing = empty.0.join("missing");

    // The file, the directory, and a list of directories of which some do not exist.
    get(&store(Some(ca.clone().into()), Some(OsString::new()))).unwrap();
    get(&store(Some(OsString::new()), Some(full.0.clone().into()))).unwrap();
    let list = std::env::join_paths([&missing, &empty.0, &full.0]).unwrap();
    get(&store(Some(missing.clone().into()), Some(list))).unwrap();

    // Nothing usable is an error of its own, not an unknown authority.
    let junk = empty.0.join("junk.pem");
    let bad = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    std::fs::write(&junk, bad).unwrap();
    for file in [&missing, &junk, &empty.0] {
        let client = store(Some(file.clone().into()), Some(OsString::new()));
        let e = get(&client).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::CertificateStore, "{e}");
        assert!(e.to_string().contains("no usable certificate"), "{e}");
        // Plain http does not need the store.
        let plain = Server::fixed(ok(""));
        fetch(&client, &Request::get(plain.url("/")), &options()).unwrap();
    }
    assert!(server.got().len() == 3);
}

#[test]
fn a_store_that_cannot_be_loaded_is_tried_again() {
    let server = server("server.pem");
    let dir = Dir::new("late");
    let file = dir.0.join("ca.pem");
    let client = store(Some(file.clone().into()), Some(OsString::new()));
    let get = || fetch(&client, &Request::get(server.url("/")), &options());
    assert_eq!(get().unwrap_err().kind(), ErrorKind::CertificateStore);
    std::fs::copy(testdata("tls/ca.pem"), &file).unwrap();
    assert_eq!(get().unwrap().1, b"safe");
}

#[test]
fn the_store_is_read_once_per_client() {
    let server = server("server.pem");
    let dir = Dir::new("once");
    let file = dir.0.join("ca.pem");
    std::fs::copy(testdata("tls/ca.pem"), &file).unwrap();
    let client = store(Some(file.clone().into()), Some(OsString::new()));
    fetch(&client, &Request::get(server.url("/")), &options()).unwrap();
    std::fs::remove_file(file).unwrap();
    fetch(&client.clone(), &Request::get(server.url("/")), &options()).unwrap();
}

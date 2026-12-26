//! A server that answers with whatever bytes a test wants.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{ServerConfig, ServerConnection, StreamOwned, SupportedProtocolVersion};

use super::testdata;

pub trait Peer: Read + Write + Send {}
impl<T: Read + Write + Send> Peer for T {}

/// One request as it arrived.
#[derive(Clone, Debug)]
pub struct Got {
    /// Request line and headers.
    pub head: String,
    pub body: Vec<u8>,
}

impl Got {
    pub fn line(&self) -> &str {
        self.head.lines().next().unwrap_or_default()
    }
    pub fn path(&self) -> &str {
        self.line().split(' ').nth(1).unwrap_or_default()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.head
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(": "))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }
}

/// Sends its certificates whatever they are; rustls itself would refuse some.
#[derive(Debug)]
struct Always(Arc<CertifiedKey>);

impl ResolvesServerCert for Always {
    fn resolve(&self, _: ClientHello) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.0))
    }
}

pub struct Server {
    pub port: u16,
    pub secure: bool,
    got: Arc<Mutex<Vec<Got>>>,
}

type Handler = dyn Fn(&Got, &mut dyn Peer) + Send + Sync;

impl Server {
    pub fn http(handler: impl Fn(&Got, &mut dyn Peer) + Send + Sync + 'static) -> Server {
        Server::start(None, Arc::new(handler))
    }

    /// `cert` names a file of `testdata/tls`.
    pub fn https(
        cert: &str,
        handler: impl Fn(&Got, &mut dyn Peer) + Send + Sync + 'static,
    ) -> Server {
        let chain = CertificateDer::pem_file_iter(testdata("tls").join(cert));
        Server::with_chain(chain.unwrap().map(Result::unwrap).collect(), handler)
    }

    /// The first of `chain` is for the one key of `testdata/tls`.
    pub fn with_chain(
        chain: Vec<CertificateDer<'static>>,
        handler: impl Fn(&Got, &mut dyn Peer) + Send + Sync + 'static,
    ) -> Server {
        let key = testdata("tls/test-only-server.key.pem");
        let key = PrivateKeyDer::from_pem_file(key).unwrap();
        Server::with_key(chain, key, rustls::DEFAULT_VERSIONS, handler)
    }

    /// It signs with `key`, whatever the certificate says, and speaks these `versions` only.
    pub fn with_key(
        chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
        versions: &[&'static SupportedProtocolVersion],
        handler: impl Fn(&Got, &mut dyn Peer) + Send + Sync + 'static,
    ) -> Server {
        let config = Server::config(chain, key, versions);
        Server::start(Some(config), Arc::new(handler))
    }

    /// Shakes hands, and takes nothing after that. The answer is its port.
    pub fn deaf() -> u16 {
        let file = |name: &str| testdata("tls").join(name);
        let chain = vec![CertificateDer::from_pem_file(file("server.pem")).unwrap()];
        let key = PrivateKeyDer::from_pem_file(file("test-only-server.key.pem")).unwrap();
        let config = Server::config(chain, key, rustls::DEFAULT_VERSIONS);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let mut held = Vec::new();
            for mut stream in listener.incoming().flatten() {
                let mut session = ServerConnection::new(Arc::clone(&config)).unwrap();
                let _ = session.complete_io(&mut stream);
                held.push(stream);
            }
        });
        port
    }

    fn config(
        chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
        versions: &[&'static SupportedProtocolVersion],
    ) -> Arc<ServerConfig> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let key = provider.key_provider.load_private_key(key).unwrap();
        let config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(versions)
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Always(Arc::new(CertifiedKey::new(chain, key)))));
        Arc::new(config)
    }

    /// Always the same answer.
    pub fn fixed(answer: impl Into<Vec<u8>>) -> Server {
        let answer = answer.into();
        Server::http(move |_, peer| say(peer, &answer))
    }

    fn start(tls: Option<Arc<ServerConfig>>, handler: Arc<Handler>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let got = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&got);
        let secure = tls.is_some();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (tls, seen, handler) = (tls.clone(), Arc::clone(&seen), Arc::clone(&handler));
                thread::spawn(move || {
                    let mut peer: Box<dyn Peer> = match tls {
                        None => Box::new(stream),
                        Some(config) => {
                            let session = ServerConnection::new(config).unwrap();
                            Box::new(StreamOwned::new(session, stream))
                        }
                    };
                    // A failed handshake or a client that left ends the connection.
                    let Ok(request) = read_request(&mut *peer) else {
                        return;
                    };
                    seen.lock().unwrap().push(request.clone());
                    handler(&request, &mut *peer);
                    let _ = peer.flush();
                });
            }
        });
        Server { port, secure, got }
    }

    pub fn url(&self, path: &str) -> String {
        self.url_at("127.0.0.1", path)
    }

    pub fn url_at(&self, host: &str, path: &str) -> String {
        let scheme = if self.secure { "https" } else { "http" };
        format!("{scheme}://{host}:{}{path}", self.port)
    }

    pub fn got(&self) -> Vec<Got> {
        self.got.lock().unwrap().clone()
    }
}

fn read_request(peer: &mut dyn Peer) -> io::Result<Got> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        peer.read_exact(&mut byte)?;
        head.push(byte[0]);
    }
    let mut got = Got {
        head: String::from_utf8_lossy(&head).into_owned(),
        body: Vec::new(),
    };
    let length = got
        .header("content-length")
        .map_or(0, |n| n.parse().unwrap());
    got.body = vec![0; length];
    peer.read_exact(&mut got.body)?;
    Ok(got)
}

/// Write, and ignore a client that has left.
pub fn say(peer: &mut dyn Peer, bytes: &[u8]) {
    let _ = peer.write_all(bytes);
    let _ = peer.flush();
}

pub fn reply(status: &str, headers: &str, body: &str) -> Vec<u8> {
    let length = body.len();
    format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {length}\r\n\r\n{body}").into_bytes()
}

pub fn ok(body: &str) -> Vec<u8> {
    reply("200 OK", "", body)
}

pub fn moved(status: u16, to: &str) -> Vec<u8> {
    reply(
        &format!("{status} Moved"),
        &format!("Location: {to}\r\n"),
        "",
    )
}

/// Send `bytes` one at a time, then keep the connection open, until the client leaves.
pub fn drip(peer: &mut dyn Peer, bytes: impl IntoIterator<Item = u8>) {
    for byte in bytes {
        if peer.write_all(&[byte]).and_then(|()| peer.flush()).is_err() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    wait(peer);
}

/// Say nothing until the client leaves.
pub fn wait(peer: &mut dyn Peer) {
    let _ = peer.read(&mut [0; 64]);
}

/// Join a proxy's client to `address` until both sides are done.
pub fn tunnel(address: &str, client: TcpStream) {
    let Ok(server) = TcpStream::connect(address) else {
        return;
    };
    let copy = |mut from: TcpStream, mut to: TcpStream| {
        let _ = io::copy(&mut from, &mut to);
        let _ = to.shutdown(Shutdown::Write);
    };
    let (client2, server2) = (client.try_clone().unwrap(), server.try_clone().unwrap());
    thread::spawn(move || copy(client2, server2));
    copy(server, client);
}

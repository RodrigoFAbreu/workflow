//! What no parity case of `transport` can show.

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use workflow_platform::https::Url;

use super::*;
use crate::source::{Chooser, Pins, ReleaseCache, ReleaseSource};
use crate::url::is_loopback;

const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";

fn plain() -> UrlTransport<'static> {
    UrlTransport::new([])
}

/// A server on this machine that gives every request the same answer.
struct Server {
    port: u16,
    connections: Arc<AtomicUsize>,
    over: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    fn new(answer: impl Fn(u16) -> String + Send + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (connections, over) = (Arc::<AtomicUsize>::default(), Arc::<AtomicBool>::default());
        let (count, stop) = (connections.clone(), over.clone());
        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                count.fetch_add(1, Ordering::SeqCst);
                let mut stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    if stream.read_exact(&mut byte).is_err() {
                        break;
                    }
                    request.push(byte[0]);
                }
                // The client may have gone; that is its own affair.
                let _ = stream.write_all(answer(port).as_bytes());
            }
        });
        Server {
            port,
            connections,
            over,
            thread: Some(thread),
        }
    }

    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.over.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        self.thread.take().unwrap().join().unwrap();
    }
}

/// `check_url` and the client read a URL with parsers of their own. Whatever both accept, they
/// must read as the same host, and for plain `http` that is this machine.
fn agreed(url: &str) -> bool {
    let (Ok(()), Ok(asked)) = (check_url(url), Url::parse(url)) else {
        return false;
    };
    let judged = urlsplit(url).unwrap();
    let host = asked.host().trim_start_matches('[').trim_end_matches(']');
    assert_eq!(judged.scheme, asked.scheme().as_str(), "{url}");
    assert_eq!(judged.hostname.as_deref(), Some(host), "{url}");
    if judged.scheme == "http" {
        assert!(is_loopback(Some(host)) && asked.is_loopback(), "{url}");
    }
    true
}

#[test]
fn both_parsers_name_the_same_host() {
    for host in [
        "127.0.0.1",
        "127.0.0.1:80",
        "127.0.0.1:",
        "127.9.9.9",
        "localhost",
        "LOCALHOST:1",
        "[::1]",
        "[::1]:1",
        "[::FFFF:127.0.0.1]",
        "[0:0:0:0:0:0:0:1]",
    ] {
        assert!(agreed(&format!("http://{host}/x")), "{host}");
    }
    for host in [
        "u@127.0.0.1",
        "u:p@127.0.0.1",
        "evil.invalid@127.0.0.1",
        "127.0.0.1@evil.invalid",
        "127.0.0.1:1@evil.invalid",
        "a@b@127.0.0.1",
        "127.0.0.1@localhost@evil.invalid",
        "@127.0.0.1",
        "[::1",
        "::1]",
        "[::1]evil.invalid",
        "[127.0.0.1]",
        "[v1.x]",
        "[::1%lo]",
        "[::1%25lo]",
        "[::1%3A5]",
        "evil[::1]",
        "[]",
        "127.0.0.1\\@evil.invalid",
        "evil.invalid\\@127.0.0.1",
        "127.0.0.1\\.evil.invalid",
        "127.0.0.1\t",
        "127.0.\n0.1",
        "127.0.0.1\r\n",
        "local\thost",
        "127.0.0.1%2eevil.invalid",
        "%6cocalhost",
        "localhost%00.evil.invalid",
        "127.1",
        "2130706433",
        "0177.0.0.1",
        "0x7f.0.0.1",
        "0x7f000001",
        "127.0.0.01",
        "0.0.0.0",
        "[::]",
        "127.0.0.1.",
        "localhost.",
        "127.0.0.1:x",
        "127.0.0.1:99999",
        "127.0.0.1:-1",
        "127.0.0.1:1:2",
        "127.0.0.1: 1",
        "127.0.0.1:+1",
        "127.0.0.1:1_0",
        "",
        ":80",
        "localhost.evil.invalid",
        "127.0.0.1.evil.invalid",
        "10.0.0.1",
        "[::ffff:10.0.0.1]",
        "[::2]",
        "\u{ff11}27.0.0.1",
        "\u{217c}ocalhost",
        "127\u{3002}0.0.1",
        "loc\u{ad}alhost",
        "localhost\u{ff0f}.evil.invalid",
        " localhost",
    ] {
        let url = format!("http://{host}/x");
        assert!(!agreed(&url), "{host}");
        let error = plain().read(&url, 9, None, None).unwrap_err().to_string();
        // Judged first by the Manager's own rule, before the client sees it.
        if let Err(refused) = check_url(&url) {
            assert!(error.contains(&refused.to_string()), "{host}: {error}");
        }
    }

    let pieces = [
        "127.0.0.1",
        "localhost",
        "evil.invalid",
        "[::1]",
        "::1",
        "[",
        "]",
        "@",
        ":",
        "/",
        "\\",
        "?",
        "#",
        "%",
        "%40",
        "%2f",
        "\t",
        "\n",
        " ",
        ".",
        "0",
        "1",
        "u",
        "//",
        ";",
        "\u{e9}",
        "[::1%",
        "A",
    ];
    let mut state = 1_u64;
    let mut accepted = 0;
    for _ in 0..300_000 {
        let mut next = |below: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize % below
        };
        let scheme = ["http://", "https://", "HTTP://", "http:/"][next(4)];
        let rest: String = (0..=next(5)).map(|_| pieces[next(pieces.len())]).collect();
        accepted += usize::from(agreed(&format!("{scheme}{rest}")));
    }
    assert!(accepted > 1000, "{accepted}");
}

/// The same for a redirect: nothing but the first request may go out.
#[test]
fn a_redirect_to_an_odd_host_asks_nobody() {
    for host in [
        "u@127.0.0.1:PORT",
        "evil.invalid@127.0.0.1:PORT",
        "a@b@127.0.0.1:PORT",
        "[::1%25lo]:PORT",
        "127.1:PORT",
        "2130706433:PORT",
        "0177.0.0.1:PORT",
        "0x7f.0.0.1:PORT",
        "127.0.0.1.:PORT",
        "localhost.:PORT",
        "%6cocalhost:PORT",
        "127.0.0.1:PORT\\@evil.invalid",
        "0.0.0.0:PORT",
        "127.0.0.1:PORT:",
        "127.0.0.1:+PORT",
        "[127.0.0.1]:PORT",
        "evil.invalid:PORT",
    ] {
        let server = Server::new(move |port| {
            let host = host.replace("PORT", &port.to_string());
            format!("HTTP/1.1 302 Found\r\nLocation: http://{host}/y\r\nContent-Length: 0\r\n\r\n")
        });
        let url = format!("http://127.0.0.1:{}/x", server.port);
        assert!(plain().read(&url, 9, None, None).is_err(), "{host}");
        assert_eq!(server.connections(), 1, "{host}");
    }
}

/// The chooser goes offline for the Manager's own failures only, where Python also takes an
/// `OSError`: none may come out of a listing.
#[test]
fn every_failure_of_the_network_is_the_managers_own() {
    // No server of another test takes the port that is free again: they all use 127.0.0.1.
    let refused = TcpListener::bind("127.0.0.2:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let answers = [
        "",
        "HTTP/1.1 500 x\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 99999\r\n\r\n",
        "HTTP/1.1 302 Found\r\nLocation: http://evil.invalid/\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 302 Found\r\nLocation: /\r\nContent-Length: 0\r\n\r\n",
    ];
    let servers = answers.map(|answer| Server::new(move |_| answer.to_owned()));
    let mut proxies: Vec<_> = servers
        .iter()
        .map(|server| format!("http://127.0.0.1:{}", server.port))
        .collect();
    proxies.extend([
        format!("http://{refused}"),
        "socks5://127.0.0.1:1".into(),
        "http:/x".into(),
    ]);
    let dir = std::env::temp_dir();
    for proxy in proxies {
        // The listing's host is behind the proxy: this asks no one else.
        let transport = UrlTransport::new([("https_proxy".into(), proxy.clone().into())]);
        let listing = "https://api.github.com/repos/a/b/releases?per_page=100";
        for deadline in [
            Deadline::after(Duration::from_secs(20)),
            Deadline::after(Duration::ZERO),
        ] {
            let expired = deadline.remaining().is_zero();
            match transport
                .read(listing, 9, Some(&deadline), None)
                .unwrap_err()
            {
                SourceError::Discovery(error) => assert!(error.expired && expired, "{proxy}"),
                SourceError::Unavailable(error) => {
                    assert!(!expired, "{proxy}");
                    assert_eq!(error.kind, Some("fetch-url"), "{proxy}");
                    assert_eq!(error.source.as_deref(), Some(listing), "{proxy}");
                }
                other => panic!("{proxy}: {other}"),
            }
        }
        let text = r#"{"schema_version": 1, "repository": "a/b", "releases": {}}"#;
        let pins = Pins::parse(text, Path::new("pins.json")).unwrap();
        let default = "https://github.com/RodrigoFAbreu/workflow/releases/download/v{version}/";
        let source = ReleaseSource::new(default, &transport).unwrap();
        let mut cache = ReleaseCache::new(&dir.join("wm-no-such-cache"), Some(source), &pins);
        cache.discover = true;
        let mut chooser = Chooser::new(&cache, ["1.0.0".to_owned()], None);
        assert_eq!(chooser.next().unwrap().unwrap(), "1.0.0", "{proxy}");
        assert!(chooser.offline.is_some(), "{proxy}");
    }
}

/// Python's network guard ends a run that looks up this machine's own name.
#[test]
fn a_file_on_this_machine_by_address() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
    for host in ["", "localhost", "127.0.0.1"] {
        let url = format!("file://{host}{file}");
        assert!(plain().read(&url, 1 << 20, None, None).is_ok(), "{host}");
    }
    let refused = plain().read(&format!("file://192.0.2.1{file}"), 9, None, None);
    let text = refused.unwrap_err().to_string();
    assert!(
        text.ends_with("<urlopen error file:// scheme is supported only on localhost>"),
        "{text}"
    );
}

#[test]
fn a_loopback_server_is_asked_once() {
    let server = Server::new(|_| OK.to_owned());
    let url = format!("http://127.0.0.1:{}/x", server.port);
    assert_eq!(plain().read(&url, 5, None, None).unwrap(), b"hello");
    assert!(plain().read(&url, 4, None, None).is_err());
    assert_eq!(server.connections(), 2);
}

/// `urllib` raises `HTTPError` for every status but 2xx that it does not follow.
#[test]
fn only_a_2xx_answer_is_a_file() {
    for status in ["300 Many", "302 Found", "304 Not Modified", "399 Odd"] {
        let server =
            Server::new(move |_| format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n"));
        let url = format!("http://127.0.0.1:{}/x", server.port);
        let error = plain().read(&url, 5, None, None).unwrap_err().to_string();
        let expected = format!("HTTP Error {}: ", &status[..3]);
        assert!(error.contains(&expected), "{error}");
    }
}

/// The connection of an expired read is closed, whether it is one to the server or to a proxy.
#[test]
fn an_expired_read_ends_in_time_and_hangs_up() {
    let ok = "HTTP/1.1 200 OK\r\n";
    for (start, drip, proxied) in [
        (String::new(), "", false),
        ("HTTP/1.1 2".to_owned(), "", false),
        (ok.to_owned(), "x", false),
        (ok.to_owned(), "X: y\r\n", false),
        (format!("{ok}\r\n"), "x", false),
        (format!("{ok}Content-Length: 9\r\n\r\nhel"), "", false),
        (String::new(), "", true),
        (ok.to_owned(), "x", true),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let shown = format!("{start:?} {drip:?} {proxied}");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_millis(20)))
                .unwrap();
            let begun = Instant::now();
            let mut sent = stream.write_all(start.as_bytes());
            while begun.elapsed() < Duration::from_secs(30) {
                let gone = match stream.read(&mut [0; 4096]) {
                    Ok(count) => count == 0,
                    // A child of another test that ends interrupts a read with a timeout.
                    Err(e) => {
                        !matches!(e.kind(), IoErrorKind::WouldBlock | IoErrorKind::Interrupted)
                    }
                };
                if gone || sent.is_err() {
                    return true;
                }
                sent = stream.write_all(drip.as_bytes());
            }
            false
        });
        let here = format!("http://{address}");
        let (env, url) = match proxied {
            true => (
                Some(("https_proxy".into(), here.into())),
                "https://release.invalid/".to_owned(),
            ),
            false => (None, here),
        };
        let begun = Instant::now();
        let deadline = Deadline::after(Duration::from_millis(400));
        let error = UrlTransport::new(env)
            .read(&url, 1 << 20, Some(&deadline), None)
            .unwrap_err();
        assert!(
            matches!(error, SourceError::Discovery(e) if e.expired),
            "{shown}"
        );
        assert!(begun.elapsed() < Duration::from_secs(10), "{shown}");
        // For a machine so slow that the read never connected.
        drop(TcpStream::connect(address));
        assert!(
            server.join().unwrap(),
            "{shown}: the connection was left open"
        );
    }
}

/// A server that answers its connections one after the other, each with parts that it sends after
/// a wait of so many milliseconds. It then waits for the client to hang up, and the thread says
/// of each connection whether that happened.
fn in_turn(answers: Vec<Vec<(u64, String)>>) -> (SocketAddr, JoinHandle<Vec<bool>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let thread = std::thread::spawn(move || {
        let serve = |parts: Vec<(u64, String)>| {
            let (mut stream, _) = listener.accept().unwrap();
            for (wait, part) in parts {
                std::thread::sleep(Duration::from_millis(wait));
                let _ = stream.write_all(part.as_bytes());
            }
            stream
                .set_read_timeout(Some(Duration::from_millis(20)))
                .unwrap();
            let begun = Instant::now();
            while begun.elapsed() < Duration::from_secs(30) {
                match stream.read(&mut [0; 4096]) {
                    Ok(0) => return true,
                    Ok(_) => {}
                    Err(e) => {
                        if !matches!(e.kind(), IoErrorKind::WouldBlock | IoErrorKind::Interrupted) {
                            return true;
                        }
                    }
                }
            }
            false
        };
        answers.into_iter().map(serve).collect()
    });
    (address, thread)
}

/// The answer that leads to the page of this number.
fn moved(number: usize) -> String {
    format!("HTTP/1.1 302 Found\r\nLocation: /{number}\r\nContent-Length: 0\r\n\r\n")
}

/// Redirects, headers and body share one deadline: a bound for each of them would let these reads
/// last 3.5 seconds.
#[test]
fn one_deadline_covers_a_slow_start_and_the_silence_after_it() {
    let late = "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhel".to_owned();
    for (shown, answers) in [
        (
            "a redirect, then silence",
            vec![vec![(0, moved(1))], vec![]],
        ),
        (
            "a slow redirect, then silence",
            vec![vec![(1500, moved(1))], vec![]],
        ),
        (
            "late headers and a body that stops",
            vec![vec![(1500, late)]],
        ),
    ] {
        let hops = answers.len();
        let (address, server) = in_turn(answers);
        let transport = plain();
        let begun = Instant::now();
        let deadline = Deadline::after(Duration::from_secs(2));
        let error = transport
            .read(
                &format!("http://{address}/x"),
                1 << 20,
                Some(&deadline),
                None,
            )
            .unwrap_err();
        let elapsed = begun.elapsed();
        assert!(
            matches!(error, SourceError::Discovery(e) if e.expired),
            "{shown}"
        );
        assert!(elapsed >= Duration::from_secs(2), "{shown}: {elapsed:?}");
        assert!(
            elapsed < Duration::from_millis(3250),
            "{shown}: {elapsed:?}"
        );
        // For a machine so slow that the last request never connected.
        drop(TcpStream::connect(address));
        assert_eq!(
            server.join().unwrap(),
            vec![true; hops],
            "{shown}: a connection was left open"
        );
        drop(transport);
    }
}

/// So is the connection of a read that ended well or was refused, at every step of a redirect,
/// while the transport lives on.
#[test]
fn a_read_that_did_not_expire_hangs_up_too() {
    let redirects = |count: usize, last: &str| -> Vec<Vec<(u64, String)>> {
        let mut answers: Vec<_> = (0..count).map(|number| vec![(0, moved(number))]).collect();
        answers.push(vec![(0, last.to_owned())]);
        answers
    };
    for (shown, answers, cap, kind) in [
        ("a good read", redirects(0, OK), 5, None),
        (
            "an oversize body",
            redirects(0, OK),
            4,
            Some("source-response"),
        ),
        ("a redirected read", redirects(1, OK), 5, None),
        ("five redirects", redirects(5, OK), 5, None),
        (
            "a sixth redirect",
            redirects(5, &moved(5)),
            5,
            Some("fetch-url"),
        ),
    ] {
        let hops = answers.len();
        let (address, server) = in_turn(answers);
        let transport = plain();
        let deadline = Deadline::after(Duration::from_secs(20));
        let url = format!("http://{address}/x");
        match (transport.read(&url, cap, Some(&deadline), None), kind) {
            (Ok(read), None) => assert_eq!(read, b"hello", "{shown}"),
            (Err(SourceError::Unavailable(error)), Some(_)) => {
                assert_eq!(error.kind, kind, "{shown}")
            }
            (other, _) => panic!("{shown}: {other:?}"),
        }
        assert_eq!(
            server.join().unwrap(),
            vec![true; hops],
            "{shown}: a connection was left open"
        );
        drop(transport);
    }
}

/// The body of an answer that leads to another page belongs to no one, however long it is.
#[test]
fn the_body_of_a_redirect_is_not_read() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 4096]);
        let _ = stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /next\r\n\r\n");
        let begun = Instant::now();
        let mut sent = 0;
        while begun.elapsed() < Duration::from_secs(30) {
            match stream.write(&[b'x'; 65536]) {
                Ok(count) => sent += count,
                Err(_) => break,
            }
        }
        drop(stream);
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 4096]);
        stream.write_all(OK.as_bytes()).unwrap();
        sent
    });
    let read = plain().read(&format!("http://{address}/x"), 5, None, None);
    assert_eq!(read.unwrap(), b"hello");
    // What the buffers of the system take, and no more.
    let sent = server.join().unwrap();
    assert!(sent < 64 << 20, "{sent}");
}

/// An answer that is not HTTP is a failure of the fetch, for a read and for a copy.
#[test]
fn a_broken_answer_is_unavailable() {
    for (answer, text) in [
        ("no answer\r\n\r\n", "is not valid HTTP/1.1"),
        (
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nno size\r\n",
            "",
        ),
        (
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel",
            "IncompleteRead",
        ),
    ] {
        let server = Server::new(move |_| answer.to_owned());
        let transport = plain();
        let url = format!("http://127.0.0.1:{}", server.port);
        let source = ReleaseSource::new(&format!("{url}/{{version}}"), &transport).unwrap();
        let dest = std::env::temp_dir().join(format!("wm-broken-{}", server.port));
        let copied = source.fetch("1.0.0", "a", &dest);
        let _ = fs::remove_file(&dest);
        for (error, from) in [
            (transport.read(&url, 100, None, None).unwrap_err(), &url),
            (
                source.read("1.0.0", "a", 100, None).unwrap_err(),
                &format!("{url}/1.0.0/a"),
            ),
            (copied.unwrap_err(), &format!("{url}/1.0.0/a")),
        ] {
            let SourceError::Unavailable(error) = error else {
                panic!("{answer:?}: {error:?}")
            };
            assert_eq!(error.kind, Some("fetch-url"), "{answer:?}");
            let start = format!("cannot fetch {from}: ");
            assert!(error.message.starts_with(&start), "{}", error.message);
            assert!(error.message.contains(text), "{}", error.message);
        }
    }
}

#[test]
fn an_escaped_character_in_the_host_is_refused() {
    let transport = plain();
    for url in [
        "http://127.0.0.1%2eexample.com/{version}/",
        "https://a%2fb.example/{version}/",
        "https://me%40x@a%2fb.example/{version}/",
        "https://[::1%25lo]/{version}/",
        "ftp://a%2fb.example/{version}/",
    ] {
        let expected = format!(
            "refusing release source {}: the host holds an escaped character",
            py_repr_str(url)
        );
        let error = ReleaseSource::new(url, &transport).err().unwrap();
        assert_eq!(error.to_string(), expected);
    }
    for url in [
        "https://me%40x@example.com/{version}/%20/",
        "file://a%2fb/{version}/",
    ] {
        assert!(ReleaseSource::new(url, &transport).is_ok(), "{url}");
    }
    let server = Server::new(|port| {
        format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1%2e:{port}/y\r\n\
             Content-Length: 0\r\n\r\n"
        )
    });
    let url = format!("http://127.0.0.1:{}/x", server.port);
    let error = transport.read(&url, 9, None, None).unwrap_err().to_string();
    assert!(
        error.contains("the host holds an escaped character"),
        "{error}"
    );
    assert_eq!(server.connections(), 1);
}

#[test]
fn a_file_address_does_not_go_to_a_proxy() {
    let server = Server::new(|_| OK.to_owned());
    let proxy = format!("http://127.0.0.1:{}", server.port);
    let transport = UrlTransport::new([
        ("file_proxy".into(), proxy.clone().into()),
        ("all_proxy".into(), proxy.into()),
        ("no_proxy".into(), "".into()),
    ]);
    let url = concat!("file://", env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
    let read = transport.read(url, 1 << 20, None, None).unwrap();
    assert_eq!(
        read,
        fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap()
    );
    assert_eq!(server.connections(), 0);
}

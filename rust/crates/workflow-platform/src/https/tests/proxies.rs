//! Proxies on the wire. The choice of the proxy is in `tables`.

use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use super::server::{drip, ok, say, tunnel, wait, Server};
use super::*;

/// A `CONNECT` proxy on loopback that asks for `credentials` (base64), if any.
struct Proxy {
    port: u16,
    heads: Arc<Mutex<Vec<String>>>,
}

impl Proxy {
    fn start(credentials: Option<&'static str>) -> Proxy {
        Proxy::with(credentials, b"HTTP/1.1 200 Connected\r\n\r\n".to_vec())
    }

    /// Opens the tunnel with `answer`.
    fn answering(answer: Vec<u8>) -> Proxy {
        Proxy::with(None, answer)
    }

    fn with(credentials: Option<&'static str>, answer: Vec<u8>) -> Proxy {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let heads = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&heads);
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let (seen, answer) = (Arc::clone(&seen), answer.clone());
                thread::spawn(move || {
                    let head = read_head(&mut stream);
                    seen.lock().unwrap().push(head.clone());
                    let wanted = credentials.map(|c| format!("Proxy-Authorization: Basic {c}\r\n"));
                    if wanted.is_some_and(|line| !head.contains(&line)) {
                        say(&mut stream, b"HTTP/1.1 407 Who are you\r\n\r\n");
                        return;
                    }
                    say(&mut stream, &answer);
                    let target = head.split(' ').nth(1).unwrap().to_string();
                    tunnel(&target, stream);
                });
            }
        });
        Proxy { port, heads }
    }

    fn heads(&self) -> Vec<String> {
        self.heads.lock().unwrap().clone()
    }
}

fn read_head(stream: &mut TcpStream) -> String {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|n| n > 0) {
        head.push(byte[0]);
    }
    String::from_utf8(head).unwrap()
}

fn through(variables: &[&str], setting: &str) -> Client {
    let env: Vec<_> = variables.iter().map(|name| (*name, setting)).collect();
    client_with("ca.pem", &env)
}

const BOTH: [&str; 2] = ["http_proxy", "https_proxy"];

#[test]
fn a_request_goes_through_a_tunnel() {
    let secure = Server::https("server.pem", |_, peer| say(peer, &ok("safe")));
    let plain = Server::fixed(ok("plain"));
    for server in [&secure, &plain] {
        let proxy = Proxy::start(None);
        let client = through(&BOTH, &format!("http://127.0.0.1:{}", proxy.port));
        let request = Request::get(server.url_at("localhost", "/x")).header("Authorization", "a");
        assert_eq!(fetch(&client, &request, &options()).unwrap().0, 200);
        let heads = proxy.heads();
        assert_eq!(heads.len(), 1);
        let line = format!("CONNECT localhost:{} HTTP/1.1\r\n", server.port);
        assert!(heads[0].starts_with(&line), "{heads:?}");
        assert!(!heads[0].to_lowercase().contains("authorization"));
        assert_eq!(server.got()[0].line(), "GET /x HTTP/1.1");
    }
}

#[test]
fn the_password_goes_to_the_proxy_only() {
    // user: "us er", password: "p@ss:w/rd%"
    let coded = "dXMgZXI6cEBzczp3L3JkJQ==";
    let proxy = Proxy::start(Some(coded));
    let secure = Server::https("server.pem", |_, peer| say(peer, &ok("safe")));
    let plain = Server::fixed(ok("plain"));
    let setting = format!("http://us%20er:p%40ss%3Aw%2Frd%25@127.0.0.1:{}", proxy.port);
    for server in [&secure, &plain] {
        let request = Request::get(server.url_at("localhost", "/"));
        fetch(&through(&BOTH, &setting), &request, &options()).unwrap();
        let got = &server.got()[0];
        assert_eq!(got.header("proxy-authorization"), None);
        assert!(!got.head.contains(coded));
    }

    // Without the password, with half of the credentials, and with a wrong one.
    for user_info in ["", "user@", "user:@", "user:wrong@"] {
        let setting = format!("http://{user_info}127.0.0.1:{}", proxy.port);
        let e = failure(&through(&BOTH, &setting), &secure.url("/"), &options());
        assert_eq!((e.kind(), e.status()), (ErrorKind::Proxy, Some(407)), "{e}");
    }
    assert_eq!(secure.got().len(), 1);
}

#[test]
fn the_proxy_resolves_the_target() {
    let target = Server::fixed(ok("found"));
    let to = format!("127.0.0.1:{}", target.port);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        assert!(read_head(&mut stream).starts_with("CONNECT inner.test:80 HTTP/1.1\r\n"));
        say(&mut stream, b"HTTP/1.1 200 OK\r\n\r\n");
        tunnel(&to, stream);
    });
    let mut client = through(&BOTH, "http://proxy.test");
    client.lookup = Arc::new(move |host, port| {
        assert_eq!((host, port), ("proxy.test", 80));
        Ok(vec![address])
    });
    let request = Request::get("http://inner.test/");
    assert_eq!(fetch(&client, &request, &options()).unwrap().1, b"found");
}

#[test]
fn an_https_proxy_is_checked_like_a_server() {
    let target = Server::fixed(ok("found"));
    let to = format!("127.0.0.1:{}", target.port);
    let answer = move |_: &server::Got, peer: &mut dyn server::Peer| {
        // One exchange is enough: answer the request inside the tunnel here.
        say(peer, b"HTTP/1.1 200 OK\r\n\r\n");
        let mut inner = TcpStream::connect(&to).unwrap();
        let mut request = [0; 4096];
        let n = peer.read(&mut request).unwrap();
        std::io::Write::write_all(&mut inner, &request[..n]).unwrap();
        let mut reply = Vec::new();
        inner.read_to_end(&mut reply).unwrap();
        say(peer, &reply);
    };
    let proxy = Server::https("server.pem", answer);
    let setting = proxy.url_at("localhost", "");
    let client = through(&["http_proxy"], &setting);
    let request = Request::get("http://inner.test/");
    assert_eq!(fetch(&client, &request, &options()).unwrap().1, b"found");
    let stranger = client_with("unknown-ca.pem", &[("http_proxy", &setting)]);
    let e = failure(&stranger, "http://inner.test/", &options());
    assert_eq!(e.tls(), Some(TlsProblem::UnknownIssuer));
}

#[test]
fn no_proxy_and_the_scheme_decide_who_is_asked() {
    let server = Server::fixed(ok("direct"));
    // Nothing listens on port 1: a request that uses the proxy fails.
    let dead = "http://127.0.0.1:1";
    let url = server.url_at("localhost", "/");
    for no_proxy in ["localhost", "*", ".localhost", "x, LOCALHOST ,y"] {
        let client = client_with("ca.pem", &[("http_proxy", dead), ("no_proxy", no_proxy)]);
        fetch(&client, &Request::get(&url), &options()).unwrap();
    }
    for name in ["https_proxy", "ALL_PROXY", "all_proxy"] {
        fetch(&through(&[name], dead), &Request::get(&url), &options()).unwrap();
    }
    for name in ["http_proxy", "HTTP_PROXY"] {
        let e = failure(&through(&[name], dead), &url, &options());
        assert_eq!(e.kind(), ErrorKind::Connection);
    }
}

#[test]
fn every_hop_chooses_its_own_proxy() {
    let target = Server::fixed(ok("landed"));
    let to = target.url_at("127.0.0.1", "/n");
    let first = Server::http(move |_, peer| say(peer, &server::moved(302, &to)));
    let proxy = Proxy::start(Some("dTpw"));
    let setting = format!("http://u:p@127.0.0.1:{}", proxy.port);
    let client = client_with(
        "ca.pem",
        &[("http_proxy", &setting), ("no_proxy", "127.0.0.1")],
    );
    let request = Request::get(first.url_at("localhost", "/"));
    fetch(&client, &request, &options()).unwrap();
    assert_eq!(proxy.heads().len(), 1);
    assert_eq!(target.got()[0].header("proxy-authorization"), None);
}

/// What `http.client` makes of the same answers, by CPython 3.14.
#[test]
fn the_head_of_a_proxys_answer_is_read_as_in_python() {
    let headers = |count: usize| {
        let lines: String = (0..count).map(|n| format!("X-{n}: a\r\n")).collect();
        format!("HTTP/1.1 200 OK\r\n{lines}\r\n").into_bytes()
    };
    let line = |size: usize| {
        let head = [b"HTTP/1.1 200 OK\r\nX: ".to_vec(), vec![b'a'; size - 5]].concat();
        [&head[..], b"\r\n\r\n"].concat()
    };
    let tunnels = [
        headers(0),
        headers(21),
        headers(99),
        line(65536),
        [vec![b'a'; 60000], b"\r\n".to_vec()].concat().repeat(3),
        b"HTTP/1.0 200 OK\n\n".to_vec(),
        b"HTTP/1.1 200\r\n\r\n".to_vec(),
        b"HTTP/9 +200 \r\n\r\n".to_vec(),
        b"HTTP/1.1 200 \xc3\xa9\xff\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nX Y: a\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nno colon\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nX : a\r\n folded\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nX: \0\x01\xff\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n".to_vec(),
    ];
    let secure = Server::https("server.pem", |_, peer| say(peer, &ok("safe")));
    for (at, mut head) in tunnels.into_iter().enumerate() {
        if head.starts_with(b"a") {
            head = [b"HTTP/1.1 200 OK\r\n", &head[..], b"\r\n"].concat();
        }
        let proxy = Proxy::answering(head);
        let client = through(&BOTH, &format!("http://127.0.0.1:{}", proxy.port));
        let request = Request::get(secure.url_at("localhost", "/"));
        let got = fetch(&client, &request, &options());
        assert_eq!(
            got.map(|(_, body)| body).ok(),
            Some(b"safe".to_vec()),
            "{at}"
        );
    }
    for (head, status) in [
        (headers(100), None),
        (line(65537), None),
        (
            [b"HTTP/1.1 200 ".to_vec(), vec![b'a'; 65536]].concat(),
            None,
        ),
        (b"\r\nHTTP/1.1 200 OK\r\n\r\n".to_vec(), None),
        (b"HTTP/1.1 OK\r\n\r\n".to_vec(), None),
        (b"HTTP/1.1 99 OK\r\n\r\n".to_vec(), None),
        (b"HTTP/1.1 1000 OK\r\n\r\n".to_vec(), None),
        (b"http/1.1 200 OK\r\n\r\n".to_vec(), None),
        (
            b"HTTP/1.1 100 C\r\n\r\nHTTP/1.1 200 OK\r\n\r\n".to_vec(),
            Some(100),
        ),
        (b"HTTP/1.1 204 OK\r\n\r\n".to_vec(), Some(204)),
        (b"HTTP/1.1 407 Who\r\nX Y: a\r\n\r\n".to_vec(), Some(407)),
    ] {
        let proxy = Proxy::answering(head);
        let setting = format!("http://user:hidden@127.0.0.1:{}", proxy.port);
        let e = failure(&through(&BOTH, &setting), "https://inner.test/", &options());
        assert_eq!((e.kind(), e.status()), (ErrorKind::Proxy, status), "{e}");
        assert!(!format!("{e} {e:?}").contains("hidden"));
    }
}

#[test]
fn a_bad_proxy_is_told_apart_and_bounded() {
    let url = "https://inner.test/";
    let answer = |bytes: &'static [u8]| Server::http(move |_, peer| say(peer, bytes));
    for (bytes, status) in [
        (&b"HTTP/1.1 502 Bad\r\n\r\n"[..], Some(502)),
        (b"HTTP/1.1 201 Odd\r\n\r\n", Some(201)),
        (b"", None),
        (b"HTTP/1.1 200", None),
        (b"garbage\r\n", None),
    ] {
        let client = through(&BOTH, &answer(bytes).url(""));
        let e = failure(&client, url, &options());
        assert_eq!((e.kind(), e.status()), (ErrorKind::Proxy, status), "{e}");
    }
    let endless = Server::http(|_, peer| {
        say(peer, b"HTTP/1.1 200 OK\r\nX: ");
        while peer.write_all(&[b'x'; 4096]).is_ok() {}
    });
    let e = failure(&through(&BOTH, &endless.url("")), url, &options());
    assert_eq!((e.kind(), e.status()), (ErrorKind::Proxy, None), "{e}");

    let silent = Server::http(|_, peer| wait(peer));
    let slow_head = Server::http(|_, peer| {
        say(peer, b"HTTP/1.1 200 OK\r\nX: ");
        drip(peer, std::iter::repeat(b'x'));
    });
    for server in [silent, slow_head] {
        let client = through(&BOTH, &server.url(""));
        let limit = options().deadline(Instant::now() + SHORT);
        let (e, took) = timed(|| failure(&client, url, &limit));
        assert_eq!(e.kind(), ErrorKind::Deadline, "{e}");
        assert!(took < Duration::from_secs(3));
        let (e, took) = timed(|| failure(&client, url, &Options::new(SHORT, 1)));
        assert_eq!(e.kind(), ErrorKind::Timeout, "{e}");
        assert!(took < Duration::from_secs(3));
    }
}

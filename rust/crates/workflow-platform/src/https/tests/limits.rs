//! Deadline, per-operation timeout, size, short bodies and interrupts.

use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;

use super::server::{drip, moved, ok, reply, say, wait, Server};
use super::*;

const RESET: i32 = 104;
const REFUSED: i32 = 111;
const UNREACHABLE: i32 = 101;

const HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n";

/// Servers that hold a request up, each in another phase.
fn stalling() -> Vec<(&'static str, Server)> {
    let drip_headers = || {
        b"HTTP/1.1 200 OK\r\nX: "
            .iter()
            .copied()
            .chain(std::iter::repeat(b'x'))
    };
    let drip_body = || HEAD.bytes().chain(std::iter::repeat_n(b'x', 1000));
    vec![
        ("silence", Server::http(|_, peer| wait(peer))),
        (
            "slow headers",
            Server::http(move |_, peer| drip(peer, drip_headers())),
        ),
        (
            "slow body",
            Server::http(move |_, peer| drip(peer, drip_body())),
        ),
        (
            "slow body over TLS",
            Server::https("server.pem", move |_, peer| drip(peer, drip_body())),
        ),
        (
            "a body that stops",
            Server::http(|_, peer| {
                say(peer, HEAD.as_bytes());
                wait(peer);
            }),
        ),
        (
            "a slow second hop",
            Server::http(|got, peer| match got.path() {
                "/" => say(peer, &moved(302, "/next")),
                _ => wait(peer),
            }),
        ),
        (
            "an endless redirect body",
            Server::http(|got, peer| match got.path() {
                "/" => {
                    say(
                        peer,
                        b"HTTP/1.1 302 F\r\nLocation: /next\r\nContent-Length: 99\r\n\r\n",
                    );
                    wait(peer);
                }
                _ => wait(peer),
            }),
        ),
    ]
}

/// A TLS port that accepts and never shakes hands.
fn mute_listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "https://localhost:{}/",
        listener.local_addr().unwrap().port()
    );
    (listener, url)
}

#[test]
fn the_deadline_covers_every_phase() {
    for (name, server) in stalling() {
        let options = options().deadline(Instant::now() + SHORT);
        let (e, took) = timed(|| failure(&client(), &server.url("/"), &options));
        assert_eq!(e.kind(), ErrorKind::Deadline, "{name}: {e}");
        assert!(
            took >= SHORT - Duration::from_millis(50),
            "{name}: {took:?}"
        );
        assert!(took < Duration::from_secs(3), "{name}: {took:?}");
    }
    let (_listener, url) = mute_listener();
    let options = options().deadline(Instant::now() + SHORT);
    let (e, took) = timed(|| failure(&client(), &url, &options));
    assert_eq!(e.kind(), ErrorKind::Deadline, "handshake: {e}");
    assert!(took < Duration::from_secs(3), "handshake: {took:?}");
}

#[test]
fn the_deadline_covers_a_name_lookup_that_hangs() {
    let mut client = client();
    client.lookup = Arc::new(|_, _| {
        thread::sleep(Duration::from_secs(60));
        Ok(Vec::new())
    });
    let options = options().deadline(Instant::now() + SHORT);
    let (e, took) = timed(|| failure(&client, "http://slow.test/", &options));
    assert_eq!(e.kind(), ErrorKind::Deadline);
    assert!(took < Duration::from_secs(3), "{took:?}");

    let options = Options::new(SHORT, 1);
    let (e, took) = timed(|| failure(&client, "http://slow.test/", &options));
    assert_eq!(e.kind(), ErrorKind::Timeout, "{e}");
    assert!(took < Duration::from_secs(3), "{took:?}");
}

#[test]
fn a_deadline_in_the_past_sends_nothing() {
    let server = Server::fixed(ok(""));
    let options = options().deadline(Instant::now());
    let e = failure(&client(), &server.url("/"), &options);
    assert_eq!(e.kind(), ErrorKind::Deadline);
    assert!(server.got().is_empty());
}

#[test]
fn the_deadline_stops_a_body_that_is_already_there() {
    let server = Server::fixed(ok("0123456789"));
    let options = options().deadline(Instant::now() + Duration::from_secs(1));
    let mut response = client()
        .send(&Request::get(server.url("/")), &options)
        .unwrap();
    let mut buf = [0; 4];
    assert_eq!(response.body_mut().read_some(&mut buf).unwrap(), 4);
    thread::sleep(Duration::from_millis(1100));
    for _ in 0..2 {
        let e = response.body_mut().read_some(&mut buf).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Deadline);
    }
}

#[test]
fn the_operation_timeout_bounds_one_step_and_not_the_request() {
    let timeout = Options::new(SHORT, 1 << 20);
    for (name, server) in stalling() {
        if name.starts_with("slow") {
            continue;
        }
        let (e, took) = timed(|| failure(&client(), &server.url("/"), &timeout));
        assert_eq!(e.kind(), ErrorKind::Timeout, "{name}: {e}");
        assert!(took < Duration::from_secs(3), "{name}: {took:?}");
    }
    let (_listener, url) = mute_listener();
    let e = failure(&client(), &url, &timeout);
    assert_eq!(e.kind(), ErrorKind::Timeout, "handshake: {e}");

    // 25 bytes, 20 ms apart: longer than the timeout as a whole, as with Python's `timeout`.
    let server = Server::http(|_, peer| {
        let head = b"HTTP/1.1 200 OK\r\nContent-Length: 25\r\n\r\n";
        say(peer, head);
        drip(peer, [b'x'; 25]);
    });
    let (got, took) = timed(|| fetch(&client(), &Request::get(server.url("/")), &timeout));
    assert_eq!(got.unwrap().1.len(), 25);
    assert!(took > SHORT, "{took:?}");
}

#[test]
fn a_server_that_does_not_read_the_request_is_bounded() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    // Far more than the socket buffers take.
    let request = Request::post(&url, vec![0; 64 << 20]);
    let e = client()
        .send(&request, &Options::new(SHORT, 1))
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Timeout, "{e}");
    let limit = options().deadline(Instant::now() + SHORT);
    let e = client().send(&request, &limit).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Deadline, "{e}");
}

/// As in Python: the timeout is one for the whole handshake, not for each of its bytes.
#[test]
fn a_slow_handshake_has_one_limit() {
    let (listener, url) = mute_listener();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // The head of a record of 16 KiB, then a byte every 20 ms, for longer than the limit.
        say(&mut stream, &[0x16, 3, 3, 0x40, 0]);
        drip(&mut stream, [2; 200]);
    });
    let (e, took) = timed(|| failure(&client(), &url, &Options::new(SHORT, 1)));
    assert_eq!(e.kind(), ErrorKind::Timeout, "{e}");
    assert!(took < Duration::from_secs(3), "{took:?}");
}

/// Each step inside TLS has its own limit, and is named when it takes too long.
#[test]
fn a_step_inside_tls_has_its_own_limit() {
    let short = Options::new(SHORT, 1);
    let silent = Server::https("server.pem", |_, peer| wait(peer));
    let deaf = format!("https://localhost:{}/", Server::deaf());
    for (request, words) in [
        (
            Request::get(silent.url("/")),
            "while waiting for the server",
        ),
        (Request::post(deaf, vec![0; 64 << 20]), "while sending"),
    ] {
        let e = client().send(&request, &short).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Timeout, "{e}");
        assert!(e.to_string().contains(words), "{e}");
    }
}

#[test]
fn the_cap_stops_endless_and_lying_bodies() {
    let endless = |head: &'static str, chunk: &'static str| {
        Server::http(move |_, peer| {
            say(peer, head.as_bytes());
            let chunk = chunk.repeat(1000);
            while peer.write_all(chunk.as_bytes()).is_ok() {}
        })
    };
    for server in [
        endless("HTTP/1.1 200 OK\r\n\r\n", "x"),
        endless(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
            "2\r\nxx\r\n",
        ),
        endless(
            "HTTP/1.1 200 OK\r\nContent-Length: 18446744073709551615\r\n\r\n",
            "x",
        ),
        endless("HTTP/1.1 404 No\r\n\r\n", "x"),
    ] {
        let options = Options::new(PATIENT, 100_000);
        let mut body = client()
            .send(&Request::get(server.url("/")), &options)
            .unwrap()
            .into_body();
        let mut kept = 0;
        let mut buf = [0; 7000];
        let e = loop {
            match body.read_some(&mut buf) {
                Ok(n) => kept += n,
                Err(e) => break e,
            }
        };
        assert_eq!(e.kind(), ErrorKind::TooLarge, "{e}");
        assert!(kept <= 100_000);
    }
}

#[test]
fn a_body_of_exactly_the_cap_is_read() {
    let server = Server::fixed(ok("0123456789"));
    let get = |cap| {
        let request = Request::get(server.url("/"));
        fetch(&client(), &request, &Options::new(PATIENT, cap))
    };
    assert_eq!(get(10).unwrap().1, b"0123456789");
    assert_eq!(get(u64::MAX).unwrap().1, b"0123456789");
    assert_eq!(get(9).unwrap_err().kind(), ErrorKind::TooLarge);
    assert_eq!(get(0).unwrap_err().kind(), ErrorKind::TooLarge);
    let empty = Server::fixed(ok(""));
    let request = Request::get(empty.url("/"));
    fetch(&client(), &request, &Options::new(PATIENT, 0)).unwrap();
}

#[test]
fn a_body_shorter_than_announced_is_an_error() {
    let answers = [
        "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc",
        "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n",
        "HTTP/1.1 500 No\r\nContent-Length: 10\r\n\r\nabc",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nabc",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n",
    ];
    for answer in answers {
        for server in [
            Server::fixed(answer),
            Server::https("server.pem", move |_, peer| say(peer, answer.as_bytes())),
        ] {
            let mut response = client()
                .send(&Request::get(server.url("/")), &options())
                .unwrap();
            let e = response.body_mut().read_to_vec().unwrap_err();
            assert_eq!(e.kind(), ErrorKind::ShortBody, "{answer:?}: {e}");
            assert!(!e.is_reset() && e.os_error().is_none(), "{answer:?}: {e}");
            // Asking again does not turn it into an end.
            let mut rest = Vec::new();
            let again = response.body_mut().read_to_end(&mut rest).unwrap_err();
            assert_eq!(Error::from_io(&again).unwrap().kind(), ErrorKind::ShortBody);
        }
    }
}

/// A server for one connection that sends `answer` and, once told to, resets the connection.
fn resetting(answer: &'static str) -> (SocketAddr, mpsc::Sender<()>) {
    let (go, wait_for_go) = mpsc::channel::<()>();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        // Closing with the rest of the request unread sends a reset.
        stream.read_exact(&mut [0; 4]).unwrap();
        say(&mut stream, answer.as_bytes());
        wait_for_go.recv().unwrap();
    });
    (address, go)
}

/// Without a length only the way the connection ends tells a whole body from a part.
#[test]
fn a_cut_connection_is_not_the_end_of_a_body_without_length() {
    // TLS: the end of the TCP stream without the closing message of TLS.
    let server = Server::https("server.pem", |_, peer| {
        say(peer, b"HTTP/1.1 200 OK\r\n\r\npart");
    });
    let e = failure(&client(), &server.url("/"), &options());
    assert_eq!(e.kind(), ErrorKind::ShortBody, "{e}");
    assert!(!e.is_reset(), "{e}");
}

#[test]
fn a_reset_is_told_from_any_other_end_of_a_body() {
    for answer in [
        "HTTP/1.1 200 OK\r\n\r\npart",
        "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\npart",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n9\r\npart",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\npart\r\n",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\npart\r\n0\r\n",
    ] {
        let (address, go) = resetting(answer);
        let request = Request::get(format!("http://{address}/"));
        let mut response = client().send(&request, &options()).unwrap();
        let mut buf = [0; 100];
        assert_eq!(response.body_mut().read_some(&mut buf).unwrap(), 4);
        go.send(()).unwrap();
        for _ in 0..2 {
            let e = response.body_mut().read_some(&mut buf).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::ShortBody, "{answer:?}: {e}");
            assert!(e.is_reset() && e.is_after_sending(), "{answer:?}: {e}");
            assert_eq!(e.os_error(), Some(RESET), "{answer:?}");
        }
    }
}

#[test]
fn a_reset_before_the_body_tells_whether_the_request_was_sent() {
    for (scheme, answer, sent) in [
        ("http", "", true),
        ("http", "HTTP/1.1 200 OK\r\nContent-Le", true),
        ("https", "", false),
    ] {
        let (address, go) = resetting(answer);
        go.send(()).unwrap();
        let e = failure(&client(), &format!("{scheme}://{address}/"), &options());
        assert_eq!(e.kind(), ErrorKind::Connection, "{scheme} {answer:?}: {e}");
        assert_eq!(e.os_error(), Some(RESET), "{scheme} {answer:?}");
        assert!(e.is_reset(), "{scheme} {answer:?}");
        assert_eq!(e.is_after_sending(), sent, "{scheme} {answer:?}");
    }
}

/// The errors, and the time for each address, are those of `socket.create_connection` in
/// CPython 3.14.10 for the same addresses.
#[test]
fn every_address_of_a_host_is_tried_in_order() {
    let server = Server::fixed(ok("hello"));
    let good = SocketAddr::from(([127, 0, 0, 1], server.port));
    // No server of another test takes the port that is free again: they all use 127.0.0.1.
    let closed = {
        let listener = TcpListener::bind("127.0.0.2:0").unwrap();
        listener.local_addr().unwrap()
    };
    // The broadcast address of the loopback network: unreachable, at once.
    let unreachable = SocketAddr::from(([127, 255, 255, 255], 9));
    let (hanging, _queue) = full_listener();
    let to = |addresses: &[SocketAddr]| {
        let mut client = client();
        let addresses = addresses.to_vec();
        client.lookup = Arc::new(move |_, _| Ok(addresses.clone()));
        let request = Request::get("http://two.test/");
        timed(|| fetch(&client, &request, &Options::new(SHORT, 100)))
    };
    let early = Duration::from_millis(50);

    for first in [closed, unreachable, hanging] {
        let (got, took) = to(&[first, good]);
        assert_eq!(got.unwrap().1, b"hello", "{first}");
        assert!(first != hanging || took >= SHORT - early, "{took:?}");
    }
    assert_eq!(server.got().len(), 3);

    for (addresses, number) in [
        ([closed, closed], REFUSED),
        ([unreachable, closed], REFUSED),
        ([hanging, closed], REFUSED),
        ([closed, unreachable], UNREACHABLE),
    ] {
        let e = to(&addresses).0.unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Connection, "{addresses:?}: {e}");
        assert_eq!(e.os_error(), Some(number), "{addresses:?}: {e}");
        assert!(!e.is_after_sending(), "{addresses:?}");
    }
    let e = to(&[closed, hanging]).0.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Timeout, "{e}");
    let (got, took) = to(&[hanging, hanging]);
    let e = got.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Timeout, "{e}");
    assert!(!e.is_after_sending());
    assert!(took >= (SHORT - early) * 2, "{took:?}");
}

#[test]
fn the_deadline_covers_all_addresses_together() {
    let (hanging, _queue) = full_listener();
    let mut client = client();
    client.lookup = Arc::new(move |_, _| Ok(vec![hanging; 8]));
    let options = Options::new(SHORT, 1).deadline(Instant::now() + SHORT * 2);
    let (e, took) = timed(|| failure(&client, "http://many.test/", &options));
    assert_eq!(e.kind(), ErrorKind::Deadline, "{e}");
    assert!(took < SHORT * 5, "{took:?}");
}

/// Run a request and interrupt it once `ready` says so.
fn interrupted(client: &Client, url: &str, ready: impl FnOnce() + Send + 'static) {
    let switch = Interrupt::new();
    let options = options().interrupt(switch.clone());
    let other = thread::spawn(move || {
        ready();
        thread::sleep(Duration::from_millis(100));
        switch.interrupt();
        Instant::now()
    });
    let e = failure(client, url, &options);
    let ended = Instant::now();
    assert_eq!(e.kind(), ErrorKind::Interrupted, "{url}: {e}");
    let late = ended.saturating_duration_since(other.join().unwrap());
    assert!(late < Duration::from_secs(1), "{url}: {late:?} late");
}

#[test]
fn an_interrupt_ends_headers_and_body() {
    for (_, server) in stalling() {
        interrupted(&client(), &server.url("/"), || {
            thread::sleep(Duration::from_millis(100));
        });
    }
    // Without a length the interrupt must not look like the end of the body.
    let server = Server::http(|_, peer| {
        say(peer, b"HTTP/1.1 200 OK\r\n\r\npart");
        wait(peer);
    });
    interrupted(&client(), &server.url("/"), || {
        thread::sleep(Duration::from_millis(100));
    });
}

#[test]
fn an_interrupt_ends_a_handshake_and_a_name_lookup() {
    let (listener, url) = mute_listener();
    interrupted(&client(), &url, move || {
        let (stream, _) = listener.accept().unwrap();
        thread::spawn(move || {
            thread::sleep(PATIENT);
            drop((stream, listener));
        });
    });

    let (started, lookup) = mpsc::channel();
    let started = std::sync::Mutex::new(started);
    let mut client = client();
    client.lookup = Arc::new(move |_, _| {
        started.lock().unwrap().send(()).unwrap();
        thread::sleep(Duration::from_secs(60));
        Ok(Vec::new())
    });
    interrupted(&client, "http://slow.test/", move || lookup.recv().unwrap());
}

/// An answer that comes at the same moment does not hide the interrupt.
#[test]
fn an_interrupt_counts_before_an_answer() {
    let ((asked, was_asked), (answer, may_answer)) = (mpsc::channel(), mpsc::channel::<()>());
    let ends = std::sync::Mutex::new((asked, may_answer));
    let server = Server::http(move |_, peer| {
        let ends = ends.lock().unwrap();
        ends.0.send(()).unwrap();
        ends.1.recv().unwrap();
        say(peer, &ok("late"));
    });
    let switch = Interrupt::new();
    // It comes first, and holds up the word to the request until that has its answer.
    let (go_on, hold) = mpsc::channel::<()>();
    let _first = switch.on_interrupt(move || {
        answer.send(()).unwrap();
        let _ = hold.recv();
    });
    let options = options().interrupt(switch.clone());
    let turn = thread::spawn(move || {
        was_asked.recv().unwrap();
        switch.interrupt();
    });
    let request = Request::get(server.url("/"));
    let e = client().send(&request, &options).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Interrupted, "{e}");
    drop(go_on);
    turn.join().unwrap();
}

/// A listener whose queue is full leaves the next connect waiting for an answer.
fn full_listener() -> (SocketAddr, (TcpListener, Vec<TcpStream>)) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let mut queue = Vec::new();
    loop {
        match TcpStream::connect_timeout(&address, Duration::from_millis(500)) {
            Ok(stream) => queue.push(stream),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => break,
            Err(e) => panic!("after {} connections: {e}", queue.len()),
        }
    }
    (address, (listener, queue))
}

#[test]
fn an_interrupt_ends_a_tcp_connect() {
    let (address, _queue) = full_listener();
    let url = format!("http://{address}/");
    interrupted(&client(), &url, || {
        thread::sleep(Duration::from_millis(100))
    });
    let limit = options().deadline(Instant::now() + SHORT);
    assert_eq!(failure(&client(), &url, &limit).kind(), ErrorKind::Deadline);
    let limit = Options::new(SHORT, 1);
    assert_eq!(failure(&client(), &url, &limit).kind(), ErrorKind::Timeout);
}

#[test]
fn after_an_interrupt_no_other_address_is_tried() {
    let (hanging, _queue) = full_listener();
    let next = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = next.local_addr().unwrap();
    let mut client = client();
    client.lookup = Arc::new(move |_, _| Ok(vec![hanging, address]));
    let switch = Interrupt::new();
    let options = Options::new(SHORT * 2, 1).interrupt(switch.clone());
    let turn = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        switch.interrupt();
    });
    let e = failure(&client, "http://two.test/", &options);
    turn.join().unwrap();
    assert_eq!(e.kind(), ErrorKind::Interrupted, "{e}");
    // The connect that hangs ends with its own limit.
    thread::sleep(SHORT * 4);
    next.set_nonblocking(true).unwrap();
    let nobody = next.accept().unwrap_err();
    assert_eq!(nobody.kind(), io::ErrorKind::WouldBlock);
}

#[test]
fn an_interrupt_is_final_and_reaches_every_request() {
    let server = Server::http(|got, peer| match got.path() {
        "/wait" => wait(peer),
        _ => say(peer, &reply("200 OK", "", "x")),
    });
    let switch = Interrupt::new();
    let options = options().interrupt(switch.clone());
    fetch(&client(), &Request::get(server.url("/")), &options).unwrap();
    let mut open = client()
        .send(&Request::get(server.url("/")), &options)
        .unwrap();
    let waiting: Vec<_> = (0..3)
        .map(|_| {
            let (url, options) = (server.url("/wait"), options.clone());
            thread::spawn(move || failure(&client(), &url, &options).kind())
        })
        .collect();
    while server.got().len() < 5 {
        thread::sleep(Duration::from_millis(5));
    }
    switch.clone().interrupt();
    switch.interrupt();
    for thread in waiting {
        assert_eq!(thread.join().unwrap(), ErrorKind::Interrupted);
    }
    let e = open.body_mut().read_to_vec().unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Interrupted);
    let e = failure(&client(), &server.url("/"), &options);
    assert_eq!(e.kind(), ErrorKind::Interrupted);
    assert_eq!(server.got().len(), 5, "nothing is sent after an interrupt");
}

/// A request that has ended gives back its own place only.
#[test]
fn an_interrupt_reaches_who_still_waits() {
    let switch = Interrupt::new();
    let (tell, told) = mpsc::channel();
    let mut waiting = ["first", "second", "third"].map(|name| {
        let tell = tell.clone();
        switch.on_interrupt(move || tell.send(name).unwrap())
    });
    waiting[1] = None;
    switch.interrupt();
    let mut told: Vec<_> = told.try_iter().collect();
    told.sort_unstable();
    assert_eq!(told, ["first", "third"]);
}

/// Also with a switch that nobody turns, and no deadline.
#[test]
fn a_thread_that_dies_ends_the_wait() {
    let switch = Interrupt::new();
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let work = || -> () { panic!("a test of a thread that dies") };
        let answer = transport::watched(work, || (), Some(&switch), None);
        let _ = done.send(answer.map(|_| ()).unwrap_err().kind());
    });
    assert_eq!(ended.recv_timeout(PATIENT), Ok(ErrorKind::Protocol));
}

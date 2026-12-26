//! Requests and answers, header injection, and answers that are not HTTP.

use std::net::TcpListener;

use super::server::{ok, reply, say, Server};
use super::*;

#[test]
fn a_get_sends_its_headers_and_gives_status_headers_and_body() {
    let server = Server::fixed(reply("200 OK", "X-One: 1\r\nx-two: caf\u{e9}\r\n", "hello"));
    let request = Request::get(server.url("/a/b?q=1#frag"))
        .header("Accept", "text/plain")
        .header("X-Name", "old")
        .header("x-name", "caf\u{e9}");
    let mut response = client().send(&request, &options()).unwrap();
    assert_eq!((response.status(), response.is_success()), (200, true));
    assert_eq!(response.standard_reason(), Some("OK"));
    assert_eq!(response.headers().get("X-ONE").as_deref(), Some("1"));
    assert!(response.headers().iter().any(|(name, _)| name == "x-two"));
    assert_eq!(response.headers().get("absent"), None);
    assert_eq!(response.body_mut().read_to_vec().unwrap(), b"hello");
    assert_eq!(response.body_mut().read_to_vec().unwrap(), b"");

    let got = &server.got()[0];
    assert_eq!(got.line(), "GET /a/b?q=1 HTTP/1.1");
    assert_eq!(got.header("accept"), Some("text/plain"));
    // Latin-1 on the wire, as Python sends it: not valid UTF-8, so lossy here.
    assert_eq!(got.header("x-name"), Some("caf\u{fffd}"));
    assert_eq!(got.header("accept-encoding"), Some("identity"));
    assert_eq!(got.header("connection"), Some("close"));
    assert_eq!(got.header("user-agent"), Some("workflow-platform"));
    let host = format!("127.0.0.1:{}", server.port);
    assert_eq!(got.header("host"), Some(host.as_str()));
    assert_eq!(got.header("content-length"), None);
}

#[test]
fn a_post_sends_its_body() {
    let server = Server::fixed(ok("done"));
    for body in ["{\"a\": 1}", ""] {
        let request = Request::post(server.url("/events"), body)
            .header("Content-Type", "application/json")
            .header("User-Agent", "mine");
        assert_eq!(
            fetch(&client(), &request, &options()).unwrap(),
            (200, b"done".to_vec())
        );
        let got = server.got().pop().unwrap();
        assert_eq!(got.line(), "POST /events HTTP/1.1");
        assert_eq!(got.body, body.as_bytes());
        assert_eq!(got.header("user-agent"), Some("mine"));
        assert_eq!(
            got.header("content-length"),
            Some(body.len().to_string().as_str())
        );
    }
    // Larger than any buffer on the way.
    let large = vec![b'x'; 3 << 20];
    fetch(
        &client(),
        &Request::post(server.url("/"), large.clone()),
        &options(),
    )
    .unwrap();
    assert!(server.got().pop().unwrap().body == large);
}

#[test]
fn an_error_status_is_an_answer_with_its_body() {
    for status in [400, 404, 422, 429, 500, 503] {
        let server = Server::fixed(reply(&format!("{status} Whatever"), "", "why"));
        let mut response = client()
            .send(&Request::get(server.url("/")), &options())
            .unwrap();
        assert_eq!((response.status(), response.is_success()), (status, false));
        let mut text = String::new();
        response.body_mut().read_to_string(&mut text).unwrap();
        assert_eq!(text, "why");
    }
}

#[test]
fn chunked_and_close_delimited_bodies_are_read_whole() {
    let chunked =
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=y\r\nde\r\n0\r\n\r\n";
    for answer in [
        chunked,
        "HTTP/1.1 200 OK\r\n\r\nabcde",
        "HTTP/1.0 200 OK\r\n\r\nabcde",
        "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nabcde",
    ] {
        let server = Server::fixed(answer);
        let got = fetch(&client(), &Request::get(server.url("/")), &options()).unwrap();
        assert_eq!(got, (200, b"abcde".to_vec()), "{answer:?}");
    }
}

#[test]
fn a_compressed_answer_is_not_touched() {
    let server = Server::fixed(reply("200 OK", "Content-Encoding: gzip\r\n", "not gzip"));
    let got = fetch(&client(), &Request::get(server.url("/")), &options()).unwrap();
    assert_eq!(got.1, b"not gzip");
}

#[test]
fn bad_input_is_refused_before_anything_is_sent() {
    let server = Server::fixed(ok(""));
    let base = server.url("");
    let refuse = |request: Request| {
        let error = client().send(&request, &options()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{request:?}");
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains("evil"), "{shown}");
    };
    for control in [
        "\r\n", "\n", "\r", "\0", "\t", " ", "\u{b}", "\u{7f}", "\u{85}",
    ] {
        refuse(Request::get(format!("{base}/a{control}evil")));
        refuse(Request::get(format!("{base}/?a{control}evil")));
        refuse(Request::get(format!("http://127.0.0.1{control}evil/")));
        refuse(Request::get(format!("{control}{base}/evil")));
        refuse(Request::get(&base).header(format!("X{control}evil"), "v"));
        if control != " " {
            refuse(Request::get(&base).header("X-Name", format!("a{control}evil: 1")));
            refuse(Request::post(&base, "").header("X-Name", format!("evil{control}")));
        }
    }
    for url in [
        "",
        "evil",
        "/evil",
        "//evil/",
        "file:///evil",
        "ftp://evil/",
        "HTTP:evil",
        "http://",
        "http:///evil",
        "http://u:p@evil/",
        "http://u@evil/",
        "http://evil:x/",
        "http://evil:0/",
        "http://evil:70000/",
        "http://evil\\/",
        "http://ev\u{ed}l/",
        "http://evil/\u{e9}",
        "http://evil%2e/",
        "http://[evil]/",
        "http://[::1/evil",
        "http://[::1]evil/",
        "http://[::1%25lo]/evil",
    ] {
        refuse(Request::get(url));
    }
    for name in [
        "",
        "X:evil",
        "Host",
        "content-length",
        "Transfer-Encoding",
        "Connection",
        "TE",
        "Expect",
        "Keep-Alive",
        "Proxy-Connection",
        "Upgrade",
    ] {
        refuse(Request::get(&base).header(name, "evil"));
    }
    refuse(Request::get(&base).header("X-Name", "evil\u{100}"));
    let zero = Options::new(Duration::ZERO, 1);
    let error = client().send(&Request::get(&base), &zero).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert!(server.got().is_empty());
}

#[test]
fn a_refused_connection_and_a_silent_close_are_connection_errors() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let e = failure(&client(), &format!("http://127.0.0.1:{port}/"), &options());
    assert_eq!(e.kind(), ErrorKind::Connection);
    assert_eq!(e.io_kind(), Some(std::io::ErrorKind::ConnectionRefused));
    assert!(e.os_error().is_some());

    for part in ["", "HTTP/1.1 2", "HTTP/1.1 200 OK\r\nX: y\r\n"] {
        let e = failure(&client(), &Server::fixed(part).url("/"), &options());
        assert_eq!(e.kind(), ErrorKind::Connection, "{part:?}: {e}");
        assert_eq!(e.io_kind(), Some(std::io::ErrorKind::UnexpectedEof));
    }
}

#[test]
fn an_unknown_host_is_a_dns_error() {
    let mut client = client();
    client.lookup = Arc::new(|host, _| {
        assert_eq!(host, "no.such.host");
        Err(std::io::Error::other("Name or service not known"))
    });
    let e = failure(&client, "http://no.such.host/", &options());
    assert_eq!(e.kind(), ErrorKind::Dns);
    assert!(e.to_string().contains("Name or service not known"), "{e}");
    client.lookup = Arc::new(|_, _| Ok(Vec::new()));
    let e = failure(&client, "http://no.such.host/", &options());
    assert_eq!(e.kind(), ErrorKind::Dns);
}

#[test]
fn the_next_address_is_tried() {
    let server = Server::fixed(ok("here"));
    let port = server.port;
    let mut client = client();
    client.lookup = Arc::new(move |_, _| {
        // Port 1 of loopback refuses.
        Ok(vec![
            ([127, 0, 0, 1], 1).into(),
            ([127, 0, 0, 1], port).into(),
        ])
    });
    let got = fetch(&client, &Request::get("http://two.test/"), &options()).unwrap();
    assert_eq!(got.1, b"here");
}

#[test]
fn an_answer_that_is_not_http_is_a_protocol_error() {
    let many = format!("HTTP/1.1 200 OK\r\n{}\r\n", "X: y\r\n".repeat(500));
    let long = format!("HTTP/1.1 200 OK\r\nX: {}\r\n\r\n", "y".repeat(200_000));
    for answer in [
        "SSH-2.0-OpenSSH_9.6\r\n",
        "HTTP/2 200 OK\r\n\r\n",
        "HTTP/1.1 abc OK\r\n\r\n",
        "HTTP/1.1 099 Low\r\n\r\n",
        "HTTP/1.1 200 OK\r\nbad header\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nabc\r\n0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabcdef\r\n0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffffff\r\nabc",
        &many,
        &long,
    ] {
        let e = failure(&client(), &Server::fixed(answer).url("/"), &options());
        let start = &answer[..answer.len().min(90)];
        assert_eq!(e.kind(), ErrorKind::Protocol, "{start:?}: {e}");
    }
}

/// Damaged answers, by a fixed sequence of random changes: any result will do but a panic,
/// in the request's thread or in the reader.
#[test]
fn no_answer_makes_the_client_panic() {
    let bases = [
        "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nabcde",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\nT: x\r\n\r\n",
        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/x?y#z\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.0 200 OK\r\nConnection: keep-alive\r\n\r\nabc",
        "HTTP/1.1 204 No Content\r\nContent-Length: 3\r\n\r\nabc",
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: x\r\n\r\nabc",
    ];
    let mut answers: Vec<Vec<u8>> = Vec::new();
    for base in bases {
        answers.extend((0..=base.len()).map(|end| base.as_bytes()[..end].to_vec()));
    }
    let mut seed: u64 = 0x5eed;
    let mut random = |below: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % below
    };
    let spice = b"\r\n:; 0159afx\0\xff\t-,/\"";
    for round in 0..900 {
        let mut answer = bases[round % bases.len()].as_bytes().to_vec();
        for _ in 0..=random(4) {
            let at = random(answer.len());
            match random(4) {
                0 => drop(answer.remove(at)),
                1 => answer.insert(at, spice[random(spice.len())]),
                2 => answer[at] = spice[random(spice.len())],
                _ => {
                    let end = at + random(answer.len() - at);
                    let part = answer[at..end].to_vec();
                    answer.splice(at..at, part);
                }
            }
        }
        answers.push(answer);
    }
    let count = answers.len();
    let served = answers.clone();
    let server = Server::http(move |got, peer| {
        say(peer, &served[got.path()[1..].parse::<usize>().unwrap()]);
    });
    let client = client();
    let options = Options::new(Duration::from_secs(5), 1000)
        .redirects(RedirectRules::urllib().check(|_| Err(RedirectProblem::Policy)));
    let mut fine = 0;
    for (at, answer) in answers.iter().enumerate().take(count) {
        match fetch(
            &client,
            &Request::get(server.url(&format!("/{at}"))),
            &options,
        ) {
            Ok(_) => fine += 1,
            Err(e) => assert!(
                !e.to_string().contains("the HTTP library failed"),
                "{:?}: {e}",
                String::from_utf8_lossy(answer)
            ),
        }
    }
    assert!(fine > 50 && fine < count);
}

#[test]
fn a_url_knows_loopback_as_the_manager_does() {
    let loopback = |host: &str| {
        Url::parse(&format!("http://{host}/"))
            .unwrap()
            .is_loopback()
    };
    for host in [
        "localhost",
        "LocalHost:1",
        "127.0.0.1",
        "127.8.8.8",
        "[::1]",
        "[::ffff:127.0.0.1]",
    ] {
        assert!(loopback(host), "{host}");
    }
    for host in [
        "localhost.x",
        "x.localhost",
        "128.0.0.1",
        "127.1",
        "0.0.0.0",
        "[::]",
        "[::2]",
        "[::ffff:128.0.0.1]",
    ] {
        assert!(!loopback(host), "{host}");
    }
}

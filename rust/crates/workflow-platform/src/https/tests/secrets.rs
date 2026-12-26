//! Nothing that is printed holds a header value, user info or a query.

use super::server::{moved, ok, reply, say, wait, Server};
use super::*;

const SECRET: &str = "s3cret";

fn clean(what: &str, shown: &str) {
    assert!(!shown.contains(SECRET), "{what}: {shown}");
}

fn show(what: &str, e: &Error) {
    clean(what, &format!("{e} {e:?} {e:#?}"));
    let io = std::io::Error::from(e.clone());
    clean(what, &format!("{io} {io:?}"));
    assert_eq!(Error::from_io(&io).unwrap().kind(), e.kind());
}

#[test]
fn no_error_shows_a_secret() {
    let server = Server::http(|got, peer| {
        let answer = match got.path().split('?').next().unwrap() {
            "/ok" => ok(SECRET),
            "/wait" => return wait(peer),
            "/short" => b"HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\ns3cret".to_vec(),
            "/bad" => b"HTTP/1.1 s3cret\r\ns3cret\r\n\r\n".to_vec(),
            "/chunk" => b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\ns3cret\r\n".to_vec(),
            "/loop" => moved(302, "/loop?s3cret"),
            "/file" => moved(302, "file:///s3cret"),
            "/user" => moved(302, "http://u:s3cret@h/s3cret"),
            "/plain" => moved(302, "http://192.0.2.1/?s3cret#s3cret"),
            _ => ok(""),
        };
        say(peer, &answer);
    });
    let request = |url: String| {
        Request::get(url)
            .header("Authorization", SECRET)
            .header("X-Key", SECRET)
    };
    let limit = Options::new(SHORT, 3).redirects(RedirectRules::never_weaker(5));
    for (path, kind) in [
        ("/ok", ErrorKind::TooLarge),
        ("/wait", ErrorKind::Timeout),
        ("/short", ErrorKind::TooLarge),
        ("/bad", ErrorKind::Protocol),
        ("/chunk", ErrorKind::Protocol),
        ("/loop", ErrorKind::RedirectRefused),
        ("/file", ErrorKind::RedirectRefused),
        ("/user", ErrorKind::RedirectRefused),
        ("/plain", ErrorKind::RedirectRefused),
    ] {
        let url = server.url(&format!("{path}?key={SECRET}#{SECRET}"));
        let e = fetch(&client(), &request(url), &limit).unwrap_err();
        assert_eq!(e.kind(), kind, "{path}: {e}");
        show(path, &e);
    }

    let e = failure(&client(), "http://127.0.0.1:1/x?s3cret", &options());
    assert_eq!(e.kind(), ErrorKind::Connection);
    assert!(e.to_string().ends_with("(http://127.0.0.1:1/x?...)"), "{e}");
    show("connection", &e);

    for url in [
        "http://u:s3cret@h/",
        "http://h/ s3cret",
        "s3cret://h/",
        "http://s3cret:x/",
    ] {
        show(url, &failure(&client(), url, &options()));
    }
    for (name, value) in [
        ("X-A", "s3cret\n"),
        ("s3cret\n", "x"),
        ("X-A", "s3cret\u{100}"),
    ] {
        let bad = Request::get("http://h/?s3cret").header(name, value);
        show(name, &client().send(&bad, &options()).unwrap_err());
    }
}

/// A library may quote the request or the server in its text; the system does not.
#[test]
fn only_the_systems_own_text_is_told() {
    let library = std::io::Error::new(std::io::ErrorKind::InvalidData, SECRET);
    show(
        "library",
        &Error::from_os(ErrorKind::Connection, "failed", &library),
    );
    let system = std::io::Error::from_raw_os_error(111);
    let shown = Error::from_os(ErrorKind::Connection, "failed", &system).to_string();
    assert!(shown.contains("refused"), "{shown}");
}

#[test]
fn no_proxy_error_shows_the_password() {
    let refusing = Server::fixed(reply("407 s3cret", "X: s3cret\r\n", ""));
    for setting in [
        format!("http://u:s3cret@127.0.0.1:{}", refusing.port),
        "http://u:s3cret@127.0.0.1:1".into(),
        "http://u:s3cret@h:x".into(),
        "socks5://u:s3cret@h".into(),
        "http:/u:s3cret@h".into(),
        "http://u:s3cret@h\\ost".into(),
    ] {
        let env = [("http_proxy", setting.as_str()), ("https_proxy", &setting)];
        let client = client_with("ca.pem", &env);
        clean("client", &format!("{client:?} {client:#?}"));
        for url in ["http://inner.test/", "https://inner.test/"] {
            show(&setting, &failure(&client, url, &options()));
        }
    }
}

#[test]
fn no_debug_text_shows_a_secret() {
    let server = Server::fixed(reply("200 OK", "Set-Cookie: s3cret\r\n", SECRET));
    let request = Request::post(server.url("/?s3cret"), SECRET).header("X-Key", SECRET);
    let options = options().interrupt(Interrupt::new());
    clean("request", &format!("{request:?} {request:#?}"));
    let bad = Request::get("http://u:s3cret@h/");
    clean("bad request", &format!("{bad:?}"));
    let response = client().send(&request, &options).unwrap();
    let shown = format!("{response:?} {:?} {options:?}", response.headers());
    clean("response", &shown);
    clean("url", &format!("{:?}", response.url()));
    assert!(shown.contains("set-cookie"), "{shown}");
}

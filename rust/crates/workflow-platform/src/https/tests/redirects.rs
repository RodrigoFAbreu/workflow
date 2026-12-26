//! Redirects as they happen on the wire. The decisions themselves are in `tables`.

use super::server::{moved, ok, reply, say, Server};
use super::*;

/// Redirects `/` to `to`, and answers every other path.
fn redirector(status: u16, to: impl Into<String>) -> Server {
    let to = to.into();
    Server::http(move |got, peer| match got.path() {
        "/" => say(peer, &moved(status, &to)),
        _ => say(peer, &ok("landed")),
    })
}

fn with_credentials(url: String) -> Request {
    Request::get(url)
        .header("Authorization", "Bearer t0ken")
        .header("Cookie", "c=1")
        .header("Proxy-Authorization", "Basic x")
        .header("X-Other", "kept")
}

const SECRET_HEADERS: [&str; 3] = ["authorization", "cookie", "proxy-authorization"];

#[test]
fn credentials_stay_with_their_origin() {
    let server = redirector(302, "/n");
    let mut response = client()
        .send(&with_credentials(server.url("/")), &options())
        .unwrap();
    assert_eq!(response.url().as_str(), server.url("/n"));
    assert_eq!(response.body_mut().read_to_vec().unwrap(), b"landed");
    for name in SECRET_HEADERS {
        assert!(server.got()[1].header(name).is_some(), "{name}");
    }

    // Another port, another host name, another scheme.
    let other = Server::fixed(ok("landed"));
    let secure = Server::https("server.pem", |_, peer| say(peer, &ok("landed")));
    for (from, to) in [
        (redirector(302, other.url("/n")), &other),
        (redirector(302, other.url_at("localhost", "/n")), &other),
        (redirector(302, secure.url("/n")), &secure),
    ] {
        fetch(&client(), &with_credentials(from.url("/")), &options()).unwrap();
        assert!(from.got()[0].header("authorization").is_some());
        let got = to.got().pop().unwrap();
        for name in SECRET_HEADERS {
            assert_eq!(got.header(name), None, "{name}");
        }
        assert_eq!(got.header("x-other"), Some("kept"));
    }

    // The same port under another name of the same machine.
    let server = Server::http(|got, peer| {
        let port = got.header("host").unwrap().rsplit(':').next().unwrap();
        match got.path() {
            "/" => say(peer, &moved(302, &format!("http://localhost:{port}/n"))),
            _ => say(peer, &ok("landed")),
        }
    });
    fetch(&client(), &with_credentials(server.url("/")), &options()).unwrap();
    assert_eq!(server.got()[1].header("authorization"), None);
}

#[test]
fn an_origin_is_a_scheme_a_host_and_a_port() {
    let same = |a: &str, b: &str| {
        let (a, b) = (Url::parse(a).unwrap(), Url::parse(b).unwrap());
        assert_eq!(a.same_origin(&b), b.same_origin(&a));
        a.same_origin(&b)
    };
    for (a, b) in [
        ("https://h.test/a", "https://H.test:443/b?c"),
        ("http://h.test:80/", "http://h.test"),
        ("http://h.test:8080/", "http://h.test:8080/a"),
    ] {
        assert!(same(a, b), "{a} {b}");
    }
    for (a, b) in [
        ("https://h.test:8443/", "http://h.test:8443/"),
        ("https://h.test/", "http://h.test/"),
        ("https://h.test/", "https://h.test:8443/"),
        ("https://h.test/", "https://a.h.test/"),
    ] {
        assert!(!same(a, b), "{a} {b}");
    }
}

#[test]
fn credentials_do_not_come_back_with_the_first_origin() {
    // first -> second -> first
    let first_port = std::sync::Arc::new(std::sync::OnceLock::<u16>::new());
    let port = std::sync::Arc::clone(&first_port);
    let second = Server::http(move |_, peer| {
        let to = format!("http://127.0.0.1:{}/end", port.get().unwrap());
        say(peer, &moved(302, &to));
    });
    let first = redirector(302, second.url("/n"));
    first_port.set(first.port).unwrap();
    fetch(&client(), &with_credentials(first.url("/")), &options()).unwrap();
    let got = first.got();
    assert_eq!(got.len(), 2);
    assert_eq!(got[1].path(), "/end");
    assert_eq!(got[1].header("authorization"), None);
}

#[test]
fn a_followed_post_becomes_a_get_without_its_body() {
    for status in [301, 302, 303] {
        let server = redirector(status, "/n");
        let request = Request::post(server.url("/"), "data")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "k");
        assert_eq!(fetch(&client(), &request, &options()).unwrap().1, b"landed");
        let got = server.got().pop().unwrap();
        assert_eq!(got.line(), "GET /n HTTP/1.1");
        assert_eq!(got.header("content-type"), None);
        assert_eq!(got.header("content-length"), None);
        assert_eq!(got.header("idempotency-key"), Some("k"));
    }
}

#[test]
fn what_python_does_not_follow_is_the_answer() {
    for (status, post) in [
        (307, true),
        (308, true),
        (300, false),
        (304, false),
        (305, false),
    ] {
        let server = redirector(status, "/n");
        let request = if post {
            Request::post(server.url("/"), "data")
        } else {
            Request::get(server.url("/"))
        };
        let response = client().send(&request, &options()).unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers().get("location").as_deref(), Some("/n"));
        assert_eq!(server.got().len(), 1);
    }
    let server = Server::fixed(reply("302 Found", "", "no location"));
    let got = fetch(&client(), &Request::get(server.url("/")), &options()).unwrap();
    assert_eq!(got, (302, b"no location".to_vec()));
}

/// `urllib` asks for `Location` first, whatever comes first in the answer.
#[test]
fn the_header_uri_counts_without_a_location() {
    for (headers, landed) in [
        ("URI: /uri\r\n", "/uri"),
        ("URI: /uri\r\nLocation: /location\r\n", "/location"),
    ] {
        let server = Server::http(move |got, peer| match got.path() {
            "/" => say(peer, &reply("302 Found", headers, "")),
            _ => say(peer, &ok("landed")),
        });
        fetch(&client(), &Request::get(server.url("/")), &options()).unwrap();
        assert_eq!(server.got()[1].path(), landed);
    }
}

#[test]
fn a_loop_ends() {
    let server = Server::fixed(moved(302, "/again"));
    let e = failure(&client(), &server.url("/"), &options());
    assert_eq!(e.kind(), ErrorKind::RedirectRefused);
    assert_eq!(e.status(), Some(302));
    let refusal = e.redirect().unwrap();
    assert_eq!(refusal.problem(), &RedirectProblem::Limit);
    assert_eq!(refusal.to_url(), server.url("/again"));
    assert_eq!(server.got().len(), 5);

    let count = |rules: RedirectRules| {
        let server = Server::http(|got, peer| {
            let at: usize = got.path()[1..].parse().unwrap();
            say(peer, &moved(301, &format!("/{}", at + 1)));
        });
        let e = failure(&client(), &server.url("/0"), &options().redirects(rules));
        assert_eq!(e.redirect().unwrap().problem(), &RedirectProblem::Limit);
        server.got().len()
    };
    assert_eq!(count(RedirectRules::urllib()), 11);
    assert_eq!(count(RedirectRules::never_weaker(5)), 6);
}

#[test]
fn the_manager_rule_never_weakens_the_scheme() {
    let target = Server::fixed(ok("landed"));
    let plain = target.url("/n?s3cret");
    let secure = Server::https("server.pem", move |got, peer| match got.path() {
        "/" => say(peer, &moved(302, &plain)),
        "/same" => say(peer, &moved(302, "/end")),
        _ => say(peer, &ok("secure")),
    });
    let manager = || options().redirects(RedirectRules::never_weaker(5));
    let e = failure(&client(), &secure.url("/"), &manager());
    let refusal = e.redirect().unwrap();
    assert_eq!(refusal.problem(), &RedirectProblem::DropsHttps);
    assert_eq!(refusal.from_url(), secure.url("/"));
    assert_eq!(refusal.to_url(), target.url("/n?s3cret"));
    assert!(target.got().is_empty());

    // urllib's own rules follow it.
    fetch(&client(), &Request::get(secure.url("/")), &options()).unwrap();
    assert_eq!(target.got().len(), 1);

    fetch(&client(), &Request::get(secure.url("/same")), &manager()).unwrap();
    // From http: to https, and to http on loopback, but to no other host.
    for to in [secure.url("/end"), target.url("/n")] {
        let from = redirector(302, to);
        fetch(&client(), &Request::get(from.url("/")), &manager()).unwrap();
    }
    let from = redirector(302, "http://192.0.2.1/");
    let e = failure(&client(), &from.url("/"), &manager());
    let refusal = e.redirect().unwrap();
    assert_eq!(refusal.problem(), &RedirectProblem::PlainHttp);
}

#[test]
fn a_caller_can_bring_its_own_rule() {
    let server = redirector(303, "/n?x=1");
    let rules = RedirectRules::urllib().check(|step| {
        assert_eq!((step.status, step.from.host()), (303, "127.0.0.1"));
        assert_eq!(step.from.port(), step.to.port());
        match step.to.as_str().ends_with("/n?x=1") {
            true => Err(RedirectProblem::Policy),
            false => Ok(()),
        }
    });
    let e = failure(&client(), &server.url("/"), &options().redirects(rules));
    assert_eq!(e.redirect().unwrap().problem(), &RedirectProblem::Policy);
    assert_eq!(server.got().len(), 1);
}

#[test]
fn a_redirect_out_of_http_is_refused() {
    for to in [
        "file:///etc/passwd",
        "ftp://h/",
        "gopher://h/",
        "http://u:p@h/",
        "http://h:x/",
    ] {
        let server = redirector(302, to);
        let e = failure(&client(), &server.url("/"), &options());
        assert_eq!(e.kind(), ErrorKind::RedirectRefused, "{to}");
        assert_eq!(e.redirect().unwrap().to_url(), to);
        assert_eq!(server.got().len(), 1);
    }
}

#[test]
fn without_redirects_the_first_answer_is_the_response() {
    let other = Server::fixed(ok("landed"));
    for status in [301, 302, 303, 307, 308] {
        for to in [&other.url("/n"), "/n", "http://[bad", "ftp://x/", ""] {
            let server = redirector(status, to);
            for request in [
                with_credentials(server.url("/")),
                Request::post(server.url("/"), "{}").header("Authorization", "Bearer t0ken"),
            ] {
                let options = options().redirects(RedirectRules::none());
                let response = client().send(&request, &options).unwrap();
                assert_eq!(response.status(), status, "{to}");
                assert_eq!(response.url().as_str(), server.url("/"));
            }
            assert_eq!(server.got().len(), 2, "{status} {to}");
        }
    }
    assert_eq!(other.got().len(), 0);
}

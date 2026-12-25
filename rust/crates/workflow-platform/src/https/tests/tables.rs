//! The redirect and proxy decisions against CPython 3.14's, recorded in `testdata/urllib` by
//! `tools/gen_urllib_tables.py`.

use std::collections::BTreeSet;
use std::process::Command;

use super::*;
use crate::https::redirect::{next, Answer, Visited};
use crate::https::url::{quote_latin1, urlsplit};

type Record = Vec<(String, String)>;

fn records(name: &str) -> Vec<Record> {
    let text = std::fs::read_to_string(testdata("urllib").join(name)).unwrap();
    text.split_terminator("\n\n")
        .map(|block| {
            block
                .lines()
                .map(|line| line.split_once(' ').unwrap())
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect()
        })
        .collect()
}

fn field<'a>(record: &'a Record, key: &str) -> &'a str {
    let found = record.iter().find(|(k, _)| k == key);
    &found.unwrap_or_else(|| panic!("no {key} in {record:?}")).1
}

/// Undo the generator's `\xNN`: one character per byte.
fn unescape(text: &str) -> String {
    let mut parts = text.split("\\x");
    let mut out = parts.next().unwrap().to_string();
    for part in parts {
        out.push(char::from(u8::from_str_radix(&part[..2], 16).unwrap()));
        out.push_str(&part[2..]);
    }
    out
}

fn rules(record: &Record) -> RedirectRules {
    match field(record, "rules") {
        "urllib" => RedirectRules::urllib(),
        "manager" => RedirectRules::never_weaker(5),
        other => panic!("{other}"),
    }
}

/// What this module decides, in the generator's words.
fn decide(record: &Record) -> String {
    let headers = unescape(field(record, "headers"));
    let header = |name: &str| {
        headers
            .split("\r\n")
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim_start_matches([' ', '\t']).to_string())
    };
    let url = Url::parse(field(record, "base")).unwrap();
    let answer = Answer {
        url: &url,
        method: match field(record, "method") {
            "GET" => Method::Get,
            _ => Method::Post,
        },
        status: field(record, "status").parse().unwrap(),
        location: header("location").or_else(|| header("uri")),
    };
    match next(&rules(record), &mut Visited::default(), &answer) {
        Ok(None) => "respond".into(),
        Ok(Some(to)) => format!(
            "follow {} {} {} {} {}",
            to.scheme().as_str(),
            to.host().trim_matches(['[', ']']),
            to.port(),
            to.target(),
            to.as_str()
        ),
        Err(e) => {
            assert_eq!(e.status(), Some(answer.status));
            match e.redirect().unwrap().problem() {
                RedirectProblem::Scheme => "refuse scheme".into(),
                RedirectProblem::InvalidTarget => "refuse target".into(),
                RedirectProblem::DropsHttps => "refuse drops-https".into(),
                RedirectProblem::PlainHttp => "refuse plain-http".into(),
                other => format!("refuse {other:?}"),
            }
        }
    }
}

/// Redirects that are decided differently on purpose (docs/HTTPS.md): by location.
fn stricter(location: &str) -> Option<&'static str> {
    match location {
        // Python asks for these hosts, and fails on the name or the connection.
        "https://:80/n"
        | "https://b.example:80:80/n"
        | "https://b.example:99999/n"
        | "https://u@b.example/n"
        | "https://b.ex%61mple/n"
        | "https://b\\xE9.example/n"
        | "https://b.example\\x5C@c.example/n" => Some("refuse target"),
        "ftp://b.example/n" => Some("refuse scheme"),
        // The Manager's rule speaks first in Python; here a URL without a host has no rule.
        "http:/n" | "http:n" => Some("refuse target"),
        _ => None,
    }
}

#[test]
fn one_redirect_is_decided_as_in_python() {
    let all = records("redirects.txt");
    assert!(all.len() > 300);
    for record in &all {
        let headers = field(record, "headers");
        let location = headers
            .strip_prefix("Location: ")
            .and_then(|l| l.strip_suffix("\\x0D\\x0A"));
        let ours = decide(record);
        let python = field(record, "want");
        let from_https = field(record, "base").starts_with("https:");
        if let Some(want) = location.and_then(stricter).filter(|_| from_https) {
            assert_eq!(ours, want, "{record:?}");
            continue;
        }
        // Hosts compare in lower case, and four characters travel as their escapes.
        let mut want: Vec<String> = python.split(' ').map(str::to_string).collect();
        if want[0] == "follow" {
            want[2] = want[2].to_lowercase();
            for (raw, escape) in [('"', "%22"), ('<', "%3C"), ('>', "%3E"), ('`', "%60")] {
                want[4] = want[4].replace(raw, escape);
            }
        }
        assert_eq!(ours, want.join(" "), "{record:?}");
    }
}

#[test]
fn a_chain_ends_after_as_many_requests_as_in_python() {
    for record in records("chains.txt") {
        let number = |key: &str| {
            let found = record.iter().find(|(k, _)| k == key);
            found.map(|(_, value)| value.parse::<usize>().unwrap())
        };
        let (cycle, length) = (number("cycle"), number("length"));
        let rules = rules(&record);
        let mut visited = Visited::default();
        let mut url = Url::parse("http://localhost/0").unwrap();
        let mut requests = 1;
        let got = loop {
            let at: usize = url.target()[1..].parse().unwrap();
            if Some(at) == length {
                break format!("done {requests}");
            }
            let answer = Answer {
                url: &url,
                method: Method::Get,
                status: 302,
                location: Some(format!("/{}", cycle.map_or(at + 1, |c| (at + 1) % c))),
            };
            match next(&rules, &mut visited, &answer) {
                Ok(to) => url = to.unwrap(),
                Err(e) => {
                    assert_eq!(e.redirect().unwrap().problem(), &RedirectProblem::Limit);
                    break format!("limit {requests}");
                }
            }
            requests += 1;
        };
        assert_eq!(got, field(&record, "want"), "{record:?}");
    }
}

#[test]
fn the_proxy_is_chosen_as_in_python() {
    use crate::https::proxy::ProxySettings;

    let all = records("proxies.txt");
    assert!(all.len() > 300);
    let mut differ = BTreeSet::new();
    for record in &all {
        let env: Vec<(OsString, OsString)> = record
            .iter()
            .filter(|(key, _)| key == "env")
            .map(|(_, pair)| pair.split_once('=').unwrap())
            .map(|(name, value)| (unescape(name).into(), unescape(value).into()))
            .collect();
        let url = Url::parse(field(record, "url")).unwrap();
        let ours = match ProxySettings::new(&env).choose(&url) {
            Ok(None) => "direct".to_string(),
            Err(e) => {
                assert_eq!(e.kind(), ErrorKind::Proxy);
                "error".into()
            }
            Ok(Some(choice)) => format!(
                "proxy {} {} {} {}",
                choice.scheme.as_str(),
                choice.host.trim_matches(['[', ']']),
                choice.port,
                choice
                    .credentials
                    .map_or("-".into(), |(user, password)| base64(
                        format!("{user}:{password}").as_bytes()
                    ))
            ),
        };
        if ours != field(record, "want") {
            assert_eq!(ours, "error", "{record:?}");
            differ.insert(field(record, "env").split_once('=').unwrap().1);
        }
    }
    // Python opens a CONNECT tunnel through these for an https target; a SOCKS or FTP server
    // does not understand it. The last two cannot be connected to at all.
    let known = [
        " http://p.example:3128",
        "ftp://p.example:21",
        "http://p.example:99999",
        "socks5://p.example:1080",
    ];
    assert_eq!(differ.into_iter().collect::<Vec<_>>(), known);
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let at = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let bits = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                char::from(DIGITS[(bits >> (18 - 6 * i) & 63) as usize])
            } else {
                '='
            });
        }
    }
    out
}

/// The tables are what the committed generator writes today. Skipped without Python 3.14.
#[test]
fn the_tables_are_the_generated_ones() {
    let python = |args: &[&str]| {
        Command::new("python3")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .args(args)
            .output()
    };
    let version = python(&["-c", "import sys; print(sys.version_info[:2])"]);
    if !version.is_ok_and(|out| out.stdout == b"(3, 14)\n") {
        eprintln!("skipped: python3 is not CPython 3.14");
        return;
    }
    for script in ["gen_urllib_tables.py", "gen_trust_table.py"] {
        let path = format!("{}/tools/{script}", env!("CARGO_MANIFEST_DIR"));
        let out = python(&[&path, "--check"]).unwrap();
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "rerun {script} with --write: {text}");
    }
}

#[test]
fn the_helpers_agree_with_python_on_odd_text() {
    assert_eq!(quote_latin1("a b\u{e9}\u{7f}~%"), "a%20b%E9%7F~%");
    assert!(urlsplit("http://[::1").is_err());
    assert_eq!(urlsplit(" \u{1}http://h/a\tb").unwrap().path, "/ab");
}

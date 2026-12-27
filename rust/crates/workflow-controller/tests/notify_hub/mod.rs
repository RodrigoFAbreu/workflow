//! A server on 127.0.0.1 that keeps SignalHub's rules for repeated keys, after a script of answers.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

/// One request: the first line, the headers with small names, and the body.
#[derive(Clone, Debug)]
pub struct Seen {
    pub first: String,
    pub headers: HashMap<String, String>,
    pub body: String,
}

/// An answer of the script; the text is a target for `Location`.
#[derive(Clone, Debug)]
pub enum Step {
    Status(u16),
    Redirect(u16, String),
    Close,
}

#[derive(Default)]
struct Inner {
    script: VecDeque<Step>,
    seen: Vec<Seen>,
    events: HashMap<String, String>,
}

/// The server. Its thread ends with the process.
pub struct Hub {
    pub url: String,
    inner: Arc<Mutex<Inner>>,
}

impl Hub {
    pub fn new() -> Hub {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let inner = Arc::new(Mutex::new(Inner::default()));
        let shared = Arc::clone(&inner);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = serve(stream, &shared);
            }
        });
        Hub { url, inner }
    }

    pub fn queue(&self, steps: impl IntoIterator<Item = Step>) {
        self.lock().script.extend(steps);
    }

    /// The requests since the last call.
    pub fn take(&self) -> Vec<Seen> {
        std::mem::take(&mut self.lock().seen)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn serve(stream: TcpStream, inner: &Mutex<Inner>) -> std::io::Result<()> {
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let first = line.trim_end().to_owned();
    let mut headers = HashMap::new();
    loop {
        line.clear();
        reader.read_line(&mut line)?;
        match line.trim_end().split_once(": ") {
            Some((name, value)) => headers.insert(name.to_lowercase(), value.to_owned()),
            None => break,
        };
    }
    let length = headers.get("content-length").and_then(|n| n.parse().ok());
    let mut body = vec![0; length.unwrap_or(0)];
    reader.read_exact(&mut body)?;
    let body = String::from_utf8(body).unwrap();
    let key = headers.get("idempotency-key").cloned().unwrap_or_default();
    let step = {
        let mut inner = inner.lock().unwrap();
        inner.seen.push(Seen {
            first,
            headers,
            body: body.clone(),
        });
        inner.script.pop_front().unwrap_or_else(|| {
            Step::Status(match inner.events.get(&key) {
                None => {
                    inner.events.insert(key, body);
                    201
                }
                Some(known) if *known == body => 200,
                Some(_) => 422,
            })
        })
    };
    let (status, location) = match step {
        Step::Close => return Ok(()),
        Step::Status(status) => (status, String::new()),
        Step::Redirect(status, target) => (status, format!("Location: {target}\r\n")),
    };
    write!(
        &stream,
        "HTTP/1.1 {status} Any\r\n{location}Content-Length: 2\r\n\r\n{{}}"
    )
}

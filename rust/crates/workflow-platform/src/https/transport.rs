//! One exchange with one server through `ureq`: no redirect, no policy.
//!
//! The connection chain is ureq's own (`CONNECT` proxy, TCP), but for the TLS step ([`super::tls`]).
//! Two additions only watch: which stage the exchange has reached, and how a connection was cut.
//! Two more give each address and the TLS handshake a time limit of its own. [`Observed`] also
//! reads what a proxy answers ([`super::tunnel`]).

use std::error::Error as StdError;
use std::fmt;
use std::io;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use ureq::config::{AutoHeaderValue, Config};
use ureq::http;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectProxyConnector, ConnectionDetails, Connector, NextTimeout, TcpConnector,
    Transport,
};
use ureq::{Agent, Proxy, ProxyProtocol, Timeout};

use super::chain::Refusal;
use super::error::{Error, ErrorKind, TlsProblem};
use super::interrupt::{Guard, Interrupt};
use super::proxy::ProxyChoice;
use super::tls::Tls;
use super::trust::Store;
use super::tunnel::{BadAnswer, TunnelAnswer};
use super::url::Scheme;

/// How a host name becomes addresses. Only tests replace it.
pub(super) type Lookup = Arc<dyn Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + Sync>;

pub(super) fn system_lookup() -> Lookup {
    Arc::new(|host, port| {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        Ok((bare, port).to_socket_addrs()?.collect())
    })
}

/// How long an exchange may take.
#[derive(Clone, Copy)]
pub(super) struct Clock {
    pub operation: Duration,
    pub deadline: Option<Instant>,
}

impl Clock {
    pub fn expired(&self) -> bool {
        self.deadline.is_some_and(|end| Instant::now() >= end)
    }

    pub fn timed_out(&self, waiting_for: &str) -> Error {
        // ureq cuts its shares of the time for a connect down to whole milliseconds, so the
        // last one can end a little before the deadline that caused it.
        const EARLY: Duration = Duration::from_millis(25);
        if self
            .deadline
            .is_some_and(|end| end.saturating_duration_since(Instant::now()) <= EARLY)
        {
            return deadline_passed();
        }
        let detail = format!("no progress within {:?} {waiting_for}", self.operation);
        Error::new(ErrorKind::Timeout, detail)
    }
}

pub(super) fn deadline_passed() -> Error {
    Error::new(ErrorKind::Deadline, "the request's deadline passed")
}

pub(super) fn interrupted() -> Error {
    Error::new(ErrorKind::Interrupted, "the request was interrupted")
}

/// Everything one exchange needs.
pub(super) struct Exchange {
    pub request: http::Request<Option<Vec<u8>>>,
    pub proxy: Option<ProxyChoice>,
    pub store: Option<Arc<Store>>,
    pub lookup: Lookup,
    pub clock: Clock,
    pub interrupt: Option<Interrupt>,
}

/// A response head, and what its body still depends on.
pub(super) struct Exchanged {
    pub head: http::response::Parts,
    pub body: ureq::Body,
    pub watch: Watch,
    pub guard: Option<Guard>,
}

enum Event<T> {
    Answer(T),
    Interrupted,
    /// The thread of the exchange is over. After an answer nobody reads this.
    Ended,
}

/// Tells the caller about the thread that holds it: the answer, and in any case the end. An
/// interrupt switch also holds a sender, so the end of the channel cannot tell that.
struct Teller<T>(mpsc::Sender<Event<T>>);

impl<T> Drop for Teller<T> {
    fn drop(&mut self) {
        let _ = self.0.send(Event::Ended);
    }
}

/// Run the exchange up to the end of the response headers. It runs on a thread of its own, so
/// that the deadline and an interrupt also end what the system cannot cut short: a name
/// lookup and a TCP connect. A thread left behind ends with that step, at the latest after
/// the per-operation timeout, and sends nothing more.
pub(super) fn run(exchange: Exchange) -> Result<Exchanged, Error> {
    let Exchange {
        request,
        proxy,
        store,
        lookup,
        clock,
        interrupt,
    } = exchange;
    if clock.expired() {
        return Err(deadline_passed());
    }
    let watch = Watch::default();
    let agent = agent(proxy, store, lookup, clock, interrupt.clone(), &watch)?;
    let (worker, stopped) = (agent.clone(), agent.clone());
    let work = move || {
        let (parts, body) = request.into_parts();
        match body {
            Some(body) => worker.run(http::Request::from_parts(parts, body)),
            None => worker.run(http::Request::from_parts(parts, ())),
        }
    };
    let stop = move || stopped.shutdown();
    let (answer, guard) = watched(work, stop, interrupt.as_ref(), clock.deadline)?;
    if interrupt.is_some_and(|i| i.is_interrupted()) {
        return Err(interrupted());
    }
    let (head, body) = answer
        .map_err(|e| match watch.stage() {
            Stage::Answer => explain(&e, Stage::Answer, &clock).after_sending(),
            stage => explain(&e, stage, &clock),
        })?
        .into_parts();
    Ok(Exchanged {
        head,
        body,
        watch,
        guard,
    })
}

/// Run `work` on a thread of its own and wait for it, up to the deadline or an interrupt; then
/// `stop` it. A thread that ends without an answer is an error, never a longer wait. The guard
/// keeps `stop` ready for an interrupt.
pub(super) fn watched<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    stop: impl FnOnce() + Clone + Send + 'static,
    interrupt: Option<&Interrupt>,
    deadline: Option<Instant>,
) -> Result<(T, Option<Guard>), Error> {
    let (tell, events) = mpsc::channel();
    let guard = match interrupt {
        None => None,
        Some(interrupt) => {
            let (tell, stop) = (tell.clone(), stop.clone());
            let guard = interrupt.on_interrupt(move || {
                let _ = tell.send(Event::Interrupted);
                stop();
            });
            Some(guard.ok_or_else(interrupted)?)
        }
    };
    let teller = Teller(tell);
    thread::Builder::new()
        .name("https-request".into())
        .spawn(move || {
            // The caller may have left; then the connection closes here.
            let _ = teller.0.send(Event::Answer(work()));
        })
        .map_err(|e| Error::from_os(ErrorKind::Connection, "no thread for the request", &e))?;
    let event = match deadline {
        None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
        Some(end) => events.recv_timeout(end.saturating_duration_since(Instant::now())),
    };
    match event {
        Ok(Event::Answer(answer)) => Ok((answer, guard)),
        Ok(Event::Interrupted) => Err(interrupted()),
        Err(RecvTimeoutError::Timeout) => {
            stop();
            Err(deadline_passed())
        }
        Ok(Event::Ended) | Err(RecvTimeoutError::Disconnected) => Err(Error::new(
            ErrorKind::Protocol,
            "the HTTP library failed on the server's answer",
        )),
    }
}

fn agent(
    proxy: Option<ProxyChoice>,
    store: Option<Arc<Store>>,
    lookup: Lookup,
    clock: Clock,
    interrupt: Option<Interrupt>,
    watch: &Watch,
) -> Result<Agent, Error> {
    let tls = Tls::new(store)
        .map_err(|_| Error::from_tls(TlsProblem::Handshake, "the TLS library cannot be used"))?;
    let left = clock
        .deadline
        .map(|end| end.saturating_duration_since(Instant::now()));
    let proxied = proxy.is_some();
    // No limit on the whole connection setup: each of its steps has its own.
    let config = Agent::config_builder()
        .proxy(proxy.map(ureq_proxy).transpose()?)
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .user_agent(AutoHeaderValue::None)
        .accept(AutoHeaderValue::None)
        .accept_encoding(AutoHeaderValue::None)
        .max_idle_connections(0)
        .timeout_global(left)
        .timeout_resolve(Some(clock.operation))
        .timeout_per_read(Some(clock.operation))
        .timeout_per_write(Some(clock.operation))
        .build();
    let chain = ()
        .chain(ConnectProxyConnector::default())
        .chain(EachAddress {
            tcp: TcpConnector::default(),
            clock,
            interrupt,
        })
        .chain(Mark(watch.clone()))
        .chain(OwnTime(tls, clock))
        .chain(Observe {
            watch: watch.clone(),
            proxied,
            limit: clock.operation,
        });
    Ok(Agent::with_parts(
        config,
        chain,
        Lookups(lookup, clock.operation),
    ))
}

fn ureq_proxy(choice: ProxyChoice) -> Result<Proxy, Error> {
    let protocol = match choice.scheme {
        Scheme::Http => ProxyProtocol::Http,
        Scheme::Https => ProxyProtocol::Https,
    };
    let mut proxy = Proxy::builder(protocol)
        .host(&choice.host)
        .port(choice.port);
    if let Some((user, password)) = &choice.credentials {
        proxy = proxy.username(user).password(password);
    }
    proxy
        .build()
        .map_err(|_| Error::new(ErrorKind::Proxy, "the HTTP library refuses the proxy"))
}

/// What the chain saw of the current exchange.
#[derive(Clone, Default)]
pub(super) struct Watch(Arc<Seen>);

#[derive(Default)]
struct Seen {
    stage: AtomicU8,
    cut: Mutex<Option<Cut>>,
}

/// How a connection ended out of order.
#[derive(Clone, Copy)]
pub(super) enum Cut {
    /// By a reset from the other side, with the system's error number.
    Reset(Option<i32>),
    /// Otherwise, such as a TLS session without its closing message.
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    Connect,
    /// Asking the proxy for the tunnel.
    Tunnel,
    Handshake,
    /// Sending the request.
    Exchange,
    /// Waiting for the answer, or reading it.
    Answer,
}

impl Watch {
    fn enter(&self, stage: Stage) {
        self.0.stage.store(stage as u8, Ordering::SeqCst);
    }

    fn stage(&self) -> Stage {
        match self.0.stage.load(Ordering::SeqCst) {
            0 => Stage::Connect,
            1 => Stage::Tunnel,
            2 => Stage::Handshake,
            3 => Stage::Exchange,
            _ => Stage::Answer,
        }
    }

    /// How the connection was cut, if it did not end in order. ureq takes a reset, or the end
    /// of a TLS stream without its closing message, for a normal end of the body.
    pub fn cut(&self) -> Option<Cut> {
        *self.0.cut.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `details` with the whole time of one step from now on.
fn renewed<'a>(
    details: &ConnectionDetails<'a>,
    addrs: ResolvedSocketAddrs,
    clock: &Clock,
) -> Result<ConnectionDetails<'a>, ureq::Error> {
    let left = clock
        .deadline
        .map(|end| end.saturating_duration_since(Instant::now()));
    let (after, reason) = match left {
        Some(Duration::ZERO) => return Err(ureq::Error::Timeout(Timeout::Global)),
        Some(left) if left < clock.operation => (left, Timeout::Global),
        _ => (clock.operation, Timeout::Connect),
    };
    Ok(ConnectionDetails {
        uri: details.uri,
        addrs,
        config: details.config,
        request_level: details.request_level,
        resolver: details.resolver,
        now: (details.current_time)(),
        timeout: NextTimeout {
            after: after.into(),
            reason,
            ..details.timeout
        },
        current_time: Arc::clone(&details.current_time),
        run_connector: Arc::clone(&details.run_connector),
        register_shutdown: Arc::clone(&details.register_shutdown),
    })
}

/// `socket.create_connection`: the addresses in their order, each with the whole time, whatever
/// the error of the one before; the last error is the one reported.
struct EachAddress {
    tcp: TcpConnector,
    clock: Clock,
    interrupt: Option<Interrupt>,
}

impl<In: Transport> Connector<In> for EachAddress {
    type Out = <TcpConnector as Connector<In>>::Out;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        if chained.is_some() {
            // The tunnel of a proxy.
            return self.tcp.connect(details, chained);
        }
        let mut last = ureq::Error::HostNotFound;
        for address in &details.addrs {
            let mut one = details.resolver.empty();
            one.push(*address);
            let result = self.tcp.connect(&renewed(details, one, &self.clock)?, None);
            if self.interrupt.as_ref().is_some_and(|i| i.is_interrupted()) {
                return result;
            }
            match result {
                Err(e @ (ureq::Error::Io(_) | ureq::Error::Timeout(Timeout::Connect))) => last = e,
                done => return done,
            }
        }
        Err(last)
    }
}

impl fmt::Debug for EachAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EachAddress")
    }
}

/// The TLS handshake with the whole time of a step, however long the connect took.
struct OwnTime(Tls, Clock);

impl<In: Transport> Connector<In> for OwnTime {
    type Out = <Tls as Connector<In>>::Out;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let details = renewed(details, details.addrs.clone(), &self.1)?;
        self.0.connect(&details, chained)
    }
}

impl fmt::Debug for OwnTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OwnTime")
    }
}

/// Stands between TCP and TLS: a failure after it, up to [`Observe`], is the handshake's.
struct Mark(Watch);

impl<In: Transport> Connector<In> for Mark {
    type Out = In;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<In>, ureq::Error> {
        if details.needs_tls() {
            self.0.enter(Stage::Handshake);
        }
        Ok(chained)
    }
}

impl fmt::Debug for Mark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Mark")
    }
}

/// The end of the chain: a usable connection. With a proxy the chain runs twice, first for the
/// connection to the proxy itself. That one is not watched, but asking for the tunnel is one step.
struct Observe {
    watch: Watch,
    proxied: bool,
    limit: Duration,
}

impl<In: Transport> Connector<In> for Observe {
    type Out = Observed<In>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Observed<In>>, ureq::Error> {
        let to_proxy = self.proxied && details.config.proxy().is_none();
        self.watch.enter(if to_proxy {
            Stage::Tunnel
        } else {
            Stage::Exchange
        });
        Ok(chained.map(|inner| Observed {
            inner,
            watch: self.watch.clone(),
            to_proxy,
            tunnel: to_proxy.then(|| (Instant::now() + self.limit, TunnelAnswer::default())),
        }))
    }
}

impl fmt::Debug for Observe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Observe")
    }
}

struct Observed<T> {
    inner: T,
    watch: Watch,
    to_proxy: bool,
    /// Until the proxy has answered: when it must have, and what it said so far.
    tunnel: Option<(Instant, TunnelAnswer)>,
}

impl<T: Transport> Observed<T> {
    /// Read the whole answer of the proxy, and hand ureq one that has its status only.
    fn await_tunnel(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let start = Instant::now();
        loop {
            let Some((end, answer)) = &mut self.tunnel else {
                return self.inner.await_input(timeout);
            };
            let own = end.saturating_duration_since(Instant::now());
            let given = timeout.after.saturating_sub(start.elapsed());
            let (after, reason) = match own < given {
                true => (own, Timeout::Connect),
                false => (given, timeout.reason),
            };
            let more = self.inner.await_input(NextTimeout {
                after: after.into(),
                reason,
                ..timeout
            })?;
            let buffers = self.inner.buffers();
            let status = answer
                .add(buffers.input())
                .map_err(|e| ureq::Error::Other(Box::new(e)))?;
            // What came after the head goes too, as in Python: a TLS server does not speak first.
            buffers.input_consume(buffers.input().len());
            if let Some(status) = status {
                // It has room: the buffer is empty now, and is made for whole heads (128 KB).
                let head = format!("HTTP/1.1 {status} \r\n\r\n");
                buffers.input_append_buf()[..head.len()].copy_from_slice(head.as_bytes());
                buffers.input_appended(head.len());
                self.tunnel = None;
                return Ok(true);
            }
            if !more {
                return Ok(false);
            }
        }
    }
}

impl<T: Transport> Transport for Observed<T> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.inner.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        if self.to_proxy {
            return self.await_tunnel(timeout);
        }
        self.watch.enter(Stage::Answer);
        let result = self.inner.await_input(timeout);
        if let Err(ureq::Error::Io(e)) = &result {
            let mut cut = self
                .watch
                .0
                .cut
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cut.get_or_insert(match e.kind() {
                io::ErrorKind::ConnectionReset => Cut::Reset(e.raw_os_error()),
                _ => Cut::Other,
            });
        }
        result
    }

    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }

    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

impl<T: fmt::Debug> fmt::Debug for Observed<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Observed").field(&self.inner).finish()
    }
}

/// Name lookup with a time limit. The system call itself cannot be stopped: at the limit its
/// thread is left behind, and its answer is thrown away.
struct Lookups(Lookup, Duration);

impl fmt::Debug for Lookups {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Lookups")
    }
}

/// A failed name lookup, carried through ureq.
#[derive(Debug)]
struct LookupFailed(io::Error);

impl fmt::Display for LookupFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl StdError for LookupFailed {}

impl Resolver for Lookups {
    fn resolve(
        &self,
        uri: &http::Uri,
        _: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let failed = |e: io::Error| ureq::Error::Other(Box::new(LookupFailed(e)));
        let host = uri.host().unwrap_or_default().to_string();
        let port = match (uri.port_u16(), uri.scheme_str()) {
            (Some(port), _) => port,
            (None, Some("https")) => Scheme::Https.default_port(),
            (None, _) => Scheme::Http.default_port(),
        };
        let (tell, answer) = mpsc::channel();
        let lookup = Arc::clone(&self.0);
        thread::Builder::new()
            .name("https-lookup".into())
            .spawn(move || {
                let _ = tell.send(lookup(&host, port));
            })
            .map_err(ureq::Error::Io)?;
        let (limit, reason) = if self.1 < *timeout.after {
            (self.1, Timeout::Resolve)
        } else {
            (*timeout.after, timeout.reason)
        };
        let addresses = match answer.recv_timeout(limit) {
            Ok(result) => result.map_err(failed)?,
            Err(RecvTimeoutError::Timeout) => return Err(ureq::Error::Timeout(reason)),
            Err(RecvTimeoutError::Disconnected) => return Err(ureq::Error::HostNotFound),
        };
        let mut out = self.empty();
        // ureq's list holds 16.
        for address in addresses.into_iter().take(16) {
            out.push(address);
        }
        if out.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(out)
    }
}

/// Our error for one of ureq's. No text of ureq's is copied: some of it quotes the request or
/// the server.
fn explain(e: &ureq::Error, stage: Stage, clock: &Clock) -> Error {
    match e {
        ureq::Error::Timeout(Timeout::Global) => deadline_passed(),
        ureq::Error::Timeout(reason) => clock.timed_out(match reason {
            Timeout::Resolve => "while resolving the host name",
            Timeout::Connect => "while connecting",
            Timeout::PerWrite => "while sending",
            _ => "while waiting for the server",
        }),
        ureq::Error::HostNotFound => Error::new(ErrorKind::Dns, "the host name has no address"),
        ureq::Error::Other(inner) => match inner.downcast_ref::<LookupFailed>() {
            // The system's text for a lookup names no host.
            Some(LookupFailed(io)) => {
                let detail = format!("the host name could not be resolved: {io}");
                Error::new(ErrorKind::Dns, detail)
            }
            None => match inner.downcast_ref::<BadAnswer>() {
                Some(BadAnswer(detail)) => Error::new(ErrorKind::Proxy, *detail),
                None => Error::new(ErrorKind::Connection, "the connection failed"),
            },
        },
        ureq::Error::ConnectProxyFailed(text) => {
            let error = Error::new(ErrorKind::Proxy, "the proxy refused the tunnel");
            // "proxy server responded 407/407" is the only place the status is.
            match text.rsplit('/').next().and_then(|s| s.parse().ok()) {
                Some(status) => error.with_status(status),
                None => error,
            }
        }
        ureq::Error::Rustls(e) => explain_tls(e),
        ureq::Error::Tls(_) | ureq::Error::TlsRequired => {
            Error::from_tls(TlsProblem::Handshake, "the TLS connection failed")
        }
        ureq::Error::Io(e) => explain_io(e, stage, clock),
        ureq::Error::Http(_) | ureq::Error::BadUri(_) => {
            Error::input("the HTTP library refuses the request")
        }
        ureq::Error::ConnectionFailed => Error::new(ErrorKind::Connection, "the connection failed"),
        ureq::Error::LargeResponseHeader(..) => {
            Error::new(ErrorKind::Protocol, "the response headers are too large")
        }
        _ => Error::new(
            ErrorKind::Protocol,
            "the server's answer is not valid HTTP/1.1",
        ),
    }
}

fn explain_io(e: &io::Error, stage: Stage, clock: &Clock) -> Error {
    if let Some(inner) = e.get_ref() {
        if let Some(e) = inner.downcast_ref::<rustls::Error>() {
            return explain_tls(e);
        }
        if let Some(e) = inner.downcast_ref::<ureq::Error>() {
            return explain(e, stage, clock);
        }
    }
    if e.kind() != io::ErrorKind::UnexpectedEof {
        return Error::from_os(ErrorKind::Connection, "the connection failed", e);
    }
    match stage {
        Stage::Handshake => Error::from_tls(
            TlsProblem::Handshake,
            "the server closed the connection during the TLS handshake",
        ),
        _ => Error::from_os(
            ErrorKind::Connection,
            "the server closed the connection without a complete answer",
            e,
        ),
    }
}

/// The error of a read of the body.
pub(super) fn explain_body(e: &io::Error, cut: Option<Cut>, clock: &Clock) -> Error {
    if e.get_ref().is_none_or(|inner| {
        inner.downcast_ref::<rustls::Error>().is_none()
            && inner.downcast_ref::<ureq::Error>().is_none()
    }) && e.kind() == io::ErrorKind::UnexpectedEof
    {
        return short_body(cut);
    }
    explain_io(e, Stage::Answer, clock).after_sending()
}

pub(super) fn short_body(cut: Option<Cut>) -> Error {
    let error = match cut {
        Some(Cut::Reset(number)) => Error::from_os(
            ErrorKind::ShortBody,
            "the connection was reset before the end of the body",
            &number.map_or_else(
                || io::ErrorKind::ConnectionReset.into(),
                io::Error::from_raw_os_error,
            ),
        ),
        _ => Error::new(
            ErrorKind::ShortBody,
            "the connection ended before the end of the body",
        ),
    };
    error.after_sending()
}

fn explain_tls(e: &rustls::Error) -> Error {
    use rustls::AlertDescription as Alert;
    use rustls::CertificateError as Bad;
    let why = match e {
        rustls::Error::InvalidCertificate(why) => why,
        rustls::Error::PeerIncompatible(_)
        | rustls::Error::AlertReceived(
            Alert::HandshakeFailure | Alert::ProtocolVersion | Alert::InsufficientSecurity,
        ) => return Error::from_tls(
            TlsProblem::Handshake,
            "the server offers no TLS version, cipher or kind of key that this program supports",
        ),
        _ => return Error::from_tls(TlsProblem::Handshake, "the TLS handshake failed"),
    };
    if let Bad::Other(other) = why {
        if let Some(refusal) = other.0.downcast_ref::<Refusal>() {
            return Error::from_tls(refusal.problem, refusal.detail);
        }
    }
    let (problem, detail) = match why {
        Bad::UnknownIssuer => (
            TlsProblem::UnknownIssuer,
            "the server's certificate is from an unknown authority",
        ),
        Bad::Expired | Bad::ExpiredContext { .. } => {
            (TlsProblem::Expired, "the server's certificate has expired")
        }
        Bad::NotValidYet | Bad::NotValidYetContext { .. } => (
            TlsProblem::NotYetValid,
            "the server's certificate is not valid yet",
        ),
        Bad::NotValidForName | Bad::NotValidForNameContext { .. } => (
            TlsProblem::WrongHostName,
            "the server's certificate is for another host name",
        ),
        _ => (
            TlsProblem::BadCertificate,
            "the server's certificate is not acceptable",
        ),
    };
    Error::from_tls(problem, detail)
}

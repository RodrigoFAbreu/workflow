# HTTPS

`workflow_platform::https` is the one HTTP client of the Rust ports of the Workflow Manager and the
Workflow Controller. It is the transport only: it knows nothing of releases, notifications, retries
or messages. It replaces Python's `urllib.request` (CPython 3.14.10), and differs from it only
where this page says so.

`Client::new(env)` takes the environment to read proxies and certificate places from.
`client.send(&request, &options)` returns a `Response` for every answer of the server, whatever its
status, and an `Error` for everything else. The body is read through the response.

## Rules

**Requests.** GET and POST, with headers and a body. A second value for a header replaces the
first. Values are sent as Latin-1. The module sets the headers that frame the message or the
connection (`Host`, `Content-Length`, `Connection` and the like) and refuses them from a caller.
Without a `User-Agent` it sends `workflow-platform`; without an `Accept-Encoding` it sends
`identity`. An answer is never decompressed. Each request uses a new connection.

**Checks before anything is sent.** Control characters in a header name, a header value or a URL are
refused, and so are spaces, characters outside ASCII and user info in a URL. A URL must be `http` or
`https` with a host and, if it names one, a port from 1 to 65535.

**Time.** There are two limits.

- The *operation timeout* is always set. It bounds one step, as Python's `timeout` does: the name
  lookup, the connect to one address, the proxy's answer to `CONNECT`, the TLS handshake, one send,
  one receive. It fails as `Timeout`.
- The *deadline* is optional, and an instant. It bounds everything: lookup, connection, TLS,
  headers, every redirect and the reading of the body. It fails as `Deadline`. Several requests can
  share one.

A host's addresses are tried in their order, whatever the error of the one before, each with the
whole operation timeout; the error of the last one is reported. This is `socket.create_connection`.
So without a deadline a host with several silent addresses takes several timeouts. The first 16
addresses are used.

Without a deadline a server that sends a byte now and then can hold a request for as long as it
likes, up to the size cap.

**Size.** `max_body` bounds the bytes given to the caller, whatever `Content-Length` says. One byte
more is `TooLarge`. A body of exactly `max_body` bytes is fine.

**Redirects.** The module follows them, not the HTTP library.

- 301, 302, 303, 307 and 308 are followed for GET; 301, 302 and 303 for POST. Any other status, or
  no `Location` (or `URI`) header, makes the redirect answer the response.
- The next request is a GET without a body and without `Content-Type`.
- Targets are resolved and quoted as `urljoin` and `quote` do.
- At most ten targets, and at most four visits to the same one (`RedirectRules::urllib()`).
- `RedirectRules::none()` is the rule of the Controller's notifier (1.35.1). It follows nothing: every
  3xx answer is the response, and its target is not read.
- `RedirectRules::never_weaker(max_targets)` is the Manager's rule: never from `https` to another
  scheme, and to `http` only on a loopback host. `RedirectRules::check` adds a caller's own rule.
- `Authorization`, `Cookie` and `Proxy-Authorization` are dropped when the scheme, the host or the
  port changes. They do not come back if a later redirect returns to the first origin.
- A refusal is `RedirectRefused`; `Error::redirect()` tells the reason and both URLs.

**Short bodies.** A body that ends before its `Content-Length` or its last chunk is `ShortBody`. So
is a body without a length whose connection was reset, or whose TLS session ended without the
closing message. After an error every further read gives the same error.

**Resets.** `Error::is_reset()` is true when the other side reset the connection, and
`Error::os_error()` is then the system's number. That holds in every phase: for a body the kind is
`ShortBody`, before it `Connection`. A reset after the last byte of a complete body is no error.
`Error::is_after_sending()` tells a failure while waiting for the answer or reading it, which
`urllib` raises as it is, from an earlier one, which it wraps in a `URLError`.

**The certificate store.** `SSL_CERT_FILE` and `SSL_CERT_DIR` each replace their own default place, as
OpenSSL does; `SSL_CERT_DIR` may name several directories, separated by colons. The defaults are those
of the Python that the ports are compared with: `/etc/ssl/cert.pem`, or `/etc/pki/tls/cert.pem` if that
does not exist, and `/etc/ssl/certs`, or `/etc/pki/tls/certs`. No other place is tried. From a directory
only the files that OpenSSL finds count: `HASH.0`, `HASH.1` and so on, as `openssl rehash` names them. A
place that cannot be opened is skipped, and so is an `SSL_CERT_FILE` with a broken certificate. A
certificate that lies in the file of another name's hash puts its own name in doubt, wherever else that
name is found. A file that is not plain PEM with certificates only is in doubt: OpenSSL may read it in
another way. In doubt no server is trusted whose authority it could concern, not even through a later
place. If no certificate is left at all, `https` requests fail as `CertificateStore`. The store is read
once per client (its clones share it), for the first request that needs it; after a failure the next
request reads it again. No setting turns the checks off.

**Trust.** The aim is to trust no server that Python's `ssl.create_default_context` (CPython 3.14 with
OpenSSL 3.5, `VERIFY_X509_STRICT` and `VERIFY_X509_PARTIAL_CHAIN`) refuses. This was compared, not
proven: with the cases of `testdata/tls/trust.txt`, and with random chains and changed certificates. The
one known exception is a server certificate in the store, below. `src/https/chain.rs` chooses one chain
by OpenSSL's rules. webpki gets the certificates of that chain only, in which every authority has a name
of its own, so it verifies that chain and no other. Every certificate in it is checked, the store's too,
at the time of the handshake:

- From the server's certificate on, the issuer is taken from the store if it is there, else from what
  the server sent, in any order. Name, key identifier and serial number must fit; one that is valid now
  goes first. The first choice stands, even if another chain would do. For one name only the first place
  counts that has it: the file, then the directories. A name in doubt has no certificate that counts.
- An anchor is any certificate of the store that is a certificate authority and valid today, whether
  self-signed or not. A self-signed server certificate can be in the store itself; its host name, dates
  and purpose are checked as ever. Such a certificate, which the user put in the store, is trusted by
  itself: what else the server sends does not count, where Python can also judge a sent certificate of
  the same name. When it is refused, the error can name an unknown authority where Python names the host,
  or an expired authority that the server sent.
- Every authority needs critical basic constraints with `CA:TRUE`, a key usage with `keyCertSign`, a
  subject key identifier, and an extended key usage, if any, for TLS servers. Every certificate but the
  anchor needs an authority key identifier.
- What OpenSSL reads in a certificate must be readable here too. In doubt the certificate is refused.

The checks of this crate can only refuse: every acceptance is webpki's own answer for that chain. The
reading of the store is the exception, as it decides which certificates are trusted.

**Proxies.** Chosen for every hop with `urllib`'s rules: `http_proxy` and `https_proxy` in any case,
lower case first; `HTTP_PROXY` ignored when `REQUEST_METHOD` is set; `no_proxy` with `*`, suffixes
and ports. `ALL_PROXY` is ignored. A user and password in the proxy's URL go to the proxy only.
A proxy's answer to `CONNECT` is read as `http.client` reads it: a status line and up to 99 headers, in
lines of at most 64 KB, whatever they hold. Any status but 200 is `Proxy`, with the status in
`Error::status()`; so is an answer that is not HTTP, without a status.

**Interrupt.** `Interrupt::interrupt()`, from any thread, ends every request that was given the
switch or a clone, in any phase, as `Interrupted`. It is final: later requests with it fail at once.
It takes locks, so it must not be called from a signal handler.

**Secrets.** `Debug` and `Display` of every type show no header value, no user info and no query or
fragment of a URL. `RedirectRefusal::from_url()` and `to_url()` and `Url::as_str()` return the full
URL, for callers whose own messages need it: redact before printing.

**Error kinds.** `InvalidInput`, `CertificateStore`, `Dns`, `Connection`, `Proxy`, `Tls` (with
`Error::tls()`: unknown issuer, expired, not yet valid, wrong host name, bad certificate, handshake),
`Timeout`, `Deadline`, `Interrupted`, `RedirectRefused`, `Protocol`, `ShortBody`, `TooLarge`. An
`Error` survives the way through `std::io::Error`: `Error::from_io` gets it back.

## Differences from Python

On purpose, for safety:

| Python | Here |
|---|---|
| `urllib` keeps `Authorization` and `Cookie` when it follows a redirect to another origin | Only to the same origin |
| Accepts a body shorter than its `Content-Length` when it is read in parts (`read(n)`); only `read()` fails | `ShortBody` |
| Reads the body of a redirect answer | Drops it unread |
| Follows a redirect to `ftp` | Refused |
| Accepts user info, a backslash or no name in the host of a URL, and fails later | Refused |
| Only refuses line breaks in header values | Refuses every control character, tabs too |
| Takes a SOCKS or FTP proxy for an `https` target and sends it `CONNECT` | Refused as `Proxy` |

From the libraries:

| Python | Here |
|---|---|
| Sends `http` through a proxy as a plain proxy request | Uses `CONNECT`, which many proxies allow for port 443 only |
| Sends the request for an `http` target on through `https_proxy` when its proxy is `https` | Does not |
| Has no limit on the name lookup | The operation timeout |
| Gives the server's reason phrase | Only the standard one |
| Trusts some servers that are rare | Refuses them, see below |
| Raises `BadStatusLine` or `LineTooLong`, which are no `OSError`, for a proxy's answer that is not HTTP | `Proxy` |
| Takes headers with a folded line, a space before the colon or a control character in the value, two different lengths, and a head above 64 KB | `Protocol` |
| Refuses an answer that starts with an empty line | Skips the line |
| Adds `Content-Type: application/x-www-form-urlencoded` to a POST without one | Adds nothing |
| Adds `User-Agent: Python-urllib/3.14` | `workflow-platform` |
| Sends `"`, `<`, `>` and `` ` `` in a path as they are | Escapes them |

Python reaches or trusts the servers below and this module does not. The big public authorities are not
touched: with the certificate store of an Ubuntu system, 155 certificates whose keys were replaced to
sign a test server each, both gave the same answer for every one.

- **TLS.** Servers that offer only cipher suites with CBC (`ECDHE-…-AES…-SHA256` and `-SHA384`), and
  servers with a P-521 key that speak only TLS 1.2. These are limits of rustls. The error is a failed
  handshake, and says that the server offers nothing that this program supports.
- **Keys.** RSA below 2048 bits, RSA-PSS keys and Ed448; P-224 and secp256k1 of an authority.
- **The server's certificate.** One with `CA:TRUE`; one in the store that is not self-signed and has no
  authority there; one without alternative names (Python then takes the common name), or with one that
  ends in a dot.
- **The chain.** An issuer's name written otherwise than the authority's own, such as in other case; two
  authorities of one name, as after a change of keys; an authority with a value in its name that is no
  text; more than six authorities between the server and the store; two valid certificates for one name
  in one place of the store, with one key or without a key identifier, of which one is not fit.
- **Constraints on names.** On directory names; on addresses for mail, if a certificate below has one;
  on DNS names, if the server's certificate has none, or a wildcard that covers an excluded name. On
  URIs and on names of other kinds (`otherName`), if a certificate below has one; on DNS names written
  `*.x`, `.` or `x.`; on addresses with a mask that has gaps.
- **Other parts of a certificate.** Critical policy extensions and a critical OCSP `nocheck`;
  Microsoft's or Netscape's server use as the only extended key usage of an authority; address blocks
  (RFC 3779); unique identifiers; a path length above 255 in an authority that was sent; names of kinds
  that TLS does not use, such as a registered identifier; distribution points with a list of reasons or
  a relative name; the policies extension twice; a start before 1970; lengths that are not in the
  shortest form.
- **The store.** Files that hold keys, revocation lists or the PEM labels `TRUSTED CERTIFICATE` and
  `X509 CERTIFICATE`, headers or empty lines inside a block, a byte order mark, or bytes after a
  certificate; certificates without the `=` at their end; a file that stops inside a certificate; a
  certificate in the file of another name's hash, if the server's chain has its name; a directory that can
  be entered but not listed.

Heads of answers are limited to 100 headers and 64 KB.

As in Python: a proxy without a port means 443 for `https` targets and 80 for `http`, and an
`https_proxy` of the form `https://...` is spoken to without TLS.

## Limits

- The system's name lookup and a TCP connect cannot be stopped. The caller gets its answer in time,
  because each exchange runs on a thread of its own; that thread ends when the system call does.
- A limit is checked around each read. The caller's own time between two reads counts for the
  deadline.
- Host names outside ASCII must be given in their `xn--` form.
- A security fix in the TLS libraries needs a new build: the system's OpenSSL is not used.

## Dependencies

`ureq` (HTTP/1.1), `rustls` (TLS) and `aws-lc-rs` (cryptography), pinned exactly, with default features
off. This crate itself takes only SHA-1 from `aws-lc-rs`, for the names of files in a certificate
directory. `aws-lc-sys` compiles C and assembly, so a build needs a C compiler. The `workflow` binary
and `workflow-core` must not depend on this crate.

The connection code uses ureq's `unversioned` interfaces, which may change in any release of ureq:
read `src/https/transport.rs` again before changing the pinned version.

## Tests

The tests run against servers on loopback. They need no network, and read neither the environment
nor the system's certificates.

- `testdata/tls`: a test authority and its certificates, made by `tools/gen_test_certs.sh`. The one
  private key is for these tests only.
- `testdata/tls/trust.txt`: certificate stores and servers with Python's answer to each, written by
  `tools/gen_trust_table.py --write` and checked with `--check`, both only with the OpenSSL version
  that the script names. `src/https/tests/trust.rs` lists the servers that only Python trusts;
  every other answer must agree.
- `testdata/urllib`: redirect and proxy decisions of CPython 3.14, written by
  `tools/gen_urllib_tables.py --write` and checked with `--check`. The differences above are listed
  in `src/https/tests/tables.rs`; every other record must agree.

//! What the choice of a chain needs to know of a certificate. Signatures are webpki's.
//!
//! The reader takes DER only and never panics. [`Certificate::read`] gives `None` for bytes that are
//! no certificate; an extension that OpenSSL reads and this reader cannot makes the certificate
//! [`unreadable`]. Of what is rare it reads nothing: a certificate with it is refused.
//!
//! [`unreadable`]: Certificate::unreadable

use aws_lc_rs::digest;

const BOOLEAN: u8 = 0x01;
const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OCTET_STRING: u8 = 0x04;
const OID: u8 = 0x06;
const UTF8_STRING: u8 = 0x0c;
const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;

/// The key usages that count here, as bits of [`Certificate::key_usage`].
pub(super) const DIGITAL_SIGNATURE: u8 = 0x80;
pub(super) const KEY_ENCIPHERMENT: u8 = 0x20;
pub(super) const KEY_AGREEMENT: u8 = 0x08;
pub(super) const CERTIFICATE_SIGNING: u8 = 0x04;
pub(super) const REVOCATION_SIGNING: u8 = 0x02;

/// 1.3.6.1.5.5.7.3.1
const SERVER_AUTH: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 3, 1];
/// `emailAddress` in a name, 1.2.840.113549.1.9.1
const EMAIL: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 1];

/// In Netscape's certificate type: a TLS server, and an authority for TLS, mail or programs.
pub(super) const NETSCAPE_SERVER: u8 = 0x40;
pub(super) const NETSCAPE_AUTHORITY: u8 = 0x07;

/// The kinds of a GeneralName that count here, with the one of a network address, 0x87.
const OTHER_NAME: u8 = 0xa0;
const MAIL_NAME: u8 = 0x81;
const DNS_NAME: u8 = 0x82;
const DIRECTORY_NAME: u8 = 0xa4;

/// Takes the first element of `input`: its tag and its content.
fn next<'a>(input: &mut &'a [u8]) -> Option<(u8, &'a [u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, mut rest) = rest.split_first()?;
    // Tags above 30 do not occur in a certificate.
    if tag & 0x1f == 0x1f {
        return None;
    }
    let length = if first < 0x80 {
        usize::from(first)
    } else {
        let count = usize::from(first & 0x7f);
        let digits = rest.get(..count).filter(|_| (1..=4).contains(&count))?;
        rest = &rest[count..];
        let length = digits
            .iter()
            .fold(0, |sum, digit| sum << 8 | usize::from(*digit));
        // The shortest form only.
        if digits[0] == 0 || length < 0x80 {
            return None;
        }
        length
    };
    let content = rest.get(..length)?;
    *input = &rest[length..];
    Some((tag, content))
}

fn take<'a>(input: &mut &'a [u8], tag: u8) -> Option<&'a [u8]> {
    let mut rest = *input;
    let (found, content) = next(&mut rest)?;
    if found != tag {
        return None;
    }
    *input = rest;
    Some(content)
}

/// The content of the one element that `input` is.
fn only(mut input: &[u8], tag: u8) -> Option<&[u8]> {
    take(&mut input, tag).filter(|_| input.is_empty())
}

/// Every element of `input`; `None` if one is not readable.
fn all(mut input: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let mut out = Vec::new();
    while !input.is_empty() {
        out.push(next(&mut input)?);
    }
    Some(out)
}

/// Takes an OBJECT IDENTIFIER: numbers of seven bits a byte, each in its shortest form.
fn object<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let id = take(input, OID)?;
    let shortest = id
        .split_inclusive(|byte| byte & 0x80 == 0)
        .all(|number| number[0] != 0x80);
    Some(id).filter(|id| shortest && id.last().is_some_and(|last| last & 0x80 == 0))
}

/// The content of an INTEGER, if it is in the shortest form.
fn shortest(digits: &[u8]) -> Option<&[u8]> {
    match digits {
        [] | [0, 0..0x80, ..] | [0xff, 0x80..=0xff, ..] => None,
        _ => Some(digits),
    }
}

/// An AlgorithmIdentifier: which one, and with which parameters.
fn algorithm_id(mut content: &[u8]) -> Option<()> {
    object(&mut content)?;
    match all(content)?[..] {
        [] | [(0x05, [])] | [(SEQUENCE, _)] => Some(()),
        // The curve of a key.
        [(OID, _)] => object(&mut content).map(|_| ()),
        _ => None,
    }
}

/// GeneralNames, at least one, each with its kind. The kinds that do not occur are not read.
fn general_names(content: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let names = all(content)?;
    let readable = names.iter().all(|&(kind, mut value)| match kind {
        MAIL_NAME | DNS_NAME | 0x86 | 0x87 => true,
        OTHER_NAME => {
            object(&mut value).is_some()
                && only(value, 0xa0)
                    .and_then(all)
                    .is_some_and(|inner| matches!(inner[..], [(UTF8_STRING | 0x16 | SEQUENCE, _)]))
        }
        DIRECTORY_NAME => only(value, SEQUENCE)
            .and_then(Name::read)
            .is_some_and(|name| !name.odd),
        _ => false,
    });
    Some(names).filter(|names| readable && !names.is_empty())
}

fn element(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let digits = content.len().to_be_bytes();
    let digits = &digits[content.len().leading_zeros() as usize / 8..];
    if content.len() >= 0x80 {
        out.push(0x80 | digits.len() as u8);
    }
    // A length of 0 has no digits here.
    out.extend_from_slice(if digits.is_empty() { &[0] } else { digits });
    out.extend_from_slice(content);
    out
}

/// A name in the form in which OpenSSL compares and hashes names: every text as UTF-8 in lower
/// case, with single spaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Name {
    der: Vec<u8>,
    /// It has a value that is no text. OpenSSL takes it; here nothing is trusted by such a name.
    odd: bool,
}

impl Name {
    /// `content` is what the name's SEQUENCE holds.
    fn read(content: &[u8]) -> Option<Name> {
        let mut der = Vec::new();
        let mut odd = false;
        for (tag, part) in all(content)? {
            if tag != SET {
                return None;
            }
            let mut entries = Vec::new();
            for (tag, mut entry) in all(part)? {
                let kind = object(&mut entry)?;
                let (text, value) = next(&mut entry)?;
                if tag != SEQUENCE || !entry.is_empty() {
                    return None;
                }
                let value = match text {
                    // NumericString: compared as it is.
                    0x12 => element(text, value),
                    SEQUENCE => {
                        odd = true;
                        element(text, value)
                    }
                    BIT_STRING => {
                        first_bits(&element(text, value))?;
                        odd = true;
                        element(text, value)
                    }
                    _ => element(UTF8_STRING, plain(&utf8(text, value)?).as_bytes()),
                };
                entries.push(element(SEQUENCE, &[element(OID, kind), value].concat()));
            }
            // A part without entries is no part.
            if entries.is_empty() {
                continue;
            }
            entries.sort();
            der.extend(element(SET, &entries.concat()));
        }
        Some(Name { der, odd })
    }

    pub fn is_empty(&self) -> bool {
        self.der.is_empty()
    }

    /// Whether it may hold an address for mail.
    pub fn has_mail(&self) -> bool {
        self.der.windows(EMAIL.len()).any(|part| part == EMAIL)
    }

    /// The name of its file in a directory of certificates, without the number.
    pub fn file_name(&self) -> String {
        let hash = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, &self.der);
        let start = hash.as_ref().iter().take(4).rev();
        start.map(|byte| format!("{byte:02x}")).collect()
    }
}

fn utf8(tag: u8, value: &[u8]) -> Option<String> {
    let wide = |size: usize| {
        let chunks = value.chunks(size);
        let code = |chunk: &[u8]| {
            chunk
                .iter()
                .fold(0, |sum, byte| sum << 8 | u32::from(*byte))
        };
        let whole = value.len().is_multiple_of(size);
        chunks
            .map(|chunk| char::from_u32(code(chunk)).filter(|_| whole))
            .collect()
    };
    match tag {
        UTF8_STRING => String::from_utf8(value.to_vec()).ok(),
        // PrintableString, T61String, IA5String
        0x13 | 0x14 | 0x16 => Some(value.iter().copied().map(char::from).collect()),
        // UniversalString, BMPString
        0x1c => wide(4),
        0x1e => wide(2),
        _ => None,
    }
}

fn plain(text: &str) -> String {
    let space = |c: char| matches!(c, ' ' | '\t'..='\r');
    let words: Vec<_> = text.split(space).filter(|word| !word.is_empty()).collect();
    words.join(" ").to_ascii_lowercase()
}

/// `subjectAltName`, as far as it counts here.
#[derive(Debug, Clone)]
pub(super) struct Alternatives<'a> {
    pub critical: bool,
    pub dns: Vec<&'a [u8]>,
    /// There is a name of a kind of its own, which may be one for mail.
    pub other: bool,
}

/// The kinds of names that `nameConstraints` limits.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Limits {
    pub mail: bool,
    pub dns: bool,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct BasicConstraints {
    pub authority: bool,
    pub path_length: Option<usize>,
    pub critical: bool,
}

/// `authorityKeyIdentifier`: which certificate of its issuer signed this one.
#[derive(Debug, Clone, Default)]
struct Authority<'a> {
    key_id: Option<&'a [u8]>,
    issuer: Option<Name>,
    serial: Option<&'a [u8]>,
}

#[derive(Debug, Clone)]
pub(super) struct Certificate<'a> {
    pub der: &'a [u8],
    /// 1, 2 or 3.
    pub version: u8,
    serial: &'a [u8],
    pub issuer: Name,
    pub subject: Name,
    /// In seconds since 1970.
    not_before: i64,
    pub not_after: i64,
    /// Both places that name the signature's algorithm say the same.
    pub algorithms_agree: bool,
    pub has_extensions: bool,
    pub basic_constraints: Option<BasicConstraints>,
    pub key_usage: Option<u8>,
    /// Whether the extended key usage, if there is one, names TLS servers.
    pub for_servers: Option<bool>,
    /// Netscape's certificate type, as its bits.
    pub netscape: Option<u8>,
    pub key_id: Option<&'a [u8]>,
    authority: Authority<'a>,
    pub alternatives: Option<Alternatives<'a>>,
    pub limits: Limits,
    /// A critical extension that nothing here or in OpenSSL understands.
    pub unknown_critical: bool,
    pub unreadable: bool,
}

/// Whether a certificate can be used at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Period {
    Early,
    Now,
    Over,
}

impl<'a> Certificate<'a> {
    pub fn read(der: &'a [u8]) -> Option<Certificate<'a>> {
        let mut outer = only(der, SEQUENCE)?;
        let mut body = take(&mut outer, SEQUENCE)?;
        let algorithm = take(&mut outer, SEQUENCE)?;
        first_bits(outer)?;
        algorithm_id(algorithm)?;

        let version = match take(&mut body, 0xa0) {
            None => 1,
            Some(version) => match only(version, INTEGER)? {
                [number @ 0..=2] => number + 1,
                _ => return None,
            },
        };
        let serial = shortest(take(&mut body, INTEGER)?)?;
        let inner_algorithm = take(&mut body, SEQUENCE)?;
        algorithm_id(inner_algorithm)?;
        let issuer = Name::read(take(&mut body, SEQUENCE)?)?;
        let mut validity = take(&mut body, SEQUENCE)?;
        let (not_before, not_after) = (next(&mut validity)?, next(&mut validity)?);
        let subject = Name::read(take(&mut body, SEQUENCE)?)?;
        let mut key = take(&mut body, SEQUENCE)?;
        algorithm_id(take(&mut key, SEQUENCE)?)?;
        first_bits(key)?;
        // The unique identifiers of the issuer and the subject.
        for tag in [0x81, 0x82] {
            take(&mut body, tag);
        }
        let extensions = match take(&mut body, 0xa3) {
            None => Vec::new(),
            Some(list) => all(only(list, SEQUENCE)?)?,
        };
        if !body.is_empty() || !validity.is_empty() {
            return None;
        }
        let odd = issuer.odd || subject.odd;
        let mut out = Certificate {
            der,
            version,
            serial,
            issuer,
            subject,
            not_before: time(not_before)?,
            not_after: time(not_after)?,
            algorithms_agree: algorithm == inner_algorithm,
            has_extensions: !extensions.is_empty(),
            basic_constraints: None,
            key_usage: None,
            for_servers: None,
            netscape: None,
            key_id: None,
            authority: Authority::default(),
            alternatives: None,
            limits: Limits::default(),
            unknown_critical: false,
            unreadable: odd,
        };
        let mut seen = Vec::new();
        for (tag, mut extension) in extensions {
            let id = object(&mut extension)?;
            let critical = match take(&mut extension, BOOLEAN) {
                None => false,
                Some([value]) => *value != 0,
                Some(_) => return None,
            };
            let value = only(extension, OCTET_STRING).filter(|_| tag == SEQUENCE)?;
            match out.extend(id, critical, value) {
                Some(true) if seen.contains(&id) => out.unreadable = true,
                Some(true) => seen.push(id),
                Some(false) => out.unknown_critical |= critical,
                None => out.unreadable = true,
            }
        }
        Some(out)
    }

    /// Notes one extension: whether it is one that OpenSSL takes when it is critical; `None` if it
    /// cannot be read.
    fn extend(&mut self, id: &[u8], critical: bool, value: &'a [u8]) -> Option<bool> {
        match id {
            [0x55, 0x1d, 14] => {
                self.key_id = Some(only(value, OCTET_STRING)?);
                self.unknown_critical |= critical;
            }
            [0x55, 0x1d, 15] => self.key_usage = Some(first_bits(value).filter(|bits| *bits != 0)?),
            [0x55, 0x1d, 17] => {
                let names = general_names(only(value, SEQUENCE)?)?;
                let dns = names.iter().filter(|(kind, _)| *kind == DNS_NAME);
                self.alternatives = Some(Alternatives {
                    critical,
                    dns: dns.map(|(_, name)| *name).collect(),
                    other: names.iter().any(|(kind, _)| *kind == OTHER_NAME),
                });
            }
            [0x55, 0x1d, 19] => {
                let mut value = only(value, SEQUENCE)?;
                let authority = match take(&mut value, BOOLEAN) {
                    None => false,
                    Some([value]) => *value != 0,
                    Some(_) => return None,
                };
                let path_length = match value {
                    [] => None,
                    _ => Some(count(only(value, INTEGER)?)?),
                };
                self.basic_constraints = Some(BasicConstraints {
                    authority,
                    path_length,
                    critical,
                });
            }
            [0x55, 0x1d, 30] => {
                for (tag, trees) in all(only(value, SEQUENCE)?)? {
                    for (inner, tree) in all(trees)? {
                        let &[(kind, _)] = &general_names(tree)?[..] else {
                            return None;
                        };
                        if !matches!((tag, inner), (0xa0 | 0xa1, SEQUENCE)) {
                            return None;
                        }
                        self.limits.mail |= kind == MAIL_NAME;
                        self.limits.dns |= kind == DNS_NAME;
                    }
                }
            }
            // Distribution points: each is a list of names, and can name an authority.
            [0x55, 0x1d, 31] => {
                for (tag, mut point) in all(only(value, SEQUENCE)?)? {
                    let names = take(&mut point, 0xa0);
                    let issuer = take(&mut point, 0xa2);
                    let known = tag == SEQUENCE && point.is_empty();
                    if !known || names.or(issuer).is_none() {
                        return None;
                    }
                    if let Some(names) = names {
                        general_names(only(names, 0xa0)?)?;
                    }
                    if let Some(issuer) = issuer {
                        general_names(issuer)?;
                    }
                }
            }
            [0x55, 0x1d, 35] => {
                let mut value = only(value, SEQUENCE)?;
                self.authority.key_id = take(&mut value, 0x80);
                if let Some(names) = take(&mut value, 0xa1) {
                    let names = general_names(names)?;
                    let directory = names.iter().find(|(kind, _)| *kind == DIRECTORY_NAME);
                    self.authority.issuer = match directory {
                        None => None,
                        Some((_, name)) => Some(Name::read(only(name, SEQUENCE)?)?),
                    };
                }
                self.authority.serial = take(&mut value, 0x82);
                if !value.is_empty() || self.authority.serial.is_some_and(|n| shortest(n).is_none())
                {
                    return None;
                }
                self.unknown_critical |= critical;
            }
            [0x55, 0x1d, 37] => {
                let mut uses = only(value, SEQUENCE)?;
                self.for_servers = Some(false);
                while !uses.is_empty() {
                    if object(&mut uses)? == SERVER_AUTH {
                        self.for_servers = Some(true);
                    }
                }
            }
            // Netscape's certificate type, 2.16.840.1.113730.1.1
            [0x60, 0x86, 0x48, 1, 0x86, 0xf8, 0x42, 1, 1] => {
                self.netscape = Some(first_bits(value)?);
            }
            // What only certificates for network addresses (RFC 3779) and for proxies have.
            [0x2b, 6, 1, 5, 5, 7, 1, 7 | 8 | 14] => return None,
            // What concerns policies.
            [0x55, 0x1d, 32 | 33 | 36 | 54] => {}
            _ => return Some(false),
        }
        Some(true)
    }

    pub fn period(&self, now: i64) -> Period {
        if now < self.not_before {
            Period::Early
        } else if now < self.not_after {
            Period::Now
        } else {
            Period::Over
        }
    }

    pub fn is_authority(&self) -> bool {
        self.basic_constraints.is_some_and(|basic| basic.authority)
    }

    pub fn is_self_signed(&self) -> bool {
        self.names(self)
    }

    /// Whether this certificate names `issuer` as the one that signed it.
    pub fn names(&self, issuer: &Certificate) -> bool {
        let same = |named: Option<&[u8]>, has| named.is_none_or(|named| named == has);
        self.issuer == issuer.subject
            && issuer
                .key_id
                .is_none_or(|has| same(self.authority.key_id, has))
            && same(self.authority.serial, issuer.serial)
            && self
                .authority
                .issuer
                .as_ref()
                .is_none_or(|named| *named == issuer.issuer)
    }

    pub fn names_issuers_key(&self) -> bool {
        self.authority.key_id.is_some()
    }
}

/// The first eight bits of a BIT STRING; those that are not there are 0.
fn first_bits(value: &[u8]) -> Option<u8> {
    let (unused, bits) = only(value, BIT_STRING)?.split_first()?;
    match (unused, bits) {
        (0, []) => Some(0),
        (0..=7, [only]) => Some(only & (0xff << unused)),
        (0..=7, [first, ..]) => Some(*first),
        _ => None,
    }
}

/// An INTEGER that is not negative.
fn count(digits: &[u8]) -> Option<usize> {
    if shortest(digits)?[0] & 0x80 != 0 {
        return None;
    }
    Some(digits.iter().fold(0_usize, |sum, digit| {
        sum.saturating_mul(256).saturating_add(usize::from(*digit))
    }))
}

/// A UTCTime or a GeneralizedTime, in the one form that certificates may use.
fn time((tag, text): (u8, &[u8])) -> Option<i64> {
    let digits = text.strip_suffix(b"Z")?;
    let (year, rest) = match tag {
        0x17 => digits.split_at_checked(2)?,
        0x18 => digits.split_at_checked(4)?,
        _ => return None,
    };
    if rest.len() != 10 || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let number = |digits: &[u8]| {
        digits
            .iter()
            .fold(0, |sum, digit| sum * 10 + i64::from(digit - b'0'))
    };
    let year = match (tag, number(year)) {
        (0x17, year @ 0..50) => 2000 + year,
        (0x17, year) => 1900 + year,
        (_, year) => year,
    };
    let mut parts = rest.chunks(2).map(number);
    let mut part = || parts.next().unwrap_or_default();
    let (month, day, hour, minute, second) = (part(), part(), part(), part(), part());
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let february = if leap { 29 } else { 28 };
    let months = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let month = usize::try_from(month - 1).ok()?;
    if !(1..=*months.get(month)?).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // Days before the year, counted from 1 January of the year 0.
    let before = |year: i64| year * 365 + (year + 3) / 4 - (year + 99) / 100 + (year + 399) / 400;
    let days = before(year) - before(1970) + months[..month].iter().sum::<i64>() + day - 1;
    Some(((days * 24 + hour) * 60 + minute) * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read_strictly() {
        for (tag, text, want) in [
            (0x17, "700101000000Z", Some(0)),
            (0x17, "991231235959Z", Some(946_684_799)),
            (0x17, "000229000000Z", Some(951_782_400)),
            (0x17, "491231235959Z", Some(2_524_607_999)),
            (0x17, "500101000000Z", Some(-631_152_000)),
            (0x18, "19000301000000Z", Some(-2_203_891_200)),
            (0x18, "20260101000000Z", Some(1_767_225_600)),
            (0x18, "99991231235959Z", Some(253_402_300_799)),
            (0x18, "00000101000000Z", Some(-62_167_219_200)),
            (0x18, "19000229000000Z", None),
            (0x17, "701301000000Z", None),
            (0x17, "700001000000Z", None),
            (0x17, "700100000000Z", None),
            (0x17, "700101240000Z", None),
            (0x17, "700101006000Z", None),
            (0x17, "700101000060Z", None),
            (0x17, "7001010000Z", None),
            (0x17, "700101000000+0000", None),
            (0x17, "700101000000", None),
            (0x17, "7001010000é0Z", None),
            (0x18, "700101000000Z", None),
            (0x16, "700101000000Z", None),
            (0x18, "Z", None),
        ] {
            assert_eq!(time((tag, text.as_bytes())), want, "{text}");
        }
    }

    #[test]
    fn elements_are_read_strictly() {
        let long = [&[4, 0x81, 0x80][..], &[7; 0x80]].concat();
        assert_eq!(only(&long, OCTET_STRING), Some(&[7; 0x80][..]));
        assert_eq!(element(OCTET_STRING, &[7; 0x80]), long);
        assert_eq!(element(OCTET_STRING, &[7; 0x100])[..4], [4, 0x82, 1, 0]);
        assert_eq!(element(OCTET_STRING, &[]), [4, 0]);
        assert_eq!(only(&[4, 0], OCTET_STRING), Some(&[][..]));
        for bad in [
            &[][..],
            &[4],
            &[4, 1],
            &[4, 0, 0],
            &[4, 0x80, 0, 0],
            &[4, 0x81, 1, 7],
            &[4, 0x82, 0, 0x80],
            &[4, 0x84, 0xff, 0xff, 0xff, 0xff],
            &[4, 0x85, 1, 0, 0, 0, 0],
            &[4, 0xff],
            &[0x1f, 1, 7],
        ] {
            assert_eq!(only(bad, OCTET_STRING), None, "{bad:?}");
        }
    }

    #[test]
    fn numbers_and_bits_are_read_strictly() {
        assert_eq!(count(&[0]), Some(0));
        assert_eq!(count(&[0, 0xff]), Some(255));
        assert_eq!(count(&[0x7f; 40]), Some(usize::MAX));
        assert_eq!(count(&[0xff]), None);
        assert_eq!(count(&[]), None);
        assert_eq!(count(&[0, 5]), None);
        for good in [&[0][..], &[0x80, 1], &[0, 0x80], &[0xff], &[0xff, 0x7f]] {
            assert_eq!(shortest(good), Some(good));
        }
        for bad in [&[][..], &[0, 0], &[0, 0x7f], &[0xff, 0x80]] {
            assert_eq!(shortest(bad), None, "{bad:?}");
        }
        assert_eq!(object(&mut &[6, 2, 0x81, 0][..]), Some(&[0x81, 0][..]));
        for bad in [
            &[6, 0][..],
            &[6, 1, 0x80],
            &[6, 2, 0x80, 1],
            &[6, 3, 1, 0x80, 1],
        ] {
            assert_eq!(object(&mut &bad[..]), None, "{bad:?}");
        }
        assert_eq!(first_bits(&[3, 2, 1, 0xff]), Some(0xfe));
        assert_eq!(first_bits(&[3, 3, 7, 6, 0x80]), Some(6));
        assert_eq!(first_bits(&[3, 1, 0]), Some(0));
        for bad in [&[3, 0][..], &[3, 1, 1], &[3, 2, 8, 0], &[4, 2, 0, 0]] {
            assert_eq!(first_bits(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn names_are_compared_as_texts() {
        let name = |tag, text: &[u8]| {
            let entry = [element(OID, &[0x55, 4, 3]), element(tag, text)].concat();
            Name::read(&element(SET, &element(SEQUENCE, &entry)))
        };
        let want = name(UTF8_STRING, "a b é".as_bytes());
        assert!(want.is_some());
        for (tag, text) in [
            (UTF8_STRING, " A \t B é ".as_bytes()),
            (0x14, b"a b \xe9"),
            (0x1e, b"\0A\0 \0b\0 \0\xe9"),
            (0x1c, b"\0\0\0a\0\0\0 \0\0\0b\0\0\0 \0\0\0\xe9"),
        ] {
            assert_eq!(name(tag, text), want);
        }
        assert_ne!(name(UTF8_STRING, "ab é".as_bytes()), want);
        assert_ne!(name(0x12, "a b é".as_bytes()), want);
        assert_eq!(name(OCTET_STRING, b"a b"), None);
        assert_eq!(name(UTF8_STRING, b"\xff"), None);
        assert_eq!(name(0x1e, b"\0a\0"), None);
        assert_eq!(name(0x1e, b"\xd8\0"), None);
        for (tag, value) in [(BIT_STRING, &b"\0a"[..]), (SEQUENCE, b"a")] {
            assert!(name(tag, value).is_some_and(|name| name.odd && Some(name) != want));
        }
        assert_eq!(name(BIT_STRING, b"\x08a"), None);
        let empty = Name {
            der: Vec::new(),
            odd: false,
        };
        assert_eq!(Name::read(b""), Some(empty.clone()));
        assert_eq!(Name::read(&[SET, 0]), Some(empty));
        assert_eq!(Name::read(b"\x30\0"), None);
    }

    /// A server with OpenSSL cannot send these, so the table of answers does not have them.
    #[test]
    fn a_serial_number_is_read_strictly() {
        use rustls::pki_types::{pem::PemObject, CertificateDer};
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/tls/server.pem");
        let der = CertificateDer::from_pem_file(file).unwrap();
        let mut outer = only(&der, SEQUENCE).unwrap();
        let body = all(take(&mut outer, SEQUENCE).unwrap()).unwrap();
        let with_serial = |serial: &[u8]| {
            let parts = body.iter().enumerate();
            let parts =
                parts.map(|(at, (tag, part))| element(*tag, if at == 1 { serial } else { part }));
            let body = element(SEQUENCE, &parts.collect::<Vec<_>>().concat());
            element(SEQUENCE, &[&body, outer].concat())
        };
        assert_eq!(with_serial(body[1].1), der.to_vec());
        assert!(Certificate::read(&with_serial(&[0x80, 1])).is_some());
        for bad in [&[][..], &[0, 1], &[0xff, 0x80]] {
            assert!(Certificate::read(&with_serial(bad)).is_none());
        }
        // After the body come the algorithm and the signature, and nothing else.
        let start = der.len() - outer.len();
        let mut signature = outer;
        next(&mut signature).unwrap();
        for bad in [
            &der[start..der.len() - signature.len()],
            &[outer, &[OCTET_STRING, 0]].concat(),
        ] {
            let body = &der[4..start];
            let bad = element(SEQUENCE, &[body, bad].concat());
            assert!(Certificate::read(&bad).is_none());
        }
    }

    /// As in OpenSSL: the first second belongs to it, the last one no more.
    #[test]
    fn a_certificate_counts_from_its_first_second_to_its_last() {
        use rustls::pki_types::{pem::PemObject, CertificateDer};
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/tls/server.pem");
        let der = CertificateDer::from_pem_file(file).unwrap();
        let cert = Certificate::read(&der).unwrap();
        // 1 January 2000 and 31 December 2999, 23:59:59
        let (first, last) = (946_684_800, 32_503_679_999);
        for (now, period) in [
            (first - 1, Period::Early),
            (first, Period::Now),
            (last - 1, Period::Now),
            (last, Period::Over),
        ] {
            assert_eq!(cert.period(now), period, "{now}");
        }
    }

    /// Every cut and every changed byte of a certificate is read or refused, without a panic.
    #[test]
    fn no_input_panics() {
        use rustls::pki_types::{pem::PemObject, CertificateDer};
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/tls/server.pem");
        let der = CertificateDer::from_pem_file(file).unwrap();
        assert!(Certificate::read(&der).is_some_and(|cert| !cert.unreadable));
        for end in 0..der.len() {
            assert!(Certificate::read(&der[..end]).is_none());
        }
        let mut changed = der.to_vec();
        for at in 0..changed.len() {
            let was = changed[at];
            for value in 0..=255 {
                changed[at] = value;
                if let Some(cert) = Certificate::read(&changed) {
                    let _ = (
                        cert.is_self_signed(),
                        cert.period(0),
                        cert.subject.file_name(),
                    );
                }
            }
            changed[at] = was;
        }
    }
}

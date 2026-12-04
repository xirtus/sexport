// SPDX-License-Identifier: GPL-3.0-only
//! What Sexport asks the platform to send: a [`Request`] (GET or PUT, a body, a
//! secret the platform fills in from the system keychain), and base64, which GitHub's
//! API and HTTP Basic sign-ins use.
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method { Get, Put }

impl Method {
    pub fn word(self) -> &'static str { match self { Method::Get => "GET", Method::Put => "PUT" } }
}

/// How a keychain value goes in its header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// As it is (`apikey: VALUE`).
    Plain,
    /// `Bearer VALUE` (GitHub tokens).
    Bearer,
    /// `Basic base64(VALUE)`, the value being `user:password` (WebDAV).
    Basic,
    /// Not a header: `&HEADER=VALUE` added to the address's query (Steam's `key=`).
    Query,
}

/// A secret a request needs, which the platform fills in from the keychain (Leeloo
/// Multipass on SexOS). Sexport never sees the value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Secret {
    /// The keychain item, by the site it is for.
    pub item: String,
    /// The request header it goes in (for [`Form::Query`], the query's name).
    pub header: &'static str,
    pub form: Form,
}

/// One exchange.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: Method,
    pub url: String,
    /// A JSON API: GitHub's headers go with it.
    pub api: bool,
    /// The body of a PUT, sent as `kind`.
    pub body: Vec<u8>,
    pub kind: &'static str,
    /// At most this many reply body bytes.
    pub max: usize,
    pub secret: Option<Secret>,
}

impl Request {
    pub fn get(url: &str, api: bool, max: usize) -> Request {
        Request { method: Method::Get, url: url.into(), api, body: Vec::new(), kind: "", max, secret: None }
    }
    pub fn put(url: &str, api: bool, body: Vec<u8>, kind: &'static str, max: usize) -> Request {
        Request { method: Method::Put, url: url.into(), api, body, kind, max, secret: None }
    }
    pub fn with(mut self, secret: Option<Secret>) -> Request { self.secret = secret; self }
}

/// Percent-encodes one piece of a path (keeps letters, digits, `.-_~`).
pub fn piece(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'~') { (b as char).into() } else { alloc::format!("%{b:02X}") }).collect()
}

/// Percent-encodes a path piece by piece, keeping its `/`.
pub fn path(s: &str) -> String { s.split('/').filter(|p| !p.is_empty()).map(piece).collect::<Vec<_>>().join("/") }

/// The host of an `https://` address (no port, no sign-in), lower case.
pub fn host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let auth = rest.split(['/', '?', '#']).next()?;
    let h = auth.rsplit('@').next()?.split(':').next()?;
    (!h.is_empty()).then(|| h.to_ascii_lowercase())
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() { out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char); } else { out.push('='); }
        }
    }
    out
}

/// Decodes base64, skipping white space (GitHub breaks its lines). None if damaged.
pub fn unbase64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    let mut ended = false;
    for b in text.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => { ended = true; continue; }
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        if ended { return None; }
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 { bits -= 8; out.push((acc >> bits) as u8); acc &= (1 << bits) - 1; }
    }
    Some(out)
}

/// A JSON string with what it holds escaped.
pub fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&alloc::format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_both_ways() {
        for (raw, b) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("user:pass", "dXNlcjpwYXNz")] {
            assert_eq!(base64(raw.as_bytes()), b);
            assert_eq!(unbase64(b).unwrap(), raw.as_bytes());
        }
        assert_eq!(unbase64("Zm9v\nYmFy\n").unwrap(), b"foobar");
        assert!(unbase64("Zm9v!").is_none());
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(unbase64(&base64(&all)).unwrap(), all);
    }

    #[test]
    fn paths_hosts_and_json() {
        assert_eq!(path("/saves/my game/a+b.zip"), "saves/my%20game/a%2Bb.zip");
        assert_eq!(host("https://me@Cloud.Example.org:8443/remote.php/dav").as_deref(), Some("cloud.example.org"));
        assert_eq!(host("http://x.org"), None);
        assert_eq!(json_str("a\"b\\\n"), "\"a\\\"b\\\\\\u000a\"");
    }
}

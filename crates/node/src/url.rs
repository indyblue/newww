//! WHATWG URL parsing (<https://url.spec.whatwg.org/>), without the full IDNA tables: host
//! names are lowercased and Punycode-encoded, but not normalized or validated.

use crate::util::string_arg;
use nw_js::{Args, Context, JsResult, Object, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Path {
    /// `mailto:x`, `data:...`
    Opaque(String),
    List(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    pub username: String,
    pub password: String,
    /// Serialized host; empty for `file:///x`.
    pub host: Option<String>,
    pub port: Option<u16>,
    pub path: Path,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

fn default_port(scheme: &str) -> Option<u16> {
    Some(match scheme {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        "ftp" => 21,
        _ => return None,
    })
}
fn is_special(scheme: &str) -> bool {
    scheme == "file" || default_port(scheme).is_some()
}

// ---------------------------------------------------------------- percent encoding

fn in_control(b: u8) -> bool {
    !(0x20..=0x7E).contains(&b)
}
fn in_fragment(b: u8) -> bool {
    in_control(b) || b" \"<>`".contains(&b)
}
fn in_query(b: u8) -> bool {
    in_control(b) || b" \"#<>".contains(&b)
}
fn in_special_query(b: u8) -> bool {
    in_query(b) || b == b'\''
}
fn in_path(b: u8) -> bool {
    in_query(b) || b"?^`{}".contains(&b)
}
fn in_userinfo(b: u8) -> bool {
    in_path(b) || b"/:;=@[\\]|".contains(&b)
}

pub fn percent_encode(out: &mut String, s: &str, set: fn(u8) -> bool) {
    for &b in s.as_bytes() {
        if set(b) {
            out.push_str(&format!("%{b:02X}"));
        } else {
            out.push(b as char);
        }
    }
}
pub fn percent_decode(s: &[u8]) -> Vec<u8> {
    let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%'
            && let (Some(a), Some(b)) = (hex(s.get(i + 1)), hex(s.get(i + 2)))
        {
            out.push((a * 16 + b) as u8);
            i += 3;
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------- hosts

fn punycode(label: &str) -> Option<String> {
    let input: Vec<u32> = label.chars().map(|c| c as u32).collect();
    let mut out: String = label.chars().filter(char::is_ascii).collect();
    let basic = out.len() as u32;
    if basic > 0 {
        out.push('-');
    }
    let (mut n, mut delta, mut bias, mut done) = (128u32, 0u32, 72u32, basic);
    while (done as usize) < input.len() {
        let m = *input.iter().filter(|c| **c >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(done + 1)?)?;
        n = m;
        for &c in &input {
            if c < n {
                delta += 1;
            }
            if c == n {
                let mut q = delta;
                let mut k = 36;
                loop {
                    let t = if k <= bias { 1 } else { (k - bias).min(26) };
                    let digit = if q < t { q } else { t + (q - t) % (36 - t) };
                    out.push(if digit < 26 { (b'a' + digit as u8) as char } else { (b'0' + digit as u8 - 26) as char });
                    if q < t {
                        break;
                    }
                    q = (q - t) / (36 - t);
                    k += 36;
                }
                delta = if done == basic { delta / 700 } else { delta / 2 };
                delta += delta / (done + 1);
                let mut k = 0;
                while delta > 455 {
                    delta /= 35;
                    k += 36;
                }
                bias = k + 36 * delta / (delta + 38);
                delta = 0;
                done += 1;
            }
        }
        delta += 1;
        n += 1;
    }
    Some(out)
}

/// Lowercase ASCII form of a domain name.
pub fn domain_to_ascii(d: &str) -> Option<String> {
    let d = d.to_lowercase().replace(['\u{3002}', '\u{FF0E}', '\u{FF61}'], ".").replace('\u{AD}', "");
    let mut out = Vec::new();
    for label in d.split('.') {
        out.push(if label.is_ascii() { label.to_string() } else { format!("xn--{}", punycode(label)?) });
    }
    Some(out.join("."))
}

fn parse_ipv4_number(s: &str) -> Option<u64> {
    let (digits, radix) = match s.as_bytes() {
        [] => return None,
        [b'0', b'x' | b'X', ..] => (&s[2..], 16),
        [b'0', _, ..] => (&s[1..], 8),
        _ => (s, 10),
    };
    if digits.is_empty() {
        return Some(0);
    }
    if !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    Some(u64::from_str_radix(digits, radix).unwrap_or(u64::MAX))
}
/// None when the host is not an IPv4 address; `Some(None)` when it is a malformed one.
fn parse_ipv4(host: &str) -> Option<Option<String>> {
    let mut parts: Vec<&str> = host.split('.').collect();
    if parts.len() > 1 && parts.last() == Some(&"") {
        parts.pop();
    }
    let last = parts.last()?;
    let numeric = !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit());
    if !numeric && !(last.len() > 1 && parse_ipv4_number(last).is_some()) {
        return None;
    }
    let nums: Option<Vec<u64>> = parts.iter().map(|p| parse_ipv4_number(p)).collect();
    let Some(nums) = nums.filter(|n| n.len() <= 4) else { return Some(None) };
    let (last, init) = nums.split_last()?;
    if init.iter().any(|n| *n > 255) || *last >= 256u64.pow(5 - nums.len() as u32) {
        return Some(None);
    }
    let ip = init.iter().enumerate().fold(*last, |ip, (i, n)| ip + n * 256u64.pow(3 - i as u32));
    Some(Some(std::net::Ipv4Addr::from(ip as u32).to_string()))
}
fn serialize_ipv6(ip: std::net::Ipv6Addr) -> String {
    let s = ip.segments();
    // The first longest run of at least two zeros becomes "::".
    let (mut best, mut len) = (0, 1);
    let mut i = 0;
    while i < 8 {
        let run = s[i..].iter().take_while(|x| **x == 0).count();
        if run > len {
            (best, len) = (i, run);
        }
        i += run.max(1);
    }
    let hex = |s: &[u16]| s.iter().map(|x| format!("{x:x}")).collect::<Vec<_>>().join(":");
    if len < 2 { hex(&s) } else { format!("{}::{}", hex(&s[..best]), hex(&s[best + len..])) }
}
fn parse_host(s: &str, special: bool) -> Option<String> {
    if let Some(v6) = s.strip_prefix('[') {
        let ip: std::net::Ipv6Addr = v6.strip_suffix(']')?.parse().ok()?;
        return Some(format!("[{}]", serialize_ipv6(ip)));
    }
    let forbidden = |c: char| "\0\t\n\r #/:<>?@[\\]^|".contains(c);
    if !special {
        if s.contains(forbidden) {
            return None;
        }
        let mut out = String::new();
        percent_encode(&mut out, s, in_control);
        return Some(out);
    }
    let domain = String::from_utf8_lossy(&percent_decode(s.as_bytes())).into_owned();
    let ascii = domain_to_ascii(&domain)?;
    if ascii.is_empty() || ascii.contains(|c: char| forbidden(c) || c.is_ascii_control() || c == '%') {
        return None;
    }
    parse_ipv4(&ascii).unwrap_or(Some(ascii))
}

// ---------------------------------------------------------------- the parser

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum St {
    SchemeStart,
    Scheme,
    NoScheme,
    SpecialRelativeOrAuthority,
    PathOrAuthority,
    Relative,
    RelativeSlash,
    SpecialAuthoritySlashes,
    SpecialAuthorityIgnoreSlashes,
    Authority,
    Host,
    Hostname,
    Port,
    File,
    FileSlash,
    FileHost,
    PathStart,
    Path,
    OpaquePath,
    Query,
    Fragment,
}

fn is_windows_letter(s: &str) -> bool {
    matches!(s.as_bytes(), [a, b':' | b'|'] if a.is_ascii_alphabetic())
}
fn starts_with_windows_letter(s: &[char]) -> bool {
    s.len() >= 2
        && s[0].is_ascii_alphabetic()
        && matches!(s[1], ':' | '|')
        && (s.len() == 2 || matches!(s[2], '/' | '\\' | '?' | '#'))
}
fn single_dot(s: &str) -> bool {
    s == "." || s.eq_ignore_ascii_case("%2e")
}
fn double_dot(s: &str) -> bool {
    matches!(s.to_ascii_lowercase().as_str(), ".." | ".%2e" | "%2e." | "%2e%2e")
}

impl Url {
    fn empty() -> Url {
        Url {
            scheme: String::new(),
            username: String::new(),
            password: String::new(),
            host: None,
            port: None,
            path: Path::List(Vec::new()),
            query: None,
            fragment: None,
        }
    }
    pub fn is_special(&self) -> bool {
        is_special(&self.scheme)
    }
    fn segments(&mut self) -> &mut Vec<String> {
        if let Path::Opaque(_) = self.path {
            self.path = Path::List(Vec::new());
        }
        match &mut self.path {
            Path::List(l) => l,
            Path::Opaque(_) => unreachable!(),
        }
    }
    fn shorten(&mut self) {
        let file = self.scheme == "file";
        let l = self.segments();
        let drive = file && l.len() == 1 && l[0].len() == 2 && is_windows_letter(&l[0]) && l[0].ends_with(':');
        if !drive {
            l.pop();
        }
    }

    pub fn parse(input: &str, base: Option<&Url>) -> Option<Url> {
        let input = input.trim_matches(|c: char| c <= ' ');
        let mut u = Url::empty();
        u.run(input, base, None).then_some(u)
    }

    /// The basic URL parser; `over` starts in a given state for the setters. False on failure.
    fn run(&mut self, input: &str, base: Option<&Url>, over: Option<St>) -> bool {
        let chars: Vec<char> = input.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
        let mut st = over.unwrap_or(St::SchemeStart);
        let mut buf = String::new();
        let (mut at_seen, mut in_brackets, mut password_seen) = (false, false, false);
        let mut p = 0usize;
        loop {
            let c = chars.get(p).copied();
            let rest = |n: usize| chars.get(p + n).copied();
            match st {
                St::SchemeStart => match c {
                    Some(ch) if ch.is_ascii_alphabetic() => {
                        buf.push(ch.to_ascii_lowercase());
                        st = St::Scheme;
                    }
                    _ if over.is_none() => {
                        st = St::NoScheme;
                        continue;
                    }
                    _ => return false,
                },
                St::Scheme => match c {
                    Some(ch) if ch.is_ascii_alphanumeric() || "+-.".contains(ch) => buf.push(ch.to_ascii_lowercase()),
                    Some(':') => {
                        if over.is_some() {
                            if is_special(&self.scheme) != is_special(&buf)
                                || (buf == "file" && (!self.username.is_empty() || !self.password.is_empty() || self.port.is_some()))
                                || (self.scheme == "file" && self.host.as_deref().unwrap_or("").is_empty())
                            {
                                return true;
                            }
                            self.scheme = std::mem::take(&mut buf);
                            if self.port == default_port(&self.scheme) {
                                self.port = None;
                            }
                            return true;
                        }
                        self.scheme = std::mem::take(&mut buf);
                        if self.scheme == "file" {
                            st = St::File;
                        } else if self.is_special() && base.is_some_and(|b| b.scheme == self.scheme) {
                            st = St::SpecialRelativeOrAuthority;
                        } else if self.is_special() {
                            st = St::SpecialAuthoritySlashes;
                        } else if rest(1) == Some('/') {
                            st = St::PathOrAuthority;
                            p += 1;
                        } else {
                            self.path = Path::Opaque(String::new());
                            st = St::OpaquePath;
                        }
                    }
                    _ if over.is_none() => {
                        buf.clear();
                        st = St::NoScheme;
                        p = 0;
                        continue;
                    }
                    _ => return false,
                },
                St::NoScheme => {
                    let Some(b) = base else { return false };
                    if let Path::Opaque(_) = b.path {
                        if c != Some('#') {
                            return false;
                        }
                        *self = Url { fragment: Some(String::new()), ..b.clone() };
                        st = St::Fragment;
                    } else {
                        st = if b.scheme == "file" { St::File } else { St::Relative };
                        self.scheme = b.scheme.clone();
                        continue;
                    }
                }
                St::SpecialRelativeOrAuthority => {
                    if c == Some('/') && rest(1) == Some('/') {
                        st = St::SpecialAuthorityIgnoreSlashes;
                        p += 1;
                    } else {
                        st = St::Relative;
                        continue;
                    }
                }
                St::PathOrAuthority => {
                    if c == Some('/') {
                        st = St::Authority;
                    } else {
                        st = St::Path;
                        continue;
                    }
                }
                St::Relative => {
                    let Some(b) = base else { return false };
                    self.scheme = b.scheme.clone();
                    if c == Some('/') || (self.is_special() && c == Some('\\')) {
                        st = St::RelativeSlash;
                    } else {
                        *self = Url { fragment: None, ..b.clone() };
                        match c {
                            Some('?') => {
                                self.query = Some(String::new());
                                st = St::Query;
                            }
                            Some('#') => {
                                self.fragment = Some(String::new());
                                st = St::Fragment;
                            }
                            Some(_) => {
                                self.query = None;
                                self.shorten();
                                st = St::Path;
                                continue;
                            }
                            None => {}
                        }
                    }
                }
                St::RelativeSlash => {
                    if self.is_special() && matches!(c, Some('/' | '\\')) {
                        st = St::SpecialAuthorityIgnoreSlashes;
                    } else if c == Some('/') {
                        st = St::Authority;
                    } else {
                        let Some(b) = base else { return false };
                        self.username = b.username.clone();
                        self.password = b.password.clone();
                        self.host = b.host.clone();
                        self.port = b.port;
                        st = St::Path;
                        continue;
                    }
                }
                St::SpecialAuthoritySlashes => {
                    st = St::SpecialAuthorityIgnoreSlashes;
                    if c == Some('/') && rest(1) == Some('/') {
                        p += 1;
                    } else {
                        continue;
                    }
                }
                St::SpecialAuthorityIgnoreSlashes => {
                    if !matches!(c, Some('/' | '\\')) {
                        st = St::Authority;
                        continue;
                    }
                }
                St::Authority => {
                    let end = matches!(c, None | Some('/' | '?' | '#')) || (self.is_special() && c == Some('\\'));
                    if c == Some('@') {
                        if at_seen {
                            buf.insert_str(0, "%40");
                        }
                        at_seen = true;
                        for ch in buf.chars() {
                            if ch == ':' && !password_seen {
                                password_seen = true;
                                continue;
                            }
                            let out = if password_seen { &mut self.password } else { &mut self.username };
                            percent_encode(out, ch.encode_utf8(&mut [0; 4]), in_userinfo);
                        }
                        buf.clear();
                    } else if end {
                        if at_seen && buf.is_empty() {
                            return false;
                        }
                        p -= buf.chars().count();
                        buf.clear();
                        st = St::Host;
                        continue;
                    } else if let Some(ch) = c {
                        buf.push(ch);
                    }
                }
                St::Host | St::Hostname => {
                    let end = matches!(c, None | Some('/' | '?' | '#')) || (self.is_special() && c == Some('\\'));
                    if over.is_some() && self.scheme == "file" {
                        st = St::FileHost;
                        continue;
                    } else if c == Some(':') && !in_brackets {
                        if buf.is_empty() || over == Some(St::Hostname) {
                            return false;
                        }
                        let Some(h) = parse_host(&buf, self.is_special()) else { return false };
                        self.host = Some(h);
                        buf.clear();
                        st = St::Port;
                    } else if end {
                        if self.is_special() && buf.is_empty() {
                            return false;
                        }
                        let credentials = !self.username.is_empty() || !self.password.is_empty();
                        if over.is_some() && buf.is_empty() && (credentials || self.port.is_some()) {
                            return false;
                        }
                        let Some(h) = parse_host(&buf, self.is_special()) else { return false };
                        self.host = Some(h);
                        buf.clear();
                        if over.is_some() {
                            return true;
                        }
                        st = St::PathStart;
                        continue;
                    } else if let Some(ch) = c {
                        match ch {
                            '[' => in_brackets = true,
                            ']' => in_brackets = false,
                            _ => {}
                        }
                        buf.push(ch);
                    }
                }
                St::Port => {
                    let end = matches!(c, None | Some('/' | '?' | '#')) || (self.is_special() && c == Some('\\'));
                    match c {
                        Some(ch) if ch.is_ascii_digit() => buf.push(ch),
                        _ if end || over.is_some() => {
                            if !buf.is_empty() {
                                let Ok(n) = buf.parse::<u16>() else { return false };
                                self.port = Some(n).filter(|n| default_port(&self.scheme) != Some(*n));
                                buf.clear();
                                if over.is_some() {
                                    return true;
                                }
                            }
                            if over.is_some() {
                                return false;
                            }
                            st = St::PathStart;
                            continue;
                        }
                        _ => return false,
                    }
                }
                St::File => {
                    self.scheme = "file".into();
                    self.host = Some(String::new());
                    match (c, base.filter(|b| b.scheme == "file")) {
                        (Some('/' | '\\'), _) => st = St::FileSlash,
                        (c, Some(b)) => {
                            *self = Url { fragment: None, ..b.clone() };
                            match c {
                                Some('?') => {
                                    self.query = Some(String::new());
                                    st = St::Query;
                                }
                                Some('#') => {
                                    self.fragment = Some(String::new());
                                    st = St::Fragment;
                                }
                                Some(_) => {
                                    self.query = None;
                                    if starts_with_windows_letter(&chars[p..]) {
                                        self.path = Path::List(Vec::new());
                                    } else {
                                        self.shorten();
                                    }
                                    st = St::Path;
                                    continue;
                                }
                                None => {}
                            }
                        }
                        _ => {
                            st = St::Path;
                            continue;
                        }
                    }
                }
                St::FileSlash => {
                    if matches!(c, Some('/' | '\\')) {
                        st = St::FileHost;
                    } else {
                        if let Some(b) = base.filter(|b| b.scheme == "file") {
                            self.host = b.host.clone();
                            if !starts_with_windows_letter(chars.get(p..).unwrap_or(&[]))
                                && let Path::List(l) = &b.path
                                && let Some(d) = l.first().filter(|d| is_windows_letter(d))
                            {
                                self.segments().push(d.clone());
                            }
                        }
                        st = St::Path;
                        continue;
                    }
                }
                St::FileHost => match c {
                    None | Some('/' | '\\' | '?' | '#') => {
                        if over.is_none() && is_windows_letter(&buf) {
                            st = St::Path;
                            continue;
                        }
                        let host = if buf.is_empty() { Some(String::new()) } else { parse_host(&buf, true) };
                        let Some(h) = host else { return false };
                        self.host = Some(if h == "localhost" { String::new() } else { h });
                        if over.is_some() {
                            return true;
                        }
                        buf.clear();
                        st = St::PathStart;
                        continue;
                    }
                    Some(ch) => buf.push(ch),
                },
                St::PathStart => {
                    if self.is_special() {
                        st = St::Path;
                        if !matches!(c, Some('/' | '\\')) {
                            continue;
                        }
                    } else if over.is_none() && c == Some('?') {
                        self.query = Some(String::new());
                        st = St::Query;
                    } else if over.is_none() && c == Some('#') {
                        self.fragment = Some(String::new());
                        st = St::Fragment;
                    } else if c.is_some() {
                        st = St::Path;
                        if c != Some('/') {
                            continue;
                        }
                    } else if over.is_some() && self.host.is_none() {
                        self.segments().push(String::new());
                    }
                }
                St::Path => {
                    let slash = c == Some('/') || (self.is_special() && c == Some('\\'));
                    if c.is_none() || slash || (over.is_none() && matches!(c, Some('?' | '#'))) {
                        if double_dot(&buf) {
                            self.shorten();
                            if !slash {
                                self.segments().push(String::new());
                            }
                        } else if single_dot(&buf) {
                            if !slash {
                                self.segments().push(String::new());
                            }
                        } else {
                            if self.scheme == "file" && self.segments().is_empty() && is_windows_letter(&buf) {
                                buf.replace_range(1..2, ":");
                            }
                            let seg = std::mem::take(&mut buf);
                            self.segments().push(seg);
                        }
                        buf.clear();
                        match c {
                            Some('?') if over.is_none() => {
                                self.query = Some(String::new());
                                st = St::Query;
                            }
                            Some('#') if over.is_none() => {
                                self.fragment = Some(String::new());
                                st = St::Fragment;
                            }
                            _ => {}
                        }
                    } else if let Some(ch) = c {
                        percent_encode(&mut buf, ch.encode_utf8(&mut [0; 4]), in_path);
                    }
                }
                St::OpaquePath => match c {
                    Some('?') => {
                        self.query = Some(String::new());
                        st = St::Query;
                    }
                    Some('#') => {
                        self.fragment = Some(String::new());
                        st = St::Fragment;
                    }
                    Some(ch) => {
                        if let Path::Opaque(s) = &mut self.path {
                            percent_encode(s, ch.encode_utf8(&mut [0; 4]), in_control);
                        }
                    }
                    None => {}
                },
                St::Query => match c {
                    Some('#') if over.is_none() => {
                        self.fragment = Some(String::new());
                        st = St::Fragment;
                    }
                    Some(ch) => {
                        let set = if self.is_special() { in_special_query } else { in_query };
                        percent_encode(self.query.get_or_insert_default(), ch.encode_utf8(&mut [0; 4]), set);
                    }
                    None => {}
                },
                St::Fragment => {
                    if let Some(ch) = c {
                        percent_encode(self.fragment.get_or_insert_default(), ch.encode_utf8(&mut [0; 4]), in_fragment);
                    }
                }
            }
            if c.is_none() {
                return true;
            }
            p += 1;
        }
    }

    // ------------------------------------------------------------ serializing

    pub fn pathname(&self) -> String {
        match &self.path {
            Path::Opaque(s) => s.clone(),
            Path::List(l) => l.iter().fold(String::new(), |s, x| s + "/" + x),
        }
    }
    /// Host with port.
    pub fn host_port(&self) -> String {
        let h = self.host.clone().unwrap_or_default();
        self.port.map_or(h.clone(), |p| format!("{h}:{p}"))
    }
    pub fn port_or_default(&self) -> u16 {
        self.port.or_else(|| default_port(&self.scheme)).unwrap_or(0)
    }
    /// Path and query, as sent in an HTTP request.
    pub fn request_target(&self) -> String {
        let q = self.query.as_ref().map(|q| format!("?{q}")).unwrap_or_default();
        self.pathname() + &q
    }
    pub fn origin(&self) -> String {
        match self.scheme.as_str() {
            "http" | "https" | "ws" | "wss" | "ftp" => format!("{}://{}", self.scheme, self.host_port()),
            "blob" => match Url::parse(&self.pathname(), None) {
                Some(u) if u.scheme.starts_with("http") => u.origin(),
                _ => "null".into(),
            },
            _ => "null".into(),
        }
    }
    pub fn href(&self) -> String {
        let mut s = format!("{}:", self.scheme);
        if self.host.is_some() {
            s.push_str("//");
            if !self.username.is_empty() || !self.password.is_empty() {
                s.push_str(&self.username);
                if !self.password.is_empty() {
                    s.push(':');
                    s.push_str(&self.password);
                }
                s.push('@');
            }
            s.push_str(&self.host_port());
        } else if matches!(&self.path, Path::List(l) if l.len() > 1 && l[0].is_empty()) {
            s.push_str("/.");
        }
        s.push_str(&self.pathname());
        if let Some(q) = &self.query {
            s.push('?');
            s.push_str(q);
        }
        if let Some(f) = &self.fragment {
            s.push('#');
            s.push_str(f);
        }
        s
    }

    /// Setter of the JS attribute `name`. False only for an invalid `href`.
    pub fn set(&mut self, name: &str, v: &str) -> bool {
        let no_host = self.host.as_deref().unwrap_or("").is_empty();
        let opaque = matches!(self.path, Path::Opaque(_));
        let is_file = self.scheme == "file";
        let mut try_with = |v: &str, st: St, f: fn(&mut Url)| {
            let mut u = self.clone();
            f(&mut u);
            if u.run(v, None, Some(st)) {
                *self = u;
            }
        };
        match name {
            "href" => match Url::parse(v, None) {
                Some(u) => *self = u,
                None => return false,
            },
            "protocol" => try_with(&format!("{v}:"), St::SchemeStart, |_| {}),
            "username" | "password" if no_host || is_file => {}
            "username" | "password" => {
                let mut s = String::new();
                percent_encode(&mut s, v, in_userinfo);
                *if name == "username" { &mut self.username } else { &mut self.password } = s;
            }
            "host" | "hostname" if opaque => {}
            "host" => {
                // "h:" and "h:bad" still set the host.
                let mut u = self.clone();
                let ok = u.run(v, None, Some(St::Host));
                if ok || u.host != self.host {
                    *self = u;
                }
            }
            "hostname" => try_with(v, St::Hostname, |_| {}),
            "port" if no_host || is_file => {}
            "port" if v.is_empty() => self.port = None,
            "port" => try_with(v, St::Port, |_| {}),
            "pathname" if opaque => {}
            "pathname" => try_with(v, St::PathStart, |u| u.path = Path::List(Vec::new())),
            "search" if v.is_empty() => self.query = None,
            "search" => try_with(v.strip_prefix('?').unwrap_or(v), St::Query, |u| u.query = Some(String::new())),
            "hash" if v.is_empty() => self.fragment = None,
            "hash" => try_with(v.strip_prefix('#').unwrap_or(v), St::Fragment, |u| u.fragment = Some(String::new())),
            _ => {}
        }
        true
    }
}

// ---------------------------------------------------------------- file paths

pub fn path_to_file_url(path: &str) -> String {
    let mut s = String::from("file://");
    let path = path.replace('%', "%25").replace('\\', if cfg!(windows) { "/" } else { "%5C" });
    if !path.starts_with('/') {
        s.push('/');
    }
    percent_encode(&mut s, &path, in_path);
    s
}
pub fn file_url_to_path(url: &str) -> Option<String> {
    let u = Url::parse(url, None).filter(|u| u.scheme == "file")?;
    let p = String::from_utf8(percent_decode(u.pathname().as_bytes())).ok()?;
    Some(if cfg!(windows) { p.trim_start_matches('/').replace('/', "\\") } else { p })
}

// ---------------------------------------------------------------- queries

/// `application/x-www-form-urlencoded` pairs.
pub fn parse_query(s: &str) -> Vec<(String, String)> {
    let dec = |s: &str| String::from_utf8_lossy(&percent_decode(s.replace('+', " ").as_bytes())).into_owned();
    s.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (dec(k), dec(v))
        })
        .collect()
}
fn form_encode(out: &mut String, s: &str) {
    for &b in s.as_bytes() {
        match b {
            b' ' => out.push('+'),
            b'*' | b'-' | b'.' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
}

// ---------------------------------------------------------------- JS binding

/// `[href, protocol, username, password, host, hostname, port, pathname, search, hash, origin]`
fn parts(ctx: &Context, u: &Url) -> Value {
    let pre = |c: &str, s: &Option<String>| match s.as_deref() {
        None | Some("") => String::new(),
        Some(s) => format!("{c}{s}"),
    };
    let list = [
        u.href(),
        format!("{}:", u.scheme),
        u.username.clone(),
        u.password.clone(),
        u.host_port(),
        u.host.clone().unwrap_or_default(),
        u.port.map(|p| p.to_string()).unwrap_or_default(),
        u.pathname(),
        pre("?", &u.query),
        pre("#", &u.fragment),
        u.origin(),
    ];
    ctx.new_array(list.into_iter().map(Value::from).collect()).into()
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(crate::util::functions(ctx, &[
        ("parse", 2, |ctx, _, args| {
            let input = string_arg(ctx, args.at(0))?;
            let base = match args.at(1) {
                Value::Undefined => None,
                b => {
                    let b = string_arg(ctx, b)?;
                    let Some(b) = Url::parse(&b, None) else { return Ok(Value::Null) };
                    Some(b)
                }
            };
            Ok(Url::parse(&input, base.as_ref()).map_or(Value::Null, |u| parts(ctx, &u)))
        }),
        ("set", 3, |ctx, _, args| {
            let (href, name, v) = (string_arg(ctx, args.at(0))?, string_arg(ctx, args.at(1))?, string_arg(ctx, args.at(2))?);
            let Some(mut u) = Url::parse(&href, None) else { return Ok(Value::Null) };
            Ok(if u.set(&name, &v) { parts(ctx, &u) } else { Value::Null })
        }),
        ("parseQuery", 1, |ctx, _, args| {
            let s = string_arg(ctx, args.at(0))?;
            let list = parse_query(&s).into_iter().flat_map(|(k, v)| [k.into(), v.into()]).collect();
            Ok(ctx.new_array(list).into())
        }),
        ("formatQuery", 1, |ctx, _, args| {
            let list = ctx.list_from_array_like(args.at(0))?;
            let mut s = String::new();
            for (i, v) in list.iter().enumerate() {
                if i > 0 {
                    s.push(if i % 2 == 0 { '&' } else { '=' });
                }
                form_encode(&mut s, &string_arg(ctx, v)?);
            }
            Ok(s.into())
        }),
        ("domainToASCII", 1, |ctx, _, args| {
            let s = string_arg(ctx, args.at(0))?;
            Ok(parse_host(&s, true).unwrap_or_default().into())
        }),
        ("pathToFileURL", 1, |ctx, _, args| Ok(path_to_file_url(&string_arg(ctx, args.at(0))?).into())),
        ("fileURLToPath", 1, |ctx, _, args| {
            let s = string_arg(ctx, args.at(0))?;
            Ok(file_url_to_path(&s).map_or(Value::Null, Value::from))
        }),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn href(s: &str, base: Option<&str>) -> String {
        let base = base.and_then(|b| Url::parse(b, None));
        Url::parse(s, base.as_ref()).map_or("fail".into(), |u| u.href())
    }

    #[test]
    fn parsing() {
        let b = Some("http://a/b/c/d;p?q");
        for (s, base, want) in [
            ("HTTP://User:p%40@EXAMPLE.com:80/a/../b/./c?x y#z", None, "http://User:p%40@example.com/b/c?x%20y#z"),
            ("../g", b, "http://a/b/g"),
            ("?y", b, "http://a/b/c/d;p?y"),
            ("//g/x", b, "http://g/x"),
            ("g;x=1/../y", b, "http://a/b/c/y"),
            ("", b, "http://a/b/c/d;p?q"),
            ("#s", b, "http://a/b/c/d;p?q#s"),
            ("file:///etc/../x y", None, "file:///x%20y"),
            ("mailto:a@b.c", None, "mailto:a@b.c"),
            ("http://0x7f.1/", None, "http://127.0.0.1/"),
            ("http://[1:0:0:0:0:0:0:2]:81", None, "http://[1::2]:81/"),
            ("http://bücher.de", None, "http://xn--bcher-kva.de/"),
            ("https://x:443", None, "https://x/"),
            ("http://a b/", None, "fail"),
            ("http://1.2.3.256", None, "fail"),
            ("nope", None, "fail"),
            ("a:/x/../y", None, "a:/y"),
            ("non-special://h:9/p?q", None, "non-special://h:9/p?q"),
            ("data:text/plain,hi there", None, "data:text/plain,hi there"),
        ] {
            assert_eq!(href(s, base), want, "{s}");
        }
    }

    #[test]
    fn setters() {
        let mut u = Url::parse("http://h/p?q#f", None).expect("valid");
        for (k, v, want) in [
            ("host", "x.org:8080", "http://x.org:8080/p?q#f"),
            ("port", "80", "http://x.org/p?q#f"),
            ("hash", "", "http://x.org/p?q"),
            ("search", "a=b", "http://x.org/p?a=b"),
            ("pathname", "a/../c d", "http://x.org/c%20d?a=b"),
            ("protocol", "https", "https://x.org/c%20d?a=b"),
            ("protocol", "foo", "https://x.org/c%20d?a=b"),
            ("username", "me", "https://me@x.org/c%20d?a=b"),
        ] {
            assert!(u.set(k, v));
            assert_eq!(u.href(), want);
        }
    }
}

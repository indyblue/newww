//! Cookies (RFC 6265), shared by the contexts of each session. Requests use them when asked to.
//!
//! `SameSite` is kept but not enforced, and there is no list of public suffixes: only domains
//! without a dot are refused.

use crate::event_loop::{EventLoop, LoopHandle};
use crate::url::Url;
use crate::util::{functions, string_arg};
use nw_js::{ALL, Args, Context, JsResult, Object, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, PartialEq, Debug)]
struct Cookie {
    name: String,
    value: String,
    /// Lower case, without a dot in front.
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
    http_only: bool,
    /// In seconds since 1970. Without it the cookie ends with the app.
    expires: Option<f64>,
    /// As in Electron: `unspecified`, `no_restriction`, `lax` or `strict`.
    same_site: String,
}

#[derive(Default)]
struct Jar {
    /// Oldest first.
    list: Vec<Cookie>,
    file: Option<PathBuf>,
    dirty: bool,
    listener: Option<(u32, LoopHandle)>,
}
/// The session a page or worker belongs to. Zero is the default.
#[derive(Clone, Copy, Default)]
pub struct Partition(pub u32);

pub fn partition(ctx: &Context) -> u32 {
    ctx.data::<Partition>().map_or(0, |p| p.0)
}

fn jars() -> MutexGuard<'static, HashMap<u32, Jar>> {
    static JARS: LazyLock<Mutex<HashMap<u32, Jar>>> = LazyLock::new(Default::default);
    JARS.lock().unwrap_or_else(PoisonError::into_inner)
}
fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64()
}

fn domain_matches(host: &str, domain: &str) -> bool {
    host == domain || (host.strip_suffix(domain).is_some_and(|h| h.ends_with('.')) && !is_address(host))
}
fn is_address(host: &str) -> bool {
    host.starts_with('[') || host.parse::<std::net::IpAddr>().is_ok()
}
fn path_matches(path: &str, of: &str) -> bool {
    path.strip_prefix(of).is_some_and(|rest| rest.is_empty() || of.ends_with('/') || rest.starts_with('/'))
}
fn path_of(url: &Url) -> String {
    let target = url.request_target();
    let path = target.split('?').next().unwrap_or("/");
    if path.starts_with('/') { path.to_owned() } else { "/".into() }
}
fn default_path(url: &Url) -> String {
    let mut path = path_of(url);
    path.truncate(path.rfind('/').unwrap_or(0).max(1));
    path
}
fn host_of(url: &Url) -> String {
    url.host.as_deref().unwrap_or_default().to_ascii_lowercase()
}
fn is_safe(url: &Url) -> bool {
    matches!(url.scheme.as_str(), "https" | "wss") || matches!(host_of(url).as_str(), "localhost" | "127.0.0.1" | "[::1]")
}

impl Cookie {
    fn matches(&self, url: &Url) -> bool {
        let host = host_of(url);
        (if self.host_only { host == self.domain } else { domain_matches(&host, &self.domain) })
            && path_matches(&path_of(url), &self.path)
            && (!self.secure || is_safe(url))
    }
    fn is_same(&self, other: &Cookie) -> bool {
        (&self.name, &self.domain, self.host_only, &self.path) == (&other.name, &other.domain, other.host_only, &other.path)
    }
    fn expired(&self) -> bool {
        self.expires.is_some_and(|t| t <= now())
    }
    /// Why `url` may not set it.
    fn check(&self, url: &Url) -> Result<(), &'static str> {
        let host = host_of(url);
        let is_control = |c: char| c.is_ascii_control();
        if [&self.name, &self.value, &self.path, &self.domain].iter().any(|s| s.contains(is_control)) || self.name.contains(['=', ';']) || self.value.contains(';') {
            Err("the cookie has invalid characters")
        } else if self.name.is_empty() && self.value.is_empty() {
            Err("the cookie is empty")
        } else if self.name.len() + self.value.len() > 4096 {
            Err("the cookie is too large")
        } else if !domain_matches(&host, &self.domain) || (!self.host_only && host != self.domain && !self.domain.contains('.')) {
            Err("the cookie has an invalid domain")
        } else if self.secure && !is_safe(url) {
            Err("a secure cookie needs https")
        } else if (self.name.starts_with("__Secure-") && !self.secure) || (self.name.starts_with("__Host-") && !(self.secure && self.host_only && self.path == "/")) {
            Err("the cookie has an invalid prefix")
        } else {
            Ok(())
        }
    }

    /// From a `Set-Cookie` header.
    fn parse(header: &str, url: &Url) -> Cookie {
        let mut parts = header.split(';').map(str::trim);
        let pair = parts.next().unwrap_or_default();
        let (name, value) = pair.split_once('=').unwrap_or(("", pair));
        let mut c = Cookie {
            name: name.trim().into(),
            value: value.trim().into(),
            domain: host_of(url),
            host_only: true,
            path: default_path(url),
            secure: false,
            http_only: false,
            expires: None,
            same_site: "unspecified".into(),
        };
        let mut max_age = None;
        for part in parts {
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            let v = v.trim();
            match k.trim().to_ascii_lowercase().as_str() {
                "domain" => c.set_domain(v),
                "path" if v.starts_with('/') => c.path = v.into(),
                "secure" => c.secure = true,
                "httponly" => c.http_only = true,
                "expires" => c.expires = parse_date(v).or(c.expires),
                "max-age" => max_age = v.parse::<i64>().ok().or(max_age),
                "samesite" => {
                    c.same_site = match v.to_ascii_lowercase().as_str() {
                        "none" => "no_restriction",
                        "lax" => "lax",
                        "strict" => "strict",
                        _ => "unspecified",
                    }
                    .into();
                }
                _ => {}
            }
        }
        if let Some(age) = max_age {
            c.expires = Some(if age <= 0 { 0.0 } else { now() + age as f64 });
        }
        c
    }
    fn set_domain(&mut self, v: &str) {
        let v = v.trim_start_matches('.').to_ascii_lowercase();
        if !v.is_empty() {
            self.host_only = is_address(&v);
            self.domain = v;
        }
    }

    /// The line of Netscape's `cookies.txt`, with `SameSite` behind it.
    fn to_line(&self) -> String {
        let flag = |b| if b { "TRUE" } else { "FALSE" };
        format!(
            "{}{}{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            if self.http_only { "#HttpOnly_" } else { "" },
            if self.host_only { "" } else { "." },
            self.domain,
            flag(!self.host_only),
            self.path,
            flag(self.secure),
            self.expires.unwrap_or(0.0) as i64,
            self.name,
            self.value,
            self.same_site,
        )
    }
    fn from_line(line: &str) -> Option<Cookie> {
        let (http_only, line) = line.strip_prefix("#HttpOnly_").map_or((false, line), |l| (true, l));
        if line.starts_with('#') {
            return None;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let [domain, sub, path, secure, expires, name, value, rest @ ..] = f.as_slice() else { return None };
        Some(Cookie {
            name: (*name).into(),
            value: (*value).into(),
            domain: domain.trim_start_matches('.').into(),
            host_only: *sub != "TRUE",
            path: (*path).into(),
            secure: *secure == "TRUE",
            http_only,
            expires: Some(expires.parse().ok()?),
            same_site: rest.first().map_or("unspecified", |s| *s).into(),
        })
    }

    fn to_js(&self, ctx: &mut Context) -> Value {
        let o = ctx.new_object();
        ctx.def(&o, "name", self.name.as_str(), ALL);
        ctx.def(&o, "value", self.value.as_str(), ALL);
        let dot = if self.host_only { "" } else { "." };
        ctx.def(&o, "domain", format!("{dot}{}", self.domain).as_str(), ALL);
        ctx.def(&o, "hostOnly", self.host_only, ALL);
        ctx.def(&o, "path", self.path.as_str(), ALL);
        ctx.def(&o, "secure", self.secure, ALL);
        ctx.def(&o, "httpOnly", self.http_only, ALL);
        ctx.def(&o, "session", self.expires.is_none(), ALL);
        if let Some(t) = self.expires {
            ctx.def(&o, "expirationDate", t, ALL);
        }
        ctx.def(&o, "sameSite", self.same_site.as_str(), ALL);
        o.into()
    }
}

/// The lenient dates of RFC 6265: day, month, year and time in any order.
fn parse_date(s: &str) -> Option<f64> {
    let (mut time, mut day, mut month, mut year) = (None, None, None, None);
    let digits = |t: &str| t.bytes().take_while(u8::is_ascii_digit).count();
    for t in s.split(|c: char| !(c.is_ascii_alphanumeric() || c == ':')).filter(|t| !t.is_empty()) {
        let number = t[..digits(t)].parse::<i64>().ok();
        if time.is_none() && t.contains(':') {
            let mut p = t.split(':').map(|x| x[..digits(x)].parse::<i64>().ok());
            if let (Some(Some(h)), Some(Some(m)), Some(Some(s))) = (p.next(), p.next(), p.next()) {
                time = Some((h, m, s));
            }
        } else if day.is_none() && matches!(digits(t), 1 | 2) {
            day = number;
        } else if month.is_none() && t.len() >= 3 && digits(t) == 0 {
            let name = t[..3].to_ascii_lowercase();
            month = "janfebmaraprmayjunjulaugsepoctnovdec".find(&name).filter(|i| i % 3 == 0).map(|i| i as i64 / 3 + 1);
        } else if year.is_none() && matches!(digits(t), 2 | 4) {
            year = number.map(|y| y + if y < 70 { 2000 } else if y < 100 { 1900 } else { 0 });
        }
    }
    let ((h, m, s), day, month, year) = (time?, day?, month?, year?);
    if !(1..=31).contains(&day) || year < 1601 || h > 23 || m > 59 || s > 59 {
        return None;
    }
    // Days since 1970 in the Gregorian calendar, counted from March.
    let (y, mo) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (mo * 153 + 2) / 5 + day - 1 - 719_468;
    Some((days * 86400 + h * 3600 + m * 60 + s) as f64)
}

impl Jar {
    fn put(&mut self, c: Cookie) {
        let old = self.list.iter().position(|o| o.is_same(&c));
        let expired = c.expired();
        if let Some(i) = old {
            let old = self.list.remove(i);
            self.changed(&old, if expired { "expired-overwrite" } else { "overwrite" }, true);
            if !expired {
                self.list.insert(i, c.clone());
            }
        } else if !expired {
            self.list.push(c.clone());
        }
        if !expired {
            self.changed(&c, "explicit", false);
        }
    }
    fn remove(&mut self, cause: &'static str, which: impl Fn(&Cookie) -> bool) {
        let gone: Vec<Cookie> = self.list.extract_if(.., |c| which(c)).collect();
        for c in gone {
            self.changed(&c, cause, true);
        }
    }
    fn matching(&mut self, url: &Url) -> Vec<Cookie> {
        self.remove("expired", Cookie::expired);
        let mut l: Vec<Cookie> = self.list.iter().filter(|c| c.matches(url)).cloned().collect();
        l.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        l
    }

    fn changed(&mut self, c: &Cookie, cause: &'static str, removed: bool) {
        if c.expires.is_some() && self.file.is_some() && !std::mem::replace(&mut self.dirty, true) {
            // Several changes at a time are written once. The app writes the last ones when it ends.
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_secs(1));
                flush();
            });
        }
        if let Some((id, l)) = &self.listener {
            let id = *id;
            let c = c.clone();
            l.post(move |ctx| {
                let Some(f) = ctx.data::<Listeners>().and_then(|l| l.0.borrow().get(&id).cloned()) else { return };
                let c = c.to_js(ctx);
                if let Err(e) = ctx.call(&f.into(), &Value::Undefined, &[c, cause.into(), removed.into()]) {
                    crate::event_loop::report_uncaught(ctx, &e);
                }
            });
        }
    }
    fn save(&mut self) -> std::io::Result<()> {
        let Some(file) = self.file.as_ref().filter(|_| self.dirty) else { return Ok(()) };
        self.dirty = false;
        let mut text = String::from("# Netscape HTTP Cookie File\n");
        for c in self.list.iter().filter(|c| c.expires.is_some()) {
            text += &c.to_line();
        }
        // Replaced in one step, so that a crash cannot leave half a file.
        let temporary = file.with_extension("tmp");
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&temporary)?.write_all(text.as_bytes())?;
        std::fs::rename(&temporary, file)
    }
}

/// Reads the cookies in `file`, and keeps them there from now on.
fn open(id: u32, file: &Path) {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let mut jars = jars();
    let jar = jars.entry(id).or_default();
    jar.file = Some(file.to_owned());
    for c in text.lines().filter_map(Cookie::from_line).filter(|c| !c.expired()) {
        if !jar.list.iter().any(|o| o.is_same(&c)) {
            jar.list.push(c);
        }
    }
}
/// Writes changes to disk.
pub fn flush() {
    for jar in jars().values_mut() {
        if let Err(e) = jar.save() {
            eprintln!("The cookies were not saved: {e}");
        }
    }
}
fn joined<'a>(l: impl Iterator<Item = &'a Cookie>) -> String {
    let pair = |c: &Cookie| if c.name.is_empty() { c.value.clone() } else { format!("{}={}", c.name, c.value) };
    l.map(pair).collect::<Vec<_>>().join("; ")
}
/// Value of the `Cookie` header for `url`.
pub fn header(id: u32, url: &Url) -> Option<String> {
    let l = jars().entry(id).or_default().matching(url);
    (!l.is_empty()).then(|| joined(l.iter()))
}
/// `document.cookie` of a page at `url`: those not hidden from scripts.
pub fn for_script(id: u32, url: &Url) -> String {
    joined(jars().entry(id).or_default().matching(url).iter().filter(|c| !c.http_only))
}
/// Takes what a page at `url` assigned to `document.cookie`.
pub fn set_by_script(id: u32, url: &Url, text: &str) {
    let c = Cookie::parse(text, url);
    let mut jars = jars();
    let jar = jars.entry(id).or_default();
    if !c.http_only && c.check(url).is_ok() && !jar.list.iter().any(|o| o.http_only && o.is_same(&c)) {
        jar.put(c);
    }
}
/// Takes the cookies of a response.
pub fn store(id: u32, url: &Url, headers: &crate::http_client::Headers) {
    for (_, v) in headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie")) {
        let c = Cookie::parse(v, url);
        if c.check(url).is_ok() {
            jars().entry(id).or_default().put(c);
        }
    }
}

#[derive(Default)]
struct Listeners(std::cell::RefCell<HashMap<u32, Object>>);

fn session(ctx: &Context, arg: &Value) -> u32 {
    arg.as_f64().map_or_else(|| partition(ctx), |n| n as u32)
}

fn url_arg(ctx: &mut Context, v: &Value) -> JsResult<Url> {
    let s = string_arg(ctx, v)?;
    let url = Url::parse(&s, None).filter(|u| u.host.is_some());
    url.ok_or_else(|| ctx.error(&format!("Failed to get cookie domain of '{s}'")))
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        ("open", 1, |ctx, _, args| {
            open(session(ctx, args.at(1)), string_arg(ctx, args.at(0))?.as_ref());
            Ok(Value::Undefined)
        }),
        ("flush", 0, |_, _, _| {
            flush();
            Ok(Value::Undefined)
        }),
        ("onChange", 1, |ctx, _, args| {
            let Some(f) = args.at(0).as_object() else { return Ok(Value::Undefined) };
            let id = session(ctx, args.at(1));
            let listeners = ctx.data::<Listeners>().unwrap_or_default();
            listeners.0.borrow_mut().insert(id, f.clone());
            ctx.set_data(listeners);
            let handle = EventLoop::of(ctx).handle();
            jars().entry(id).or_default().listener = Some((id, handle));
            Ok(Value::Undefined)
        }),
        // All cookies, or those a request to the URL gets.
        ("list", 1, |ctx, _, args| {
            let id = session(ctx, args.at(1));
            let l = if args.at(0).is_nullish() {
                let mut jars = jars();
                let jar = jars.entry(id).or_default();
                jar.remove("expired", Cookie::expired);
                jar.list.clone()
            } else {
                let url = url_arg(ctx, args.at(0))?;
                jars().entry(id).or_default().matching(&url)
            };
            let l = l.iter().map(|c| c.to_js(ctx)).collect();
            Ok(ctx.new_array(l).into())
        }),
        ("header", 1, |ctx, _, args| {
            let url = url_arg(ctx, args.at(0))?;
            Ok(header(session(ctx, args.at(1)), &url).map_or(Value::Null, |s| s.into()))
        }),
        // (url, name, value, domain, path, secure, httpOnly, expirationDate, sameSite)
        ("set", 9, |ctx, _, args| {
            let id = session(ctx, args.at(9));
            let url = url_arg(ctx, args.at(0))?;
            let mut c = Cookie::parse("", &url);
            c.name = string_arg(ctx, args.at(1))?;
            c.value = string_arg(ctx, args.at(2))?;
            if !args.at(3).is_nullish() {
                c.set_domain(&string_arg(ctx, args.at(3))?);
            }
            if !args.at(4).is_nullish() {
                c.path = string_arg(ctx, args.at(4))?;
            }
            c.secure = args.at(5).truthy();
            c.http_only = args.at(6).truthy();
            if !args.at(7).is_nullish() {
                c.expires = Some(ctx.to_number(args.at(7))?);
            }
            c.same_site = string_arg(ctx, args.at(8))?;
            if let Err(why) = c.check(&url) {
                return Err(ctx.error(&format!("Failed to set cookie: {why}")));
            }
            jars().entry(id).or_default().put(c);
            Ok(Value::Undefined)
        }),
        ("remove", 2, |ctx, _, args| {
            let id = session(ctx, args.at(2));
            let (url, name) = (url_arg(ctx, args.at(0))?, string_arg(ctx, args.at(1))?);
            jars().entry(id).or_default().remove("explicit", |c| c.name == name && c.matches(&url));
            Ok(Value::Undefined)
        }),
        // Those of a host, or all.
        ("clear", 1, |ctx, _, args| {
            let id = session(ctx, args.at(1));
            let host = if args.at(0).is_nullish() { None } else { Some(host_of(&url_arg(ctx, args.at(0))?)) };
            jars().entry(id).or_default().remove("explicit", |c| host.as_ref().is_none_or(|h| domain_matches(h, &c.domain)));
            Ok(Value::Undefined)
        }),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s, None).unwrap()
    }
    #[test]
    fn dates() {
        assert_eq!(parse_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784_111_777.0));
        assert_eq!(parse_date("Sunday, 06-Nov-94 08:49:37 GMT"), Some(784_111_777.0));
        assert_eq!(parse_date("Sun Nov  6 08:49:37 1994"), Some(784_111_777.0));
        assert_eq!(parse_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0.0));
        assert_eq!(parse_date("tomorrow"), None);
    }
    #[test]
    fn scripts() {
        let page = url("http://scripts.example.com/a/b");
        store(0, &page, &vec![("set-cookie".into(), "hidden=1; HttpOnly".into())]);
        for text in ["a=1; path=/", "b", "hidden=2", "more=1; HttpOnly", "gone=1; Domain=other.com", "c=3", "c=; Max-Age=0"] {
            set_by_script(0, &page, text);
        }
        assert_eq!(for_script(0, &page), "b; a=1");
        assert_eq!(header(0, &page).unwrap(), "hidden=1; b; a=1");
        assert_eq!(for_script(0, &url("http://scripts.example.com/")), "a=1");
    }
    #[test]
    fn where_cookies_go() {
        let from = url("https://a.example.com/x/y?z");
        let c = Cookie::parse("n = v ; Domain=.Example.com; Secure; HttpOnly; SameSite=Lax; Max-Age=60", &from);
        assert_eq!((c.name.as_str(), c.value.as_str(), c.path.as_str(), c.same_site.as_str()), ("n", "v", "/x", "lax"));
        assert!(c.check(&from).is_ok());
        for (to, yes) in [("https://example.com/x", true), ("https://b.example.com/x/", true), ("https://example.com/xy", false), ("http://example.com/x", false), ("https://badexample.com/x", false)] {
            assert_eq!(c.matches(&url(to)), yes, "{to}");
        }
        assert_eq!(Cookie::from_line(c.to_line().trim_end()).map(|d| Cookie { expires: c.expires, ..d }), Some(c));
        for bad in ["a=b; Domain=com", "a=b; Domain=other.com", "__Host-a=b", "="] {
            assert!(Cookie::parse(bad, &from).check(&from).is_err(), "{bad}");
        }
        assert!(Cookie::parse("a=b; Secure", &url("http://example.com")).check(&url("http://example.com")).is_err());
    }
}

//! Binding for `os`. Most of it comes from `/proc`; elsewhere those values are zero or empty.

use crate::util::functions;
use nw_js::{ALL, Context, JsResult, Object, Value};
use std::fs::read_to_string;

pub const PLATFORM: &str = match std::env::consts::OS.as_bytes() {
    b"macos" => "darwin",
    b"windows" => "win32",
    _ => std::env::consts::OS,
};
pub const ARCH: &str = match std::env::consts::ARCH.as_bytes() {
    b"x86_64" => "x64",
    b"aarch64" => "arm64",
    b"x86" => "ia32",
    _ => std::env::consts::ARCH,
};

/// Bytes from a `Name:   123 kB` line.
pub fn meminfo(name: &str) -> f64 {
    let text = read_to_string("/proc/meminfo").unwrap_or_default();
    let line = text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(':'));
    line.and_then(|l| l.split_whitespace().next()?.parse::<f64>().ok()).unwrap_or(0.0) * 1024.0
}
fn numbers(s: &str) -> Vec<f64> {
    s.split_whitespace().filter_map(|w| w.parse().ok()).collect()
}
fn array<T: Into<Value>>(ctx: &Context, l: impl IntoIterator<Item = T>) -> Value {
    ctx.new_array(l.into_iter().map(Into::into).collect()).into()
}
fn cpus(ctx: &Context) -> Value {
    let info = read_to_string("/proc/cpuinfo").unwrap_or_default();
    let field = |name: &str| -> Vec<String> {
        info.lines().filter_map(|l| Some(l.strip_prefix(name)?.split_once(':')?.1.trim().to_string())).collect()
    };
    let (models, speeds) = (field("model name"), field("cpu MHz"));
    let stat = read_to_string("/proc/stat").unwrap_or_default();
    let mut out = Vec::new();
    for (i, l) in stat.lines().filter(|l| l.starts_with("cpu") && !l.starts_with("cpu ")).enumerate() {
        // In ticks of 10 ms: user nice system idle iowait irq
        let t = numbers(l.split_once(' ').map_or("", |x| x.1));
        let ms = |k: usize| Value::from(t.get(k).copied().unwrap_or(0.0) * 10.0);
        let speed = speeds.get(i).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0).round();
        let model = models.get(i).map_or("unknown", String::as_str);
        out.push(array(ctx, [model.into(), speed.into(), ms(0), ms(1), ms(2), ms(3), ms(5)]));
    }
    array(ctx, out)
}
fn interfaces(ctx: &Context) -> Value {
    let mut out: Vec<Value> = Vec::new();
    for i in nix::ifaddrs::getifaddrs().into_iter().flatten() {
        let up = nix::net::if_::InterfaceFlags::IFF_UP;
        let (Some(addr), Some(mask)) = (&i.address, &i.netmask) else { continue };
        if !i.flags.contains(up) {
            continue;
        }
        let (addr, mask, bits, family) = if let (Some(a), Some(m)) = (addr.as_sockaddr_in(), mask.as_sockaddr_in()) {
            (a.ip().to_string(), m.ip().to_string(), m.ip().to_bits().count_ones(), "IPv4")
        } else if let (Some(a), Some(m)) = (addr.as_sockaddr_in6(), mask.as_sockaddr_in6()) {
            (a.ip().to_string(), m.ip().to_string(), m.ip().to_bits().count_ones(), "IPv6")
        } else {
            continue;
        };
        let internal = i.flags.contains(nix::net::if_::InterfaceFlags::IFF_LOOPBACK);
        let row: [Value; 6] = [i.interface_name.into(), addr.into(), mask.into(), bits.into(), family.into(), internal.into()];
        out.push(array(ctx, row));
    }
    array(ctx, out)
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    let o = functions(ctx, &[
        ("release", 0, |_, _, _| Ok(uname(|u| u.release().to_string_lossy().into_owned()))),
        // The name and the text of an error number.
        ("errno", 1, |ctx, _, args| {
            let n = ctx.to_number(&args[0])? as i32;
            let (code, text) = crate::util::errno_name(&std::io::Error::from_raw_os_error(n));
            Ok(ctx.new_array(vec![code.into(), text.into()]).into())
        }),
        ("version", 0, |_, _, _| Ok(uname(|u| u.version().to_string_lossy().into_owned()))),
        ("hostname", 0, |_, _, _| Ok(nix::unistd::gethostname().unwrap_or_default().to_string_lossy().into_owned().into())),
        ("userInfo", 0, |ctx, _, _| {
            let u = nix::unistd::User::from_uid(nix::unistd::getuid()).ok().flatten();
            let o = ctx.new_object();
            let Some(u) = u else { return Err(ctx.error("the current user has no account")) };
            ctx.def(&o, "uid", u.uid.as_raw(), ALL);
            ctx.def(&o, "gid", u.gid.as_raw(), ALL);
            ctx.def(&o, "username", u.name, ALL);
            ctx.def(&o, "homedir", u.dir.to_string_lossy().into_owned(), ALL);
            ctx.def(&o, "shell", u.shell.to_string_lossy().into_owned(), ALL);
            Ok(o.into())
        }),
        ("uptime", 0, |_, _, _| Ok(numbers(&read_to_string("/proc/uptime").unwrap_or_default()).first().copied().unwrap_or(0.0).into())),
        ("loadavg", 0, |ctx, _, _| {
            let mut l = numbers(&read_to_string("/proc/loadavg").unwrap_or_default());
            l.resize(3, 0.0);
            Ok(array(ctx, l))
        }),
        ("memory", 0, |ctx, _, _| Ok(array(ctx, [meminfo("MemTotal"), meminfo("MemAvailable")]))),
        ("parallelism", 0, |_, _, _| Ok((std::thread::available_parallelism().map_or(1, |n| n.get()) as f64).into())),
        ("cpus", 0, |ctx, _, _| Ok(cpus(ctx))),
        ("interfaces", 0, |ctx, _, _| Ok(interfaces(ctx))),
    ]);
    ctx.def(&o, "platform", PLATFORM, ALL);
    ctx.def(&o, "arch", ARCH, ALL);
    Ok(o)
}
fn uname(f: impl Fn(&nix::sys::utsname::UtsName) -> String) -> Value {
    nix::sys::utsname::uname().map(|u| f(&u)).unwrap_or_default().into()
}

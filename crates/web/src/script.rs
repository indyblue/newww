//! Parts of the API that are written in JS. They are compiled when a page first touches them.

use crate::bind::*;
use crate::shared::*;
use nw_gfx::{Affine, Path, PathSegment};
use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::rc::Rc;
use nw_js::{Args, CONFIGURABLE, Context, Desc, HIDDEN, JsResult, Object, PropKey, Value};

/// Name, source, and the globals it exports.
const PARTS: &[(&str, &str, &str)] = &[
    (
        "animate",
        include_str!("js/animate.js"),
        "Animation AnimationEffect KeyframeEffect DocumentTimeline AnimationPlaybackEvent CSSTransition CSSAnimation",
    ),
    ("bitmap", include_str!("js/bitmap.js"), "OffscreenCanvas OffscreenCanvasRenderingContext2D ImageBitmapRenderingContext createImageBitmap"),
    (
        "files",
        include_str!("js/files.js"),
        "FileSystemHandle FileSystemFileHandle FileSystemDirectoryHandle FileSystemWritableFileStream FileSystemSyncAccessHandle StorageManager showOpenFilePicker showSaveFilePicker showDirectoryPicker",
    ),
    ("fonts", include_str!("js/fonts.js"), "FontFace FontFaceSet FontFaceSetLoadEvent"),
    ("format", include_str!("js/format.js"), ""),
    (
        "geometry",
        include_str!("js/geometry.js"),
        "DOMPointReadOnly DOMPoint DOMMatrixReadOnly DOMMatrix WebKitCSSMatrix SVGMatrix SVGPoint DOMQuad",
    ),
    ("highlight", include_str!("js/highlight.js"), "Highlight HighlightRegistry StaticRange"),
    (
        "indexeddb",
        include_str!("js/indexeddb.js"),
        "indexedDB IDBFactory IDBDatabase IDBTransaction IDBObjectStore IDBIndex IDBCursor IDBCursorWithValue IDBKeyRange IDBRecord IDBRequest IDBOpenDBRequest IDBVersionChangeEvent DOMStringList",
    ),
    ("media", include_str!("js/media.js"), "Audio MediaError TextTrack TextTrackList TimeRanges"),
    ("net", include_str!("js/net.js"), "fetch XMLHttpRequest XMLHttpRequestUpload XMLHttpRequestEventTarget"),
    ("transition", include_str!("js/transition.js"), "ViewTransition"),
    ("platform", include_str!("js/platform.js"), "PermissionStatus"),
    ("reader", include_str!("js/reader.js"), "FileReader FileList"),
    ("shadow", include_str!("js/shadow.js"), "ElementInternals CustomStateSet"),
    // Only for pages that are debugged.
    ("socket", include_str!("js/socket.js"), "WebSocket"),
    ("svg", include_str!("js/svg.js"), "SVGAnimatedString SVGAnimatedLength SVGAnimatedRect SVGAnimatedTransformList SVGLength SVGTransform SVGTransformList"),
    #[cfg(feature = "audio")]
    (
        "webaudio",
        include_str!("js/webaudio.js"),
        "AudioContext webkitAudioContext BaseAudioContext AudioBuffer AudioParam AudioNode AudioDestinationNode AudioScheduledSourceNode AudioBufferSourceNode GainNode OscillatorNode AnalyserNode MediaElementAudioSourceNode",
    ),
    ("worker", include_str!("js/worker.js"), "Worker"),
    ("worker_scope", include_str!("js/worker_scope.js"), ""),
    ("xpath", include_str!("js/xpath.js"), "XPathEvaluator XPathExpression XPathResult"),
];

/// Exports of the parts in use.
#[derive(Default)]
struct Parts(RefCell<FxHashMap<&'static str, Object>>);

/// A part, if the page has touched it.
pub fn used_part(ctx: &Context, name: &str) -> Option<Object> {
    ctx.data::<Parts>()?.0.borrow().get(name).cloned()
}
/// What a part exports.
pub fn part(ctx: &mut Context, name: &str) -> JsResult<Object> {
    let Some(parts) = ctx.data::<Parts>() else { return Err(ctx.type_error("The page is gone")) };
    let known = parts.0.borrow().get(name).cloned();
    if let Some(o) = known {
        return Ok(o);
    }
    let Some((name, src, classes)) = PARTS.iter().find(|p| p.0 == name) else { return Err(ctx.type_error("No such part")) };
    let strict = [b"'use strict';", src.as_bytes()].concat();
    let f = ctx.compile_function(&["native"], &strict, &format!("newww:{name}"))?;
    let native = ctx.new_object();
    methods(ctx, &native, NATIVE);
    match *name {
        "animate" => methods(ctx, &native, crate::animate::NATIVE),
        "bitmap" => methods(ctx, &native, crate::canvas::BITMAP),
        "files" => methods(ctx, &native, crate::files::NATIVE),
        "fonts" => methods(ctx, &native, crate::fonts::NATIVE),
        "format" => methods(ctx, &native, crate::rich::NATIVE),
        "highlight" => methods(ctx, &native, &[("set", 1, crate::range::set_highlights)]),
        "indexeddb" => methods(ctx, &native, crate::indexeddb::NATIVE),
        "media" => {
            methods(ctx, &native, &[("shadow", 1, crate::shadow::internal)]);
            #[cfg(feature = "audio")]
            methods(ctx, &native, crate::audio::MEDIA);
        }
        #[cfg(feature = "audio")]
        "webaudio" => {
            methods(ctx, &native, crate::audio::MEDIA);
            methods(ctx, &native, crate::audio::GRAPH);
        }
        "shadow" => methods(ctx, &native, crate::shadow::NATIVE),
        "transition" => methods(ctx, &native, crate::transition::NATIVE),
        _ => {}
    }
    let exports = ctx.call(&f.into(), &U, &[native.into()])?;
    let Value::Object(o) = exports else { return Err(ctx.type_error("Nothing exported")) };
    for class in classes.split_whitespace() {
        let c = ctx.get(&o, class)?;
        let Some(c) = c.as_object() else { continue };
        if let Value::Object(proto) = ctx.get(c, "prototype")?
            && !ctx.has_own(&proto, nw_js::Sym::ToStringTag)?
        {
            ctx.def(&proto, nw_js::Sym::ToStringTag, class, CONFIGURABLE);
        }
    }
    parts.0.borrow_mut().insert(name, o.clone());
    Ok(o)
}

fn call_part(ctx: &mut Context, this: &Value, args: &[Value], d: &[Value]) -> R {
    let (name, member) = (string(ctx, &d[0])?, string(ctx, &d[1])?);
    let o = part(ctx, &name)?;
    let f = ctx.get(&o, member.as_str())?;
    ctx.call(&f, this, args)
}
/// Methods and getters whose functions a part exports under the same name.
pub fn members(ctx: &mut Context, proto: &Object, part: &str, methods: &str, getters: &str) {
    for name in methods.split_ascii_whitespace() {
        let f = ctx.new_data_function(name, 0, call_part, vec![js_str(part), js_str(name)]);
        ctx.def(proto, name, f, nw_js::ALL);
    }
    for name in getters.split_ascii_whitespace() {
        data_accessor(ctx, proto, name, call_part, None, vec![js_str(part), js_str(name)]);
    }
}

/// Properties that can be written, too. A part exports `name` to read and `set name` to write.
pub fn accessors(ctx: &mut Context, proto: &Object, part: &str, names: &str) {
    for name in names.split_ascii_whitespace() {
        let data = vec![js_str(part), js_str(name)];
        let set = |ctx: &mut Context, this: &Value, args: &[Value], d: &[Value]| {
            let name = format!("set {}", string(ctx, &d[1])?);
            call_part(ctx, this, args, &[d[0].clone(), js_str(&name)])
        };
        data_accessor(ctx, proto, name, call_part, Some(set), data);
    }
}

/// Defines what the parts export as globals, apart from some. They replace themselves with the
/// real thing when first read.
pub fn globals(ctx: &mut Context, without: &[&str]) {
    ctx.set_data(Rc::new(Parts::default()));
    ctx.set_data(Rc::new(nw_node::clone::Revivers(|ctx, name| {
        let o = part(ctx, name)?;
        ctx.get(&o, "revive")
    })));
    let g = ctx.global();
    for (part_name, _, names) in PARTS.iter().filter(|p| !without.contains(&p.0)) {
        for name in names.split_ascii_whitespace() {
            let data = vec![js_str(part_name), js_str(name)];
            let get = ctx.new_data_function(
                name,
                0,
                |ctx, _, _, d| {
                    let (name, member) = (string(ctx, &d[0])?, string(ctx, &d[1])?);
                    let o = part(ctx, &name)?;
                    let v = ctx.get(&o, member.as_str())?;
                    let g = ctx.global();
                    ctx.def(&g, member.as_str(), v.clone(), HIDDEN);
                    Ok(v)
                },
                data.clone(),
            );
            let set = ctx.new_data_function(
                name,
                1,
                |ctx, _, args, d| {
                    let (g, name) = (ctx.global(), string(ctx, &d[1])?);
                    ctx.def(&g, name.as_str(), args.at(0).clone(), HIDDEN);
                    Ok(U)
                },
                data,
            );
            let _ = ctx.define_own(&g, &PropKey::from(name), Desc::accessor(Some(get), Some(set), CONFIGURABLE));
        }
    }
}

fn numbers(ctx: &mut Context, v: &[f32]) -> Value {
    let v = v.iter().map(|n| (*n as f64).into()).collect();
    ctx.new_array(v).into()
}
fn matrix(ctx: &mut Context, m: Affine) -> Value {
    numbers(ctx, &[m.a, m.b, m.c, m.d, m.e, m.f])
}

/// Points along a path with the distance from the start, curves as short lines.
fn walk(p: &Path) -> Vec<(f32, f32, f32)> {
    let mut out: Vec<(f32, f32, f32)> = Vec::new();
    let (mut start, mut at) = ((0.0, 0.0), (0.0f32, 0.0f32));
    let mut length = 0.0;
    let mut line = |from: (f32, f32), to: (f32, f32)| {
        length += (to.0 - from.0).hypot(to.1 - from.1);
        out.push((length, to.0, to.1));
    };
    const STEPS: u32 = 64;
    for seg in p.segments() {
        let from = at;
        match seg {
            PathSegment::MoveTo(p) => {
                (start, at) = ((p.x, p.y), (p.x, p.y));
                line(at, at);
            }
            PathSegment::LineTo(p) => {
                at = (p.x, p.y);
                line(from, at);
            }
            PathSegment::QuadTo(a, b) => {
                for i in 1..=STEPS {
                    let t = i as f32 / STEPS as f32;
                    let f = |p0: f32, p1: f32, p2: f32| (1.0 - t).powi(2) * p0 + 2.0 * (1.0 - t) * t * p1 + t * t * p2;
                    let to = (f(from.0, a.x, b.x), f(from.1, a.y, b.y));
                    line(at, to);
                    at = to;
                }
            }
            PathSegment::CubicTo(a, b, c) => {
                for i in 1..=STEPS {
                    let t = i as f32 / STEPS as f32;
                    let u = 1.0 - t;
                    let f = |p0: f32, p1: f32, p2: f32, p3: f32| u.powi(3) * p0 + 3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t.powi(3) * p3;
                    let to = (f(from.0, a.x, b.x, c.x), f(from.1, a.y, b.y, c.y));
                    line(at, to);
                    at = to;
                }
            }
            PathSegment::Close => {
                at = start;
                line(from, at);
            }
        }
    }
    out
}

/// The path of a basic shape, also when it is not rendered.
fn outline(s: &Shared, id: nw_dom::NodeId) -> Option<Path> {
    let num = |n: &str| s.attr(id, n).and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok()).unwrap_or(0.0);
    let tag = s.doc().element(id)?.local_name().to_string();
    let d = match tag.as_str() {
        "path" => s.attr(id, "d")?,
        "line" => format!("M{} {}L{} {}", num("x1"), num("y1"), num("x2"), num("y2")),
        "polyline" => format!("M{}", s.attr(id, "points")?),
        "polygon" => format!("M{}Z", s.attr(id, "points")?),
        "circle" | "ellipse" => {
            let (rx, ry) = if tag == "circle" { (num("r"), num("r")) } else { (num("rx"), num("ry")) };
            format!("M{} {}a{rx} {ry} 0 1 1 {} 0a{rx} {ry} 0 1 1 {} 0Z", num("cx") + rx, num("cy"), -2.0 * rx, 2.0 * rx)
        }
        "rect" => format!("M{} {}h{w}v{}h-{w}Z", num("x"), num("y"), num("height"), w = num("width")),
        _ => return None,
    };
    nw_gfx::svg::parse_path(&d)
}

/// A synchronous request: (method, url, [name, value, …], body, with cookies) -> [status, text, headers, url, bytes]
fn request(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    use nw_node::http_client::{Cancel, Redirect, Request, send};
    let (method, url) = (str_arg(ctx, args, 0)?, str_arg(ctx, args, 1)?);
    let mut headers: Vec<String> = Vec::new();
    for v in ctx.list_from_array_like(args.at(2))? {
        headers.push(string(ctx, &v)?);
    }
    let headers: Vec<_> = headers.as_chunks::<2>().0.iter().map(|[k, v]| (k.clone(), v.clone())).collect();
    let (status, text, headers, url, body) = if crate::loader::is_remote(&url) {
        let Some(url) = nw_node::url::Url::parse(&url, None) else { return Ok(U) };
        let r = Request { method, url, headers, body: nw_node::util::with_bytes(args.at(3), <[u8]>::to_vec), cookies: args.at(4).truthy().then(|| nw_node::cookies::partition(ctx)) };
        let Ok(mut r) = send(r, Redirect::Follow, &Cancel::default()) else { return Ok(U) };
        let mut body = Vec::new();
        if std::io::Read::read_to_end(&mut r.body, &mut body).is_err() {
            return Ok(U);
        }
        (r.head.status, r.head.reason, r.head.headers, r.url.href(), body)
    } else {
        let Ok(body) = crate::loader::read(ctx, &url) else { return Ok(U) };
        (200, "OK".to_owned(), vec![], url, body)
    };
    let headers = headers.iter().flat_map(|(k, v)| [js_str(k), js_str(v)]).collect();
    let headers = ctx.new_array(headers).into();
    let bytes = nw_node::util::uint8_array(ctx, body);
    Ok(ctx.new_array(vec![(status as i32).into(), js_str(&text), headers, js_str(&url), bytes]).into())
}

fn network<R>(ctx: &mut Context, f: impl FnOnce(&crate::devtools::Network, &mut Context) -> R) -> Option<R> {
    let s = ctx.data::<Shared>()?;
    s.hooks.network.get().map(|n| f(n, ctx))
}

const NATIVE: Methods = &[
    // What the server at a URL hears about the page: (url, method, referrer policy) -> [name, value, …]
    ("introduce", 3, |ctx, _, args| {
        let (url, method, policy) = (str_arg(ctx, args, 0)?, str_arg(ctx, args, 1)?, str_arg(ctx, args, 2)?);
        let client = crate::worker::client(ctx);
        let headers = client.headers(&url, &policy, !matches!(method.as_str(), "GET" | "HEAD") || client.is_foreign(&url));
        Ok(ctx.new_array(headers.iter().flat_map(|(k, v)| [js_str(k), js_str(v)]).collect()).into())
    }),
    // An internal module of nw-node.
    ("require", 1, |ctx, _, args| {
        let name = str_arg(ctx, args, 0)?;
        nw_node::builtin::require(ctx, &name)
    }),
    // Gives an object `onclick` and the like for some types of events.
    ("handlers", 2, |ctx, _, args| {
        let (Some(o), types) = (args.at(0).as_object().cloned(), str_arg(ctx, args, 1)?) else { return Ok(U) };
        nw_node::events::define_handlers(ctx, &o, &types.split(' ').collect::<Vec<_>>());
        Ok(U)
    }),
    ("part", 1, |ctx, _, args| {
        let name = str_arg(ctx, args, 0)?;
        Ok(part(ctx, &name)?.into())
    }),
    ("load", 1, |ctx, _, args| {
        let url = str_arg(ctx, args, 0)?;
        let bytes = crate::loader::read(ctx, &url).map_err(|e| ctx.error(&e))?;
        Ok(nw_node::util::uint8_array(ctx, bytes))
    }),
    // For a debugger, see devtools/network.rs: an id for a request if somebody wants to know, what
    // happened to it, and its content.
    ("requestId", 0, |ctx, _, _| {
        let id = network(ctx, |n, _| n.script_begins()).flatten();
        Ok(id.map_or(U, |id| js_str(&id)))
    }),
    ("tell", 2, |ctx, _, args| {
        let (method, params) = (str_arg(ctx, args, 0)?, str_arg(ctx, args, 1)?);
        if let Ok(params) = params.parse() {
            network(ctx, |n, ctx| n.script_tells(ctx, &method, params));
        }
        Ok(U)
    }),
    ("keep", 2, |ctx, _, args| {
        let id = str_arg(ctx, args, 0)?;
        if let Some(bytes) = nw_node::util::with_bytes(args.at(1), <[u8]>::to_vec) {
            network(ctx, |n, _| n.script_keeps(id, bytes));
        }
        Ok(U)
    }),
    ("request", 5, request),
    ("startWorker", 4, crate::worker::start),
    ("loadTimes", 0, |ctx, _, _| {
        let times = ctx.data::<Shared>().map(|s| s.loading.times.borrow().iter().map(|&t| t.into()).collect());
        Ok(ctx.new_array(times.unwrap_or_default()).into())
    }),
    ("closeWorker", 0, |ctx, _, _| {
        nw_node::event_loop::EventLoop::of(ctx).stop();
        Ok(U)
    }),
    // Runs a classic script: (url)
    ("run", 1, |ctx, _, args| {
        let url = str_arg(ctx, args, 0)?;
        let code = match crate::loader::read(ctx, &url) {
            Ok(c) => c,
            Err(e) => return Err(exception(ctx, "NetworkError", &format!("Failed to load '{url}': {e}"))),
        };
        ctx.eval(code.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&code), &url)
    }),
    ("import", 1, |ctx, _, args| {
        let url = str_arg(ctx, args, 0)?;
        Ok(ctx.import_module(&url, &url)?.into())
    }),
    // (element, to the screen instead of the svg)
    ("matrix", 2, |ctx, _, args| {
        let h = this_element(ctx, args.at(0))?;
        let screen = args.at(1).truthy();
        Ok(match h.s.svg_box(h.id) {
            Some(b) => matrix(ctx, if screen { b.screen } else { b.ctm }),
            None => Value::Null,
        })
    }),
    ("transform", 1, |ctx, _, args| {
        let v = str_arg(ctx, args, 0)?;
        Ok(matrix(ctx, nw_gfx::svg::parse_transform(&v)))
    }),
    // The length, or the point at a distance.
    ("outline", 2, |ctx, _, args| {
        let h = this_element(ctx, args.at(0))?;
        let Some(points) = outline(&h.s, h.id).map(|p| walk(&p)).filter(|p| !p.is_empty()) else { return Ok(Value::Null) };
        let total = points[points.len() - 1].0;
        if args.at(1).is_undefined() {
            return Ok(numbers(ctx, &[total]));
        }
        let d = (num(ctx, &args[1])? as f32).clamp(0.0, total);
        let i = points.partition_point(|p| p.0 < d);
        let (b, a) = (points[i], points[i.saturating_sub(1)]);
        let t = if b.0 > a.0 { (d - a.0) / (b.0 - a.0) } else { 1.0 };
        Ok(numbers(ctx, &[a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t]))
    }),
];

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    globals(ctx, if s.hooks.network.get().is_some() { &[] } else { &["socket"] });
    members(ctx, &s.proto("Document"), "xpath", "createExpression createNSResolver evaluate", "");
    members(ctx, &s.proto("Document"), "animate", "getAnimations", "timeline");
    members(ctx, &s.proto("HTMLCanvasElement"), "bitmap", "transferControlToOffscreen", "");
    members(ctx, &s.proto("Document"), "transition", "startViewTransition", "");
}

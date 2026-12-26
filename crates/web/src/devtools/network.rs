//! The Network panel: notes requests as they happen and tells the client a little later.

use super::frames::documents;
use super::{Answer, Devtools, text};
use crate::loader::Remote;
use crate::shared::*;
use nw_inspect::{Client, Json, json};
use nw_js::Context;
use nw_node::encoding::base64_encode;
use nw_node::http_client::{Headers, header};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

/// Contents kept for the client; the oldest go first.
const MAX_KEPT: usize = 64 << 20;

/// Requests of a page and the ones after it in the same window.
#[derive(Default)]
pub struct Network {
    on: Cell<bool>,
    events: RefCell<Vec<(String, Json)>>,
    kept: RefCell<VecDeque<(String, Vec<u8>)>>,
    /// The page itself, until there is a context for it
    document: RefCell<Option<(Request, Remote)>>,
}

/// A request without its answer
pub struct Request {
    id: String,
    url: String,
    kind: &'static str,
    start: f64,
}

/// Seconds, the same clock for everything a client gets
pub fn now() -> f64 {
    SystemTime::UNIX_EPOCH.elapsed().map_or(0.0, |d| d.as_secs_f64())
}

fn by_name(headers: &Headers) -> Json {
    let mut out = json!({});
    for (k, v) in headers {
        let v = match out[k].as_str() {
            Some(old) => format!("{old}\n{v}"),
            None => v.clone(),
        };
        out[k] = v.into();
    }
    out
}

impl Network {
    fn event(&self, method: &str, params: Json) {
        self.events.borrow_mut().push((format!("Network.{method}"), params));
    }
    /// Unique among all pages and frames
    fn fresh_id(&self) -> String {
        static COUNT: AtomicU64 = AtomicU64::new(1);
        format!("request.{}", COUNT.fetch_add(1, Ordering::Relaxed))
    }
    /// That of a frame listens if the one of the page around does.
    pub fn like(&self, outer: &Network) {
        self.on.set(outer.on.get());
    }
    /// Notes the request for the page itself. Clients know it by a given id.
    pub fn document_shown(&self, id: Option<String>) {
        let Some((mut r, a)) = self.document.take() else { return };
        r.id = id.unwrap_or(r.id);
        self.sent(&r);
        self.answered(&r, &a);
    }
    /// None if nobody wants to know.
    pub fn begin(&self, url: &str, kind: &'static str) -> Option<Request> {
        let shown = self.on.get() && !["data:", "blob:", "about:"].iter().any(|s| url.starts_with(s));
        let r = shown.then(|| Request { id: self.fresh_id(), url: url.into(), kind, start: now() })?;
        if kind != "Document" {
            self.sent(&r);
        }
        Some(r)
    }
    fn sent(&self, r: &Request) {
        let request = json!({ "url": r.url, "method": "GET", "headers": {} });
        self.event("requestWillBeSent", json!({ "requestId": r.id, "type": r.kind, "timestamp": r.start, "request": request, "initiator": { "type": if r.kind == "Document" { "other" } else { "parser" } } }));
    }
    pub fn end(&self, r: Option<Request>, answer: Result<&Remote, &String>) {
        let Some(r) = r else { return };
        match answer {
            Ok(a) if r.kind == "Document" => drop(self.document.replace(Some((r, a.clone())))),
            Ok(a) => self.answered(&r, a),
            Err(e) => self.event("loadingFailed", json!({ "requestId": r.id, "type": r.kind, "timestamp": now(), "errorText": e, "canceled": false })),
        }
    }
    fn answered(&self, r: &Request, a: &Remote) {
        let ty = header(&a.head.headers, "content-type").unwrap_or("");
        let (mime, charset) = ty.split_once(';').map_or((ty, ""), |(m, c)| (m, c.trim().strip_prefix("charset=").unwrap_or("")));
        let response = json!({ "url": a.url, "status": a.head.status, "statusText": a.head.reason, "headers": by_name(&a.head.headers), "mimeType": mime.trim(), "charset": charset });
        self.event("responseReceived", json!({ "requestId": r.id, "type": r.kind, "timestamp": now(), "response": response }));
        self.event("dataReceived", json!({ "requestId": r.id, "timestamp": now(), "dataLength": a.body.len(), "encodedDataLength": a.body.len() }));
        self.event("loadingFinished", json!({ "requestId": r.id, "timestamp": now(), "encodedDataLength": a.body.len() }));
        self.keep(r.id.clone(), a.body.clone());
    }
    fn keep(&self, id: String, bytes: Vec<u8>) {
        let mut kept = self.kept.borrow_mut();
        let mut size = bytes.len() + kept.iter().map(|k| k.1.len()).sum::<usize>();
        kept.push_back((id, bytes));
        while size > MAX_KEPT {
            size -= kept.pop_front().map_or(size, |k| k.1.len());
        }
    }
    fn kept(&self, id: &str) -> Result<Json, String> {
        let kept = self.kept.borrow();
        let (_, bytes) = kept.iter().find(|k| k.0 == id).ok_or("No data found for resource with given identifier")?;
        Ok(match std::str::from_utf8(bytes) {
            Ok(t) => json!({ "body": t, "base64Encoded": false }),
            Err(_) => json!({ "body": base64_encode(bytes, false), "base64Encoded": true }),
        })
    }

    // ------------------------------------------------------------ requests of scripts

    /// An id for a request, if somebody wants to know about it.
    pub fn script_begins(&self) -> Option<String> {
        self.on.get().then(|| self.fresh_id())
    }
    /// `params` lack what is the same for all requests of a script.
    pub fn script_tells(&self, ctx: &mut Context, method: &str, mut params: Json) {
        params["timestamp"] = now().into();
        if matches!(method, "requestWillBeSent" | "webSocketCreated") {
            params["initiator"] = match Client::of(ctx) {
                Some(c) => json!({ "type": "script", "stack": c.stack(ctx) }),
                // In a frame
                None => json!({ "type": "script" }),
            };
        }
        self.event(method, params);
    }
    pub fn script_keeps(&self, id: String, bytes: Vec<u8>) {
        if self.on.get() {
            self.keep(id, bytes);
        }
    }
}

impl Devtools {
    pub fn network(&self, s: &Rc<Shared>, name: &str, p: &Json) -> Option<Answer> {
        let n = s.hooks.network.get()?;
        let all = documents(s);
        let networks = || all.iter().filter_map(|d| d.0.hooks.network.get());
        let kept = |id: &str| networks().map(|n| n.kept(id)).reduce(|a, b| a.or(b)).unwrap_or_else(|| n.kept(id));
        Some(match name {
            "enable" => {
                networks().for_each(|n| n.on.set(true));
                Ok(json!({}))
            }
            "disable" => {
                all.iter().for_each(|(s, d)| d.stop_network(s));
                Ok(json!({}))
            }
            "getResponseBody" => text(p, "requestId").and_then(kept),
            "getRequestPostData" => {
                let body = text(p, "requestId").and_then(|id| kept(&format!("{id} sent")));
                body.map(|b| json!({ "postData": b["body"], "base64Encoded": b["base64Encoded"] }))
            }
            // For source maps. The front end reads remote ones itself after an error.
            "loadNetworkResource" => (|| {
                let url = text(p, "url")?;
                if crate::loader::is_remote(url) {
                    return Err("Only for local files".into());
                }
                Ok(json!({ "resource": match crate::loader::fetch(&s.hooks, url) {
                    Ok(bytes) => {
                        let id = n.fresh_id();
                        n.keep(id.clone(), bytes);
                        json!({ "success": true, "httpStatusCode": 200, "stream": id, "headers": {} })
                    }
                    Err(e) => json!({ "success": false, "netErrorName": e, "httpStatusCode": 404 }),
                } }))
            })(),
            _ => return None,
        })
    }
    /// Streams, which `loadNetworkResource` made and which have a single piece.
    pub fn io(&self, s: &Rc<Shared>, name: &str, p: &Json) -> Option<Answer> {
        let n = s.hooks.network.get()?;
        Some(text(p, "handle").and_then(|id| match name {
            "read" => {
                let r = n.kept(id)?;
                n.kept.borrow_mut().iter_mut().filter(|k| k.0 == id).for_each(|k| k.1.clear());
                let eof = r["body"] == "";
                Ok(json!({ "data": r["body"], "base64Encoded": r["base64Encoded"], "eof": eof }))
            }
            "close" => {
                n.kept.borrow_mut().retain(|k| k.0 != id);
                Ok(json!({}))
            }
            _ => Err("Unknown method".into()),
        }))
    }
    pub fn stop_network(&self, s: &Shared) {
        if let Some(n) = s.hooks.network.get() {
            n.on.set(false);
            drop((n.events.take(), n.kept.take(), n.document.take()));
        }
    }
    /// The page that `document` was asked for has a context now.
    pub fn network_started(&self, s: &Rc<Shared>, c: &Client) {
        let Some(n) = s.hooks.network.get() else { return };
        // Of the old page, which can no longer be told apart.
        n.events.take();
        // This is how clients know which one is the page.
        n.document_shown(Some(self.loader_id(c)));
        self.flush_network(s, c);
    }
    pub fn flush_network(&self, s: &Rc<Shared>, c: &Client) {
        let Some(n) = s.hooks.network.get() else { return };
        for (method, mut p) in n.events.take() {
            p["loaderId"] = self.loader_id(c).into();
            p["frameId"] = self.frame_id(s, c).into();
            if method == "Network.requestWillBeSent" {
                p["documentURL"] = s.location.href().into();
                if p["initiator"]["type"] == "parser" {
                    p["initiator"]["url"] = p["documentURL"].clone();
                }
                p["wallTime"] = p["timestamp"].clone();
                p["redirectHasExtraInfo"] = false.into();
                p["request"]["initialPriority"] = "High".into();
                p["request"]["referrerPolicy"] = "strict-origin-when-cross-origin".into();
            }
            if method == "Network.responseReceived" {
                p["hasExtraInfo"] = false.into();
                let r = &mut p["response"];
                let secure = r["url"].as_str().is_some_and(|u| !u.starts_with("http:"));
                r["securityState"] = if secure { "secure" } else { "insecure" }.into();
                r["connectionReused"] = false.into();
                r["connectionId"] = 0.into();
                r["encodedDataLength"] = 0.into();
            }
            c.event(&method, p);
        }
    }
}

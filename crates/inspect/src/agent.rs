//! Answers a client's requests about one context.

use crate::console::Logged;
use crate::debugger::{Pause, Scripts};
use crate::domains::Domains;
use crate::remote::{Fail, Held, Style, fail};
use crate::server::{In, Out};
use crate::{Session, TargetState};
use nw_js::debug::Debugging;
use nw_js::promise::PromiseState;
use nw_js::{Args, Context, JsResult, JsStr, Kind, Object, Value};
use serde_json::{Value as Json, json};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

/// Name of what the user runs in the console
pub(crate) const CONSOLE: &str = "<console>";
/// Name of other code that comes from the client, which is not debugged.
pub(crate) const CLIENT: &str = "<client>";

/// None: the answer follows later.
pub(crate) type Reply = Result<Option<Json>, Fail>;

pub(crate) struct Agent {
    pub target: Rc<TargetState>,
    pub debugging: OnceCell<Rc<Debugging>>,
    /// Id of the context
    pub id: u64,
    /// Values a client has ids for, each with its group
    pub held: RefCell<HashMap<u64, (Held, String)>>,
    pub scripts: RefCell<Scripts>,
    /// While execution is stopped
    pub pause: RefCell<Option<Pause>>,
    pub logged: RefCell<VecDeque<Logged>>,
    pub logging: Cell<bool>,
    /// The next stop is the one at the start.
    pub starting: Cell<bool>,
}

pub(crate) fn agent(ctx: &Context) -> Option<Rc<Agent>> {
    ctx.data::<Agent>()
}

/// Handles everything in the inbox.
pub(crate) fn handle_messages(ctx: &mut Context) {
    if let Some(a) = agent(ctx) {
        while let Some(m) = a.target.shared.pop() {
            a.handle(ctx, m);
        }
    }
}

impl Agent {
    pub fn start(ctx: &mut Context, target: &Rc<TargetState>) {
        let a = Rc::new(Agent {
            target: target.clone(),
            debugging: OnceCell::new(),
            id: target.fresh_id(),
            held: RefCell::default(),
            scripts: RefCell::default(),
            pause: RefCell::default(),
            logged: RefCell::default(),
            logging: Cell::default(),
            starting: Cell::default(),
        });
        let d = ctx.attach_debugger(a.clone(), target.shared.attention.clone());
        let _ = a.debugging.set(d);
        ctx.set_data(a.clone());
        a.apply();
        a.watch_console(ctx);
        let session = target.session.borrow();
        if session.runtime {
            a.send(&session, "Runtime.executionContextsCleared", json!({}));
            a.announce_context(&session);
        }
    }
    pub fn session(&self) -> std::cell::Ref<'_, Session> {
        self.target.session.borrow()
    }
    /// Makes the engine follow the session.
    fn apply(&self) {
        let Some(d) = self.debugging.get() else { return };
        let s = self.session();
        d.enabled.set(s.debugger);
        d.exceptions.set(s.exceptions);
    }
    /// Sends an event.
    pub fn send(&self, s: &Session, method: &str, params: Json) {
        self.send_raw(s, json!({ "method": method, "params": params }));
    }
    pub fn event(&self, method: &str, params: Json) {
        self.send(&self.session(), method, params);
    }
    fn send_raw(&self, s: &Session, m: Json) {
        if let Some((_, out)) = &s.client {
            // Fails when the client is gone, of which a message will tell.
            let _ = out.send(Out::Text(m.to_string()));
        }
    }
    pub fn respond(&self, id: &Json, r: Result<Json, Fail>) {
        let m = match r {
            Ok(r) => json!({ "id": id, "result": r }),
            Err(Fail(code, message)) => json!({ "id": id, "error": { "code": code, "message": message } }),
        };
        self.send_raw(&self.session(), m);
    }

    pub fn handle(self: &Rc<Self>, ctx: &mut Context, m: In) {
        let current = self.session().client.as_ref().map(|c| c.0);
        match m {
            In::Connect(id, out) => {
                self.end_session(ctx);
                eprintln!("Debugger attached.");
                self.target.session.borrow_mut().client = Some((id, out));
            }
            In::Disconnect(id) if current == Some(id) => self.end_session(ctx),
            In::Message(id, text) if current == Some(id) => {
                let Ok(m) = serde_json::from_str::<Json>(&text) else { return };
                let method = m["method"].as_str().unwrap_or("");
                let r = self.call(ctx, &m["id"], method, &m["params"]);
                if let Some(r) = r.transpose() {
                    self.respond(&m["id"], r);
                }
            }
            _ => {}
        }
    }
    fn end_session(&self, ctx: &Context) {
        if let Some(d) = Domains::of(ctx) {
            d.detached();
        }
        let old = self.target.session.take();
        if let Some((_, out)) = old.client {
            let _ = out.send(Out::Close);
        }
        self.held.take();
        self.apply();
        self.update_breakpoints();
        if let Some(p) = &mut *self.pause.borrow_mut() {
            p.go = Some(nw_js::debug::Go::Run);
        }
    }
    pub fn wait_for_client(self: &Rc<Self>, ctx: &mut Context) {
        while !self.session().run {
            let m = self.target.shared.wait();
            self.handle(ctx, m);
        }
        if let Some(d) = self.debugging.get() {
            self.starting.set(true);
            d.pause();
        }
    }

    fn call(self: &Rc<Self>, ctx: &mut Context, id: &Json, method: &str, p: &Json) -> Reply {
        let empty = || Ok(Some(json!({})));
        let Some((domain, name)) = method.split_once('.') else { return Err(unknown(method)) };
        match name {
            "enable" => drop(self.target.session.borrow_mut().domains.insert(domain.into())),
            "disable" => drop(self.target.session.borrow_mut().domains.remove(domain)),
            _ => {}
        }
        if let Some(r) = self.others(ctx, method, p) {
            return r.map(Some);
        }
        match (domain, name) {
            ("Runtime", "enable") => {
                self.target.session.borrow_mut().runtime = true;
                self.announce_context(&self.session());
                self.replay_log(ctx);
                empty()
            }
            ("Runtime", "disable") => {
                self.target.session.borrow_mut().runtime = false;
                empty()
            }
            ("Runtime", "runIfWaitingForDebugger") => {
                self.target.session.borrow_mut().run = true;
                empty()
            }
            ("Runtime", "evaluate") => self.evaluate(ctx, id, p),
            ("Runtime", "callFunctionOn") => self.call_function(ctx, id, p),
            ("Runtime", "awaitPromise") => {
                let v = self.value(ctx, p["promiseObjectId"].as_str())?;
                self.finish(ctx, id, Ok(v), &Style::of(p), true)
            }
            ("Runtime", "compileScript") => {
                let source = p["expression"].as_str().unwrap_or("");
                Ok(Some(match ctx.parse_only(source.as_bytes(), false) {
                    Ok(()) => json!({}),
                    Err(e) => json!({ "exceptionDetails": self.exception(ctx, &e, "Uncaught", &Style::default()) }),
                }))
            }
            ("Runtime", "getProperties") => self.properties(ctx, p).map(Some),
            ("Runtime", "releaseObject") => {
                if let Some(i) = p["objectId"].as_str().and_then(|i| self.parse_id(i)) {
                    self.held.borrow_mut().remove(&i);
                }
                empty()
            }
            ("Runtime", "releaseObjectGroup") => {
                self.release_group(p["objectGroup"].as_str().unwrap_or(""));
                empty()
            }
            ("Runtime", "globalLexicalScopeNames") => {
                let names: Vec<_> = ctx.global_lexicals().iter().map(|v| v.name.to_string()).collect();
                Ok(Some(json!({ "names": names })))
            }
            ("Runtime", "discardConsoleEntries") | ("Log", "clear") => {
                self.logged.take();
                empty()
            }
            ("Runtime", "getIsolateId") => Ok(Some(json!({ "id": self.target.shared.id }))),
            ("Debugger", _) => {
                let r = self.debugger_call(ctx, id, name, p);
                self.apply();
                r
            }
            ("Page", "getResourceTree") => {
                let url = crate::lock(&self.target.shared.about).1.clone();
                Ok(Some(json!({ "frameTree": {
                    "frame": { "id": self.target.shared.id, "loaderId": self.id.to_string(), "url": url, "domainAndRegistry": "",
                        "securityOrigin": "", "mimeType": "text/html" },
                    "resources": [],
                } })))
            }
            ("Page", "reload") => match ctx.eval(b"location.reload()", CLIENT) {
                Ok(_) => empty(),
                Err(e) => Err(fail(ctx.describe_error(&e))),
            },
            ("Schema", "getDomains") => Ok(Some(json!({ "domains": [
                { "name": "Runtime", "version": "1.3" },
                { "name": "Debugger", "version": "1.3" },
            ] }))),
            // Front ends set up far more than they need, and wait for the answers.
            (_, "enable" | "disable" | "notifyWhenWaitingForDisconnect") => empty(),
            _ if name.starts_with("set") => empty(),
            _ => Err(unknown(method)),
        }
    }

    pub fn announce_context(&self, s: &Session) {
        let (title, url) = crate::lock(&self.target.shared.about).clone();
        self.send(s, "Runtime.executionContextCreated", json!({ "context": {
            "id": self.id,
            "origin": url,
            "name": title,
            "uniqueId": format!("{}.{}", self.target.shared.id, self.id),
            "auxData": self.context_data(),
        } }));
    }
    pub fn context_data(&self) -> Json {
        json!({ "isDefault": true, "type": "default", "frameId": self.target.shared.id })
    }

    // ------------------------------------------------------------ running code

    fn evaluate(self: &Rc<Self>, ctx: &mut Context, id: &Json, p: &Json) -> Reply {
        let source = p["expression"].as_str().ok_or_else(|| fail("expression expected"))?;
        let style = Style::of(p);
        if p["throwOnSideEffect"] == true {
            return self.side_effect(ctx, &style);
        }
        let repl = p["replMode"] == true;
        let (source, wrapped) = if repl { allow_await(ctx, source) } else { (source.to_string(), false) };
        let r = self.quietly(p, || ctx.eval(source.as_bytes(), CONSOLE));
        self.finish(ctx, id, r, &style, wrapped || p["awaitPromise"] == true)
    }
    /// Evaluating without side effects, which clients do while the user types, is not possible.
    pub fn side_effect(&self, ctx: &mut Context, style: &Style) -> Reply {
        let e = ctx.new_error(nw_js::I::EvalErrorP, "Possible side-effect in debug-evaluate").into();
        self.outcome(ctx, Err(e), style).map(Some)
    }
    /// Without stopping at exceptions if the request asks for that.
    fn quietly<R>(&self, p: &Json, f: impl FnOnce() -> R) -> R {
        let Some(d) = self.debugging.get().filter(|_| p["silent"] == true) else { return f() };
        let old = d.exceptions.take();
        let r = f();
        d.exceptions.set(old);
        r
    }
    fn call_function(self: &Rc<Self>, ctx: &mut Context, id: &Json, p: &Json) -> Reply {
        let source = p["functionDeclaration"].as_str().ok_or_else(|| fail("functionDeclaration expected"))?;
        let mut style = Style::of(p);
        let mut this = ctx.global().into();
        if let Some(o) = p["objectId"].as_str() {
            this = self.value(ctx, Some(o))?;
            if p["objectGroup"].is_null() {
                style.group = self.group_of(o);
            }
        }
        if p["throwOnSideEffect"] == true {
            return self.side_effect(ctx, &style);
        }
        let mut args = Vec::new();
        for a in p["arguments"].as_array().into_iter().flatten() {
            args.push(self.argument(ctx, a)?);
        }
        let r = self.quietly(p, || {
            let f = ctx.eval(format!("({source}\n)").as_bytes(), CLIENT)?;
            ctx.call(&f, &this, &args)
        });
        self.finish(ctx, id, r, &style, p["awaitPromise"] == true)
    }
    /// Answers request `id` with the result, once it is there.
    pub fn finish(self: &Rc<Self>, ctx: &mut Context, id: &Json, r: JsResult<Value>, style: &Style, wait: bool) -> Reply {
        let promise = match &r {
            Ok(Value::Object(o)) if wait && matches!(o.kind(), Kind::Promise(_)) => o.clone(),
            _ => return self.outcome(ctx, r, style).map(Some),
        };
        // Can be answered right away even while no jobs run, as during a pause.
        match ctx.promise_state(&promise) {
            Some((PromiseState::Fulfilled, v)) => return self.outcome(ctx, Ok(v), style).map(Some),
            Some((PromiseState::Rejected, _)) | Some((PromiseState::Pending, _)) | None => {}
        }
        let then = |ok: bool| -> Object {
            let (agent, id, style) = (Rc::downgrade(self), id.clone(), style.clone());
            ctx.new_closure("", 1, move |ctx, _, args| {
                if let Some(a) = agent.upgrade() {
                    let v = args.at(0).clone();
                    let r = a.outcome(ctx, if ok { Ok(v) } else { Err(v) }, &style);
                    a.respond(&id, r);
                }
                Ok(Value::Undefined)
            })
        };
        let (ok, err) = (then(true), then(false));
        ctx.promise_then(&promise, Some(ok), Some(err));
        Ok(None)
    }
    /// The answer to anything that ran code.
    pub fn outcome(&self, ctx: &mut Context, r: JsResult<Value>, style: &Style) -> Result<Json, Fail> {
        match r {
            Ok(v) => Ok(json!({ "result": self.remote(ctx, &v, style)? })),
            Err(e) => {
                let e2 = self.exception(ctx, &e, "Uncaught", style);
                Ok(json!({ "result": e2["exception"], "exceptionDetails": e2 }))
            }
        }
    }
    /// `ExceptionDetails` for a thrown value
    pub fn exception(&self, ctx: &mut Context, e: &Value, text: &str, style: &Style) -> Json {
        let described = ctx.describe_error(e);
        let (url, line, col) = first_place(&described).unwrap_or(("", 1, 1));
        let script = self.scripts.borrow().by_url(url).map(|i| i.to_string());
        let style = Style { by_value: false, ..style.clone() };
        json!({
            "exceptionId": self.target.fresh_id(),
            "text": text,
            "lineNumber": line - 1,
            "columnNumber": col - 1,
            "scriptId": script,
            "url": url,
            "executionContextId": self.id,
            "exception": self.remote(ctx, e, &style).unwrap_or_default(),
        })
    }
}

pub(crate) fn unknown(method: &str) -> Fail {
    Fail(-32601, format!("'{method}' wasn't found"))
}

/// Top-level `await` for the console. Returns whether it had to wrap the code in a function.
fn allow_await(ctx: &mut Context, source: &str) -> (String, bool) {
    if !source.contains("await") || ctx.parse_only(source.as_bytes(), false).is_ok() {
        return (source.into(), false);
    }
    for s in [format!("(async () => (\n{source}\n))()"), format!("(async () => {{\n{source}\n}})()")] {
        if ctx.parse_only(s.as_bytes(), false).is_ok() {
            return (s, true);
        }
    }
    (source.into(), false)
}

/// File, line and column of the first frame of a stack trace
fn first_place(stack: &str) -> Option<(&str, u32, u32)> {
    let line = stack.lines().find_map(|l| l.trim_start().strip_prefix("at "))?;
    let place = line.strip_suffix(')').and_then(|l| l.split_once(" (")).map_or(line, |l| l.1);
    let (rest, col) = place.rsplit_once(':')?;
    let (file, line) = rest.rsplit_once(':')?;
    Some((file, line.parse().ok().filter(|n| *n > 0)?, col.parse().ok().filter(|n| *n > 0)?))
}

pub(crate) fn js(s: &str) -> Value {
    JsStr::from(s).into()
}

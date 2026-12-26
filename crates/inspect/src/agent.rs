//! Answers a client's requests about a program or page, whose frames have contexts of their own.

use crate::console::Logged;
use crate::debugger::{Pause, Scripts};
use crate::domains::{Domains, Frame};
use crate::remote::{Fail, Held, Style, fail};
use crate::server::{In, Out};
use crate::{Session, TargetState};
use nw_js::debug::Debugging;
use nw_js::promise::PromiseState;
use nw_js::{Args, Context, JsResult, JsStr, Kind, Object, Realm, Value};
use serde_json::{Value as Json, json};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

/// Name of what the user runs in the console
pub(crate) const CONSOLE: &str = "<console>";
/// Name of other code that comes from the client, which is not debugged.
pub(crate) const CLIENT: &str = "<client>";

/// None: the answer follows later.
pub(crate) type Reply = Result<Option<Json>, Fail>;

pub(crate) struct Agent {
    pub target: Rc<TargetState>,
    /// Id of the context of the program or page
    pub id: u64,
    worlds: RefCell<Vec<Weak<World>>>,
    /// Values a client has ids for
    pub held: RefCell<HashMap<u64, Kept>>,
    pub scripts: RefCell<Scripts>,
    /// While execution is stopped
    pub pause: RefCell<Option<Pause>>,
    pub logged: RefCell<VecDeque<Logged>>,
    pub logging: Cell<bool>,
    /// To stop at the next statement in any context
    pub stopping: Cell<bool>,
    /// The next stop is the one at the start.
    pub starting: Cell<bool>,
}

pub(crate) struct Kept {
    pub value: Held,
    pub group: String,
    pub context: u64,
}

/// A context that is debugged: the one of the program or page, or of a frame. Goes with it.
pub(crate) struct World {
    pub id: u64,
    pub agent: Rc<Agent>,
    realm: Weak<Realm>,
    debugging: Rc<Debugging>,
    frame: Option<Frame>,
}
impl Drop for World {
    fn drop(&mut self) {
        self.agent.forget(self);
    }
}
impl World {
    fn describe(&self) -> Json {
        let id = self.frame.as_ref().map_or(&self.agent.target.shared.id, |f| &f.id);
        json!({ "isDefault": true, "type": "default", "frameId": id })
    }
}

pub(crate) fn agent(ctx: &Context) -> Option<Rc<Agent>> {
    ctx.data::<World>().map(|w| w.agent.clone())
}

/// The document of a context has ended, although scripts of others may still have a hold of it.
pub fn leave(ctx: &Context) {
    if let Some(w) = ctx.data::<World>() {
        w.agent.forget(&w);
    }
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
    /// Debugs the context of a program or page, in place of the one before it.
    pub fn start(ctx: &mut Context, target: &Rc<TargetState>) {
        let id = target.fresh_id();
        let a = Rc::new(Agent {
            target: target.clone(),
            id,
            worlds: RefCell::default(),
            held: RefCell::default(),
            scripts: RefCell::default(),
            pause: RefCell::default(),
            logged: RefCell::default(),
            logging: Cell::default(),
            stopping: Cell::default(),
            starting: Cell::default(),
        });
        *target.agent.borrow_mut() = Rc::downgrade(&a);
        if a.session().runtime {
            a.event("Runtime.executionContextsCleared", json!({}));
        }
        a.enter(ctx, id, None);
    }
    /// Debugs the context of a frame too.
    pub fn join(self: &Rc<Self>, ctx: &mut Context, frame: Frame) {
        self.enter(ctx, self.target.fresh_id(), Some(frame));
    }
    fn enter(self: &Rc<Self>, ctx: &mut Context, id: u64, frame: Option<Frame>) {
        let debugging = ctx.attach_debugger(self.clone(), self.target.shared.attention.clone());
        let world = Rc::new(World { id, agent: self.clone(), realm: Rc::downgrade(ctx.home()), debugging, frame });
        self.worlds.borrow_mut().push(Rc::downgrade(&world));
        ctx.set_data(world.clone());
        self.apply();
        self.watch_console(ctx);
        if self.session().runtime {
            self.announce(&world);
        }
    }
    /// The context of a frame is gone, or no longer the one of its frame.
    fn forget(&self, w: &World) {
        if w.frame.is_none() || self.worlds.borrow_mut().extract_if(.., |x| std::ptr::eq(x.as_ptr(), w)).count() == 0 {
            return;
        }
        if self.session().runtime {
            self.event("Runtime.executionContextDestroyed", json!({ "executionContextId": w.id, "executionContextUniqueId": self.unique_id(w.id) }));
        }
        self.scripts.borrow_mut().forget(w.id);
        // Dropped only when nothing is borrowed, as that may free objects.
        let held: Vec<_> = self.held.borrow_mut().extract_if(|_, k| k.context == w.id).collect();
        let (logged, rest): (VecDeque<_>, _) = self.logged.take().into_iter().partition(|l| l.context == w.id);
        self.logged.replace(rest);
        drop((held, logged));
    }
    fn worlds(&self) -> Vec<Rc<World>> {
        self.worlds.borrow().iter().filter_map(Weak::upgrade).collect()
    }
    /// The realm of a context
    pub fn realm(&self, context: u64) -> Result<Rc<Realm>, Fail> {
        let world = self.worlds().into_iter().find(|w| w.id == context);
        world.and_then(|w| w.realm.upgrade()).ok_or_else(|| fail("Cannot find context with specified id"))
    }
    /// Id of the context whose code runs
    pub fn context(&self, ctx: &Context) -> u64 {
        ctx.data::<World>().map_or(self.id, |w| w.id)
    }
    /// The context a request is about: the one it names, or that of the object or call it names.
    fn concerned(&self, p: &Json) -> u64 {
        let number = |s: &str| s.parse::<u64>().ok();
        let named = || p["contextId"].as_u64().or(p["executionContextId"].as_u64());
        let unique = || number(p["uniqueContextId"].as_str()?.rsplit_once('.')?.1);
        let object = || number(p["objectId"].as_str().or(p["promiseObjectId"].as_str())?.split_once('.')?.0);
        let call = || self.context_of(&self.frame(p).ok()?.source);
        named().or_else(unique).or_else(object).or_else(call).unwrap_or(self.id)
    }
    pub fn session(&self) -> std::cell::Ref<'_, Session> {
        self.target.session.borrow()
    }
    /// Makes the engine follow the session.
    fn apply(&self) {
        let s = self.session();
        for w in self.worlds() {
            w.debugging.enabled.set(s.debugger);
            w.debugging.exceptions.set(s.exceptions);
        }
    }
    /// Stops at the next statement.
    pub fn stop_soon(&self) {
        self.stopping.set(true);
        self.worlds().iter().for_each(|w| w.debugging.pause());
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
            out(Out::Text(m.to_string()));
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
    fn end_session(&self, ctx: &mut Context) {
        if let Ok(page) = self.realm(self.id)
            && let Some(d) = ctx.with_realm(&page, |ctx| Domains::of(ctx))
        {
            d.detached();
        }
        let old = self.target.session.take();
        if let Some((_, out)) = old.client {
            out(Out::Close);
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
        self.starting.set(true);
        self.stop_soon();
    }

    fn call(self: &Rc<Self>, ctx: &mut Context, id: &Json, method: &str, p: &Json) -> Reply {
        let Some((domain, name)) = method.split_once('.') else { return Err(unknown(method)) };
        match name {
            "enable" => drop(self.target.session.borrow_mut().domains.insert(domain.into())),
            "disable" => drop(self.target.session.borrow_mut().domains.remove(domain)),
            _ => {}
        }
        // These know about frames themselves.
        let page = self.realm(self.id)?;
        if let Some(r) = ctx.with_realm(&page, |ctx| self.others(ctx, method, p)) {
            return r.map(Some);
        }
        let realm = self.realm(self.concerned(p))?;
        ctx.with_realm(&realm, |ctx| self.answer(ctx, id, (domain, name), p))
    }
    /// With the context the request is about.
    fn answer(self: &Rc<Self>, ctx: &mut Context, id: &Json, method: (&str, &str), p: &Json) -> Reply {
        let empty = || Ok(Some(json!({})));
        match method {
            ("Runtime", "enable") => {
                self.target.session.borrow_mut().runtime = true;
                self.worlds().iter().for_each(|w| self.announce(w));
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
            ("Debugger", name) => {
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
            (_, name) if name.starts_with("set") => empty(),
            (domain, name) => Err(unknown(&format!("{domain}.{name}"))),
        }
    }

    fn announce(&self, w: &World) {
        let page = || crate::lock(&self.target.shared.about).clone();
        let (title, url) = w.frame.as_ref().map_or_else(page, |f| (String::new(), f.url.clone()));
        self.event("Runtime.executionContextCreated", json!({ "context": {
            "id": w.id,
            "origin": url,
            "name": title,
            "uniqueId": self.unique_id(w.id),
            "auxData": w.describe(),
        } }));
    }
    fn unique_id(&self, context: u64) -> String {
        format!("{}.{context}", self.target.shared.id)
    }
    /// What clients get to know about a context besides its id
    pub fn context_data(&self, context: u64) -> Json {
        self.worlds().iter().find(|w| w.id == context).map(|w| w.describe()).unwrap_or_default()
    }

    // ------------------------------------------------------------ running code

    fn evaluate(self: &Rc<Self>, ctx: &mut Context, id: &Json, p: &Json) -> Reply {
        let source = p["expression"].as_str().ok_or_else(|| fail("expression expected"))?;
        let style = Style::of(p);
        if p["throwOnSideEffect"] == true {
            return self.side_effect(ctx, &style);
        }
        let repl = p["replMode"] == true;
        let (source, wrapped) = if repl { allow_await(source) } else { (source.to_string(), false) };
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
        if p["silent"] != true {
            return f();
        }
        let set = |e| std::mem::replace(&mut self.target.session.borrow_mut().exceptions, e);
        let old = set(Default::default());
        self.apply();
        let r = f();
        set(old);
        self.apply();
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
            "executionContextId": self.context(ctx),
            "exception": self.remote(ctx, e, &style).unwrap_or_default(),
        })
    }
}

pub(crate) fn unknown(method: &str) -> Fail {
    Fail(-32601, format!("'{method}' wasn't found"))
}

/// Top-level `await` for the console. Returns whether it had to wrap the code in a function.
fn allow_await(source: &str) -> (String, bool) {
    nw_node::repl::with_await(source).map_or_else(|| (source.into(), false), |s| (s, true))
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

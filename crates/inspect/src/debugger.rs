//! The `Debugger` domain: scripts, breakpoints, stepping and call frames.

use crate::agent::{Agent, CONSOLE, Reply, unknown};
use crate::remote::{Fail, Held, Style, fail, function_name};
use nw_js::debug::{CallFrame, Debugger, FrameScope, Go, PauseOn, Stop, Variable};
use nw_js::{Context, JsStr, ScopeKind, Source, Value};
use ring::digest;
use serde_json::{Value as Json, json};
use std::rc::Rc;

pub(crate) struct Breakpoint {
    place: Place,
    line: u32,
    col: u32,
    condition: String,
}
/// Where a breakpoint is; applies to scripts that load later, too.
enum Place {
    Url(String),
    Pattern(String),
    Hash(String),
    Script(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BeforeScript {
    All,
    WithSourceMap,
}

struct Script {
    source: Rc<Source>,
    id: u64,
    context: u64,
    url: String,
    source_map: String,
    hash: String,
    /// Offsets with the ids of breakpoints
    breaks: Vec<(u32, String)>,
    /// Matches a pattern of `setBlackboxPatterns`
    ignored: bool,
}

#[derive(Default)]
pub(crate) struct Scripts {
    list: Vec<Script>,
    /// Script id and offset of `continueToLocation`
    temporary: Option<(u64, u32)>,
}

pub(crate) struct Pause {
    frames: Vec<Rc<CallFrame>>,
    /// Distinguishes the call frames of this stop.
    id: u64,
    /// How to go on, once decided
    pub go: Option<Go>,
}

const PAUSE_GROUP: &str = "backtrace";

impl Scripts {
    pub fn forget(&mut self, context: u64) {
        self.list.retain(|s| s.context != context);
    }
    pub fn by_url(&self, url: &str) -> Option<u64> {
        let known = url_of(url);
        self.list.iter().rev().find(|s| s.url == known || s.source.name == url).map(|s| s.id)
    }
    fn by_id(&self, id: &Json) -> Result<&Script, Fail> {
        let id = id.as_str().and_then(|i| i.parse::<u64>().ok());
        self.list.iter().find(|s| Some(s.id) == id).ok_or_else(|| fail("No script for id"))
    }
    fn by_source(&self, source: &Rc<Source>) -> Option<&Script> {
        self.list.iter().rev().find(|s| Rc::ptr_eq(&s.source, source))
    }
}

/// Clients want files as URLs.
fn url_of(name: &str) -> String {
    if !name.starts_with('/') {
        return name.into();
    }
    let mut url = String::from("file://");
    for b in name.bytes() {
        match b {
            b'%' | b'#' | b'?' | b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}' | 0..=b' ' | 0x7F.. => {
                url += &format!("%{b:02X}");
            }
            _ => url.push(b as char),
        }
    }
    url
}

/// The value of a comment like `//# sourceMappingURL=...` in the last lines
fn magic_comment(text: &[u8], name: &str) -> String {
    let lines = text.rsplit(|b| *b == b'\n').filter(|l| !l.trim_ascii().is_empty()).take(4);
    let value = lines.filter_map(|l| {
        let l = l.trim_ascii().strip_prefix(b"//")?;
        l.strip_prefix(b"#").or(l.strip_prefix(b"@"))?.trim_ascii().strip_prefix(name.as_bytes())?.strip_prefix(b"=")
    });
    value.map(|v| String::from_utf8_lossy(v.trim_ascii()).into_owned()).next().unwrap_or_default()
}

fn matches(pattern: &str, text: &str) -> bool {
    let (pattern, text): (Vec<u16>, Vec<u16>) = (pattern.encode_utf16().collect(), text.encode_utf16().collect());
    let Ok(r) = nw_regexp::Regex::compile(&pattern, "") else { return false };
    let mut steps = 0;
    // Gives up on patterns that take forever.
    let mut stop = || {
        steps += 1;
        steps > 100
    };
    matches!(r.exec(nw_regexp::Input::Utf16(&text), 0, &mut stop), Ok(Some(_)))
}

fn position(p: &Json) -> (u32, u32) {
    let n = |k: &str| p[k].as_u64().unwrap_or(0) as u32;
    (n("lineNumber"), n("columnNumber"))
}

impl Script {
    /// Where execution stops for a 0-based line and column
    fn stop_at(&self, (line, col): (u32, u32)) -> Option<u32> {
        let at = self.source.offset(line + 1, col + 1);
        self.source.stops().into_iter().find(|s| *s >= at)
    }
    fn location(&self, pos: u32) -> Json {
        let (line, col) = self.source.line_col(pos);
        json!({ "scriptId": self.id.to_string(), "lineNumber": line - 1, "columnNumber": col - 1 })
    }
    fn is_place(&self, p: &Place) -> bool {
        match p {
            Place::Url(u) => *u == self.url,
            Place::Pattern(r) => matches(r, &self.url),
            Place::Hash(h) => *h == self.hash,
            Place::Script(id) => *id == self.id.to_string(),
        }
    }
    fn resolve(&mut self, id: &str, b: &Breakpoint) -> Option<Json> {
        if !self.is_place(&b.place) {
            return None;
        }
        let pos = self.stop_at((b.line, b.col))?;
        self.breaks.push((pos, id.into()));
        Some(self.location(pos))
    }
    fn arm(&self, temporary: Option<(u64, u32)>) {
        let own = temporary.filter(|t| t.0 == self.id).map(|t| t.1);
        self.source.set_breakpoints(self.breaks.iter().map(|b| b.0).chain(own).collect());
    }
}

impl Debugger for Agent {
    fn wants(&self, name: &str) -> bool {
        name == CONSOLE || !(name.starts_with("node:") || name.starts_with("newww") || name.starts_with(['<', '[']))
    }

    fn compiled(&self, ctx: &mut Context, source: &Rc<Source>) {
        let visible = source.visible();
        let text = &source.text[visible.start as usize..visible.end as usize];
        let own_url = magic_comment(text, "sourceURL");
        let mut script = Script {
            source: source.clone(),
            id: self.target.fresh_id(),
            context: self.context(ctx),
            url: match (own_url.is_empty(), source.is_eval) {
                (false, _) => own_url,
                (_, true) => String::new(),
                _ if source.name == CONSOLE => String::new(),
                _ => url_of(&source.name),
            },
            source_map: magic_comment(text, "sourceMappingURL"),
            hash: digest::digest(&digest::SHA256, text).as_ref().iter().map(|b| format!("{b:02x}")).collect(),
            breaks: Vec::new(),
            ignored: false,
        };
        let s = self.session();
        script.ignored = s.ignored.iter().any(|p| matches(p, &script.url));
        if s.debugger {
            self.send(&s, "Debugger.scriptParsed", self.describe_script(&script));
        }
        for (id, b) in &s.breakpoints {
            if let Some(location) = script.resolve(id, b) {
                self.send(&s, "Debugger.breakpointResolved", json!({ "breakpointId": id, "location": location }));
            }
        }
        script.arm(None);
        let stop = s.debugger && match s.before_scripts {
            Some(BeforeScript::All) => true,
            Some(BeforeScript::WithSourceMap) => !script.source_map.is_empty(),
            None => false,
        };
        drop(s);
        let about = json!({ "scriptId": script.id.to_string(), "url": script.url, "sourceMapURL": script.source_map });
        self.scripts.borrow_mut().list.push(script);
        if stop {
            self.stay(ctx, Vec::new(), json!({ "reason": "instrumentation", "data": about }));
        }
    }

    fn attend(&self, ctx: &mut Context) {
        crate::agent::handle_messages(ctx);
    }

    fn paused(&self, ctx: &mut Context, why: Stop) -> Go {
        let frames: Vec<_> = ctx.call_frames().into_iter().map(Rc::new).collect();
        let Some(top) = frames.first().cloned() else { return Go::Ignore };
        let (ignored, breaks, temporary) = {
            let scripts = self.scripts.borrow();
            let Some(script) = scripts.by_source(&top.source) else { return Go::Ignore };
            let ids: Vec<String> = script.breaks.iter().filter(|b| b.0 == top.pos).map(|b| b.1.clone()).collect();
            (script.ignored, ids, scripts.temporary == Some((script.id, top.pos)))
        };
        // Every context was asked to stop, but once is enough.
        let late = matches!(why, Stop::Request) && !self.stopping.take();
        if late || self.session().skip_pauses {
            return Go::Ignore;
        }
        let inactive = self.session().inactive;
        let mut hit = Vec::new();
        let mut data = Json::Null;
        let reason = match why {
            Stop::Breakpoint => {
                if inactive && !temporary {
                    return Go::Ignore;
                }
                hit = breaks.into_iter().filter(|id| self.applies(ctx, &top, id)).collect();
                if hit.is_empty() && !temporary {
                    return Go::Ignore;
                }
                "other"
            }
            Stop::Statement if inactive || ignored => return Go::Ignore,
            Stop::Step | Stop::Request if ignored => return Go::Into,
            Stop::Exception { .. } if ignored => return Go::Ignore,
            Stop::Request if self.starting.replace(false) => "Break on start",
            Stop::Statement | Stop::Step | Stop::Request => "other",
            Stop::Exception { value, uncaught } => {
                data = self.remote(ctx, value, &Style::group(PAUSE_GROUP)).unwrap_or_default();
                data["uncaught"] = uncaught.into();
                "exception"
            }
        };
        if temporary {
            self.scripts.borrow_mut().temporary = None;
            self.arm();
        }
        self.stay(ctx, frames, json!({ "reason": reason, "hitBreakpoints": hit, "data": data }))
    }
}

/// Scopes as clients know them: what is declared at the top of a function belongs together.
fn merge_scopes(scopes: &[FrameScope]) -> Vec<(ScopeKind, Vec<Variable>, Option<Value>)> {
    let mut out: Vec<(ScopeKind, Vec<Variable>, Option<Value>)> = Vec::new();
    for s in scopes {
        // Private names and the like cannot be used as variables.
        let vars = s.vars.iter().filter(|v| !v.name.starts_with(['#', '*']));
        let object = s.object.clone().map(Value::from);
        match out.last_mut() {
            Some(l) if l.0 == s.kind && s.kind != ScopeKind::Block && object.is_none() => {
                for v in vars {
                    if !l.1.iter().any(|x| x.name == v.name) {
                        l.1.push(v.clone());
                    }
                }
            }
            _ => out.push((s.kind, vars.cloned().collect(), object)),
        }
    }
    out
}

impl Agent {
    fn describe_script(&self, s: &Script) -> Json {
        let (line, col) = s.source.line_col(s.source.visible().end);
        json!({
            "scriptId": s.id.to_string(),
            "url": s.url,
            "embedderName": url_of(&s.source.name),
            "startLine": 0,
            "startColumn": 0,
            "endLine": line - 1,
            "endColumn": col - 1,
            "executionContextId": s.context,
            "executionContextAuxData": self.context_data(s.context),
            "hash": s.hash,
            "sourceMapURL": s.source_map,
            "length": s.source.visible().len(),
            "scriptLanguage": "JavaScript",
        })
    }
    /// A `Location`, for a script that is debugged
    pub fn location(&self, source: &Rc<Source>, pos: u32) -> Option<Json> {
        Some(self.scripts.borrow().by_source(source)?.location(pos))
    }
    /// The context a script belongs to
    pub fn context_of(&self, source: &Rc<Source>) -> Option<u64> {
        Some(self.scripts.borrow().by_source(source)?.context)
    }
    fn script_url(&self, source: &Rc<Source>) -> String {
        self.scripts.borrow().by_source(source).map_or_else(|| url_of(&source.name), |s| s.url.clone())
    }
    /// A `StackTrace` of the code that is running
    pub fn stack(&self, ctx: &mut Context) -> Json {
        let mut out = Vec::new();
        for f in ctx.call_frames() {
            let Some(mut at) = self.location(&f.source, f.pos) else { continue };
            at["functionName"] = function_name(ctx, &f.func).into();
            at["url"] = self.script_url(&f.source).into();
            out.push(at);
        }
        json!({ "callFrames": out })
    }

    // ------------------------------------------------------------ breakpoints

    fn arm(&self) {
        let scripts = self.scripts.borrow();
        scripts.list.iter().for_each(|s| s.arm(scripts.temporary));
    }
    /// Finds the place of every breakpoint again.
    pub fn update_breakpoints(&self) {
        let s = self.session();
        for script in &mut self.scripts.borrow_mut().list {
            script.breaks.clear();
            for (id, b) in &s.breakpoints {
                script.resolve(id, b);
            }
        }
        self.arm();
    }
    fn add_breakpoint(&self, kind: &str, b: Breakpoint) -> Result<(String, Vec<Json>), Fail> {
        let what = match &b.place {
            Place::Url(s) | Place::Pattern(s) | Place::Hash(s) | Place::Script(s) => s,
        };
        let id = format!("{kind}:{}:{}:{what}", b.line, b.col);
        let mut session = self.target.session.borrow_mut();
        if session.breakpoints.contains_key(&id) {
            return Err(fail("Breakpoint at specified location already exists."));
        }
        let found = self.scripts.borrow_mut().list.iter_mut().filter_map(|s| s.resolve(&id, &b)).collect();
        session.breakpoints.insert(id.clone(), b);
        drop(session);
        self.arm();
        Ok((id, found))
    }
    /// Whether breakpoint `id` stops execution here: its condition holds.
    fn applies(&self, ctx: &mut Context, frame: &CallFrame, id: &str) -> bool {
        let condition = self.session().breakpoints.get(id).map(|b| b.condition.clone());
        match condition {
            None => false,
            Some(c) if c.trim().is_empty() => true,
            Some(c) => ctx.eval_in_frame(frame, &JsStr::from(c)).is_ok_and(|v| v.truthy()),
        }
    }

    // ------------------------------------------------------------ while execution stands still

    /// Tells the client, then follows its requests until one says how to go on.
    fn stay(&self, ctx: &mut Context, frames: Vec<Rc<CallFrame>>, mut about: Json) -> Go {
        // What a client runs meanwhile may lead to code in another context.
        if self.pause.borrow().is_some() {
            return Go::Ignore;
        }
        let id = self.target.fresh_id();
        let describe = |(i, f): (usize, &Rc<CallFrame>)| {
            // A page and its frames can call each other.
            let realm = self.context_of(&f.source).and_then(|c| self.realm(c).ok()).unwrap_or_else(|| ctx.home().clone());
            ctx.with_realm(&realm, |ctx| self.describe_frame(ctx, f, id, i))
        };
        about["callFrames"] = frames.iter().enumerate().map(describe).collect();
        *self.pause.borrow_mut() = Some(Pause { frames, id, go: None });
        self.event("Debugger.paused", about);
        let go = loop {
            if let Some(go) = self.pause.borrow().as_ref().and_then(|p| p.go) {
                break go;
            }
            let m = self.target.shared.wait();
            if let Some(a) = crate::agent::agent(ctx) {
                a.handle(ctx, m);
            }
        };
        let old = self.pause.take();
        drop(old);
        self.release_group(PAUSE_GROUP);
        self.event("Debugger.resumed", json!({}));
        go
    }
    fn describe_frame(&self, ctx: &mut Context, f: &CallFrame, pause: u64, index: usize) -> Json {
        let style = Style::group(PAUSE_GROUP);
        let scope = |kind: &str, id: String| json!({ "type": kind, "object": { "type": "object", "className": "Object", "description": "Object", "objectId": id } });
        let mut scopes = Vec::new();
        for (kind, vars, object) in merge_scopes(&f.scopes) {
            let name = match kind {
                ScopeKind::Local => "local",
                ScopeKind::Block => "block",
                ScopeKind::Catch => "catch",
                ScopeKind::With => "with",
                ScopeKind::Closure => "closure",
                ScopeKind::Module => "module",
                ScopeKind::Eval => "eval",
            };
            let held = object.filter(|_| kind == ScopeKind::With).map_or(Held::Scope(vars), Held::Value);
            scopes.push(scope(name, self.hold(ctx, held, PAUSE_GROUP)));
        }
        let script = ctx.global_lexicals();
        if !script.is_empty() {
            scopes.push(scope("script", self.hold(ctx, Held::Scope(script), PAUSE_GROUP)));
        }
        let global = ctx.global().into();
        scopes.push(json!({ "type": "global", "object": self.remote(ctx, &global, &style).unwrap_or_default() }));
        let start = nw_js::debug::function_place(&f.func).and_then(|(s, pos)| self.location(&s, pos));
        let mut d = json!({
            "callFrameId": format!("{pause}.{index}"),
            "functionName": function_name(ctx, &f.func),
            "location": self.location(&f.source, f.pos),
            "url": self.script_url(&f.source),
            "scopeChain": scopes,
            "this": self.remote(ctx, &f.this, &style).unwrap_or_default(),
            "canBeRestarted": false,
        });
        if let Some(s) = start {
            d["functionLocation"] = s;
        }
        d
    }
    pub fn frame(&self, p: &Json) -> Result<Rc<CallFrame>, Fail> {
        let id = p["callFrameId"].as_str().and_then(|i| i.split_once('.'));
        let pause = self.pause.borrow();
        let pause = pause.as_ref().ok_or_else(|| fail("Can only perform operation while paused."))?;
        let frame = id.filter(|i| i.0.parse() == Ok(pause.id)).and_then(|i| pause.frames.get(i.1.parse::<usize>().ok()?));
        frame.cloned().ok_or_else(|| fail("Could not find call frame with given id"))
    }
    fn go(&self, go: Go) -> Reply {
        match &mut *self.pause.borrow_mut() {
            Some(p) => p.go = Some(go),
            None => return Err(fail("Can only perform operation while paused.")),
        }
        Ok(Some(json!({})))
    }

    // ------------------------------------------------------------ requests

    pub fn debugger_call(self: &Rc<Self>, ctx: &mut Context, id: &Json, name: &str, p: &Json) -> Reply {
        let empty = || Ok(Some(json!({})));
        let session = || self.target.session.borrow_mut();
        match name {
            "enable" => {
                session().debugger = true;
                let s = self.session();
                for script in &self.scripts.borrow().list {
                    self.send(&s, "Debugger.scriptParsed", self.describe_script(script));
                }
                Ok(Some(json!({ "debuggerId": self.target.shared.id })))
            }
            "disable" => {
                let mut s = session();
                s.debugger = false;
                s.breakpoints.clear();
                s.exceptions = PauseOn::None;
                drop(s);
                self.update_breakpoints();
                if self.pause.borrow().is_some() { self.go(Go::Run) } else { empty() }
            }
            "getScriptSource" => {
                let scripts = self.scripts.borrow();
                let s = &scripts.by_id(&p["scriptId"])?.source;
                let visible = s.visible();
                Ok(Some(json!({ "scriptSource": String::from_utf8_lossy(&s.text[visible.start as usize..visible.end as usize]) })))
            }
            "setBreakpointByUrl" => {
                let text = |k: &str| p[k].as_str().map(String::from);
                let (kind, place) = if let Some(u) = text("url") {
                    ("1", Place::Url(u))
                } else if let Some(r) = text("urlRegex") {
                    ("2", Place::Pattern(r))
                } else if let Some(h) = text("scriptHash") {
                    ("3", Place::Hash(h))
                } else {
                    return Err(fail("Either url or urlRegex or scriptHash must be specified."));
                };
                let (line, col) = position(p);
                let (id, locations) = self.add_breakpoint(kind, Breakpoint { place, line, col, condition: text("condition").unwrap_or_default() })?;
                Ok(Some(json!({ "breakpointId": id, "locations": locations })))
            }
            "setBreakpoint" => {
                let (line, col) = position(&p["location"]);
                let place = Place::Script(p["location"]["scriptId"].as_str().unwrap_or("").into());
                let condition = p["condition"].as_str().unwrap_or("").into();
                let (id, mut locations) = self.add_breakpoint("4", Breakpoint { place, line, col, condition })?;
                match locations.pop() {
                    Some(l) => Ok(Some(json!({ "breakpointId": id, "actualLocation": l }))),
                    None => {
                        session().breakpoints.remove(&id);
                        Err(fail("Could not resolve breakpoint"))
                    }
                }
            }
            "removeBreakpoint" => {
                session().breakpoints.remove(p["breakpointId"].as_str().unwrap_or(""));
                self.update_breakpoints();
                empty()
            }
            "getPossibleBreakpoints" => {
                let scripts = self.scripts.borrow();
                let s = scripts.by_id(&p["start"]["scriptId"])?;
                let at = |p: &Json| {
                    let (line, col) = position(p);
                    s.source.offset(line + 1, col + 1)
                };
                let range = at(&p["start"])..if p["end"].is_null() { u32::MAX } else { at(&p["end"]) };
                let stops = s.source.stops();
                let found: Vec<Json> = stops.into_iter().filter(|o| range.contains(o)).map(|o| s.location(o)).collect();
                Ok(Some(json!({ "locations": found })))
            }
            "setBreakpointsActive" => {
                session().inactive = p["active"] == false;
                empty()
            }
            "setSkipAllPauses" => {
                session().skip_pauses = p["skip"] == true;
                empty()
            }
            "setPauseOnExceptions" => {
                session().exceptions = match p["state"].as_str() {
                    Some("none") => PauseOn::None,
                    Some("uncaught") => PauseOn::Uncaught,
                    Some("caught") => PauseOn::Caught,
                    Some("all") => PauseOn::All,
                    _ => return Err(fail("Unknown pause on exceptions mode")),
                };
                empty()
            }
            "setInstrumentationBreakpoint" => {
                let kind = p["instrumentation"].as_str().unwrap_or("");
                session().before_scripts = Some(if kind == "beforeScriptExecution" { BeforeScript::All } else { BeforeScript::WithSourceMap });
                Ok(Some(json!({ "breakpointId": "instrumentation" })))
            }
            "setBlackboxPatterns" => {
                let patterns: Vec<String> = p["patterns"].as_array().into_iter().flatten().filter_map(|p| Some(p.as_str()?.into())).collect();
                for s in &mut self.scripts.borrow_mut().list {
                    s.ignored = patterns.iter().any(|p| matches(p, &s.url));
                }
                session().ignored = patterns;
                empty()
            }
            "pause" => {
                self.stop_soon();
                empty()
            }
            "resume" => self.go(Go::Run),
            "stepInto" => self.go(Go::Into),
            "stepOver" => self.go(Go::Over),
            "stepOut" => self.go(Go::Out),
            "continueToLocation" => {
                let mut scripts = self.scripts.borrow_mut();
                let s = scripts.by_id(&p["location"]["scriptId"])?;
                let pos = s.stop_at(position(&p["location"])).ok_or_else(|| fail("Cannot continue to specified location"))?;
                scripts.temporary = Some((s.id, pos));
                drop(scripts);
                self.arm();
                self.go(Go::Run)
            }
            "evaluateOnCallFrame" => {
                let frame = self.frame(p)?;
                let style = Style::of(p);
                if p["throwOnSideEffect"] == true {
                    return self.side_effect(ctx, &style);
                }
                let r = ctx.eval_in_frame(&frame, &JsStr::from(p["expression"].as_str().unwrap_or("")));
                self.finish(ctx, id, r, &style, false)
            }
            "setVariableValue" => {
                let frame = self.frame(p)?;
                let scope = p["scopeNumber"].as_u64().unwrap_or(0) as usize;
                let name = p["variableName"].as_str().unwrap_or("");
                let v = self.argument(ctx, &p["newValue"])?;
                let scopes = merge_scopes(&frame.scopes);
                let script = ctx.global_lexicals();
                let vars = scopes.get(scope).map_or(&script, |s| &s.1);
                match vars.iter().find(|x| *x.name == *name) {
                    Some(x) if x.is_const() => Err(fail("Cannot assign to a constant")),
                    Some(x) => {
                        x.set(v);
                        empty()
                    }
                    None => Err(fail("Could not find variable")),
                }
            }
            _ if name.starts_with("set") => empty(),
            _ => Err(unknown(&format!("Debugger.{name}"))),
        }
    }
}

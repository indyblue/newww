//! Console calls and uncaught errors, for clients that are there and those that come later.

use crate::agent::{Agent, agent};
use crate::remote::Style;
use nw_js::{Context, Value};
use nw_node::event_loop::{EventLoop, Uncaught};
use serde_json::{Value as Json, json};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) enum What {
    /// Type of the call
    Call(&'static str, Vec<Value>),
    Error(Value, Uncaught),
}
pub(crate) struct Logged {
    pub context: u64,
    what: What,
    time: f64,
    stack: Json,
}

/// How much to keep for clients that connect later
const MAX_LOGGED: usize = 1000;

/// Methods of `console` with their type in the protocol. The others print through these.
const METHODS: [(&str, &str); 14] = [
    ("log", "log"),
    ("debug", "debug"),
    ("info", "info"),
    ("warn", "warning"),
    ("error", "error"),
    ("dir", "dir"),
    ("dirxml", "dirxml"),
    ("table", "table"),
    ("trace", "trace"),
    ("clear", "clear"),
    ("group", "startGroup"),
    ("groupCollapsed", "startGroupCollapsed"),
    ("groupEnd", "endGroup"),
    ("assert", "assert"),
];

impl Agent {
    pub fn watch_console(&self, ctx: &mut Context) {
        EventLoop::of(ctx).set_uncaught_observer(|ctx, e, kind| {
            if let Some(a) = agent(ctx) {
                a.log(ctx, What::Error(e.clone(), kind));
            }
        });
        let g = ctx.global();
        let Ok(Value::Object(console)) = ctx.get(&g, "console") else { return };
        for (name, kind) in METHODS {
            let Ok(old) = ctx.get(&console, name) else { continue };
            let f = ctx.new_closure(name, 0, move |ctx, this, args| {
                let Some(a) = agent(ctx) else { return ctx.call(&old, this, args) };
                // Some methods print through others.
                let nested = a.logging.replace(true);
                if !nested {
                    a.log_call(ctx, kind, args);
                }
                let r = ctx.call(&old, this, args);
                a.logging.set(nested);
                r
            });
            // Fails only if a script has frozen the console.
            let _ = ctx.put(&console, name, f);
        }
    }
    fn log_call(&self, ctx: &mut Context, kind: &'static str, args: &[Value]) {
        let args = match (kind, args) {
            ("assert", [ok, ..]) if ok.truthy() => return,
            ("assert", [_, rest @ ..]) => rest,
            _ => args,
        };
        self.log(ctx, What::Call(kind, args.to_vec()));
    }
    fn log(&self, ctx: &mut Context, what: What) {
        let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        let l = Logged { context: self.context(ctx), what, time, stack: self.stack(ctx) };
        if self.session().runtime {
            self.send_logged(ctx, &l);
        }
        let mut log = self.logged.borrow_mut();
        let old = if log.len() == MAX_LOGGED { log.pop_front() } else { None };
        log.push_back(l);
        drop(log);
        drop(old);
    }
    pub fn replay_log(&self, ctx: &mut Context) {
        let log = self.logged.take();
        for l in &log {
            if let Ok(realm) = self.realm(l.context) {
                ctx.with_realm(&realm, |ctx| self.send_logged(ctx, l));
            }
        }
        self.logged.replace(log);
    }
    fn send_logged(&self, ctx: &mut Context, l: &Logged) {
        let style = Style { preview: true, ..Style::group("console") };
        match &l.what {
            What::Call(kind, args) => {
                let args: Vec<Json> = args.iter().filter_map(|v| self.remote(ctx, v, &style).ok()).collect();
                self.event("Runtime.consoleAPICalled", json!({
                    "type": kind, "args": args, "executionContextId": l.context, "timestamp": l.time, "stackTrace": l.stack,
                }));
            }
            What::Error(e, kind) => {
                let text = if *kind == Uncaught::Rejection { "Uncaught (in promise)" } else { "Uncaught" };
                let details = self.exception(ctx, e, text, &style);
                self.event("Runtime.exceptionThrown", json!({ "timestamp": l.time, "exceptionDetails": details }));
            }
        }
    }
}

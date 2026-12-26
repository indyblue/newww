//! Parts of the protocol that others implement, such as `DOM` and `CSS` by the renderer.

use crate::agent::{Agent, agent};
use crate::remote::{Fail, Style, fail};
use nw_js::{Context, Object, Value};
use serde_json::Value as Json;
use std::rc::Rc;

/// A frame within a page
pub struct Frame {
    pub id: String,
    pub url: String,
}

/// Answers requests about a context. Attach one with [`Domains::install`].
pub trait Handler {
    /// `None` for methods it does not know. An error is a message for the client.
    fn call(&self, ctx: &mut Context, client: &Client, method: &str, params: &Json) -> Option<Result<Json, String>>;
    /// The client is gone.
    fn detached(&self) {}
    /// If the context is the one of a frame. The client is that of the page around it.
    fn frame(&self, _page: &Client) -> Option<Frame> {
        None
    }
    /// If the object is a DOM node, how to call it: `div#id.class`.
    fn describe_node(&self, _o: &Object) -> Option<String> {
        None
    }
}

pub struct Domains(Rc<dyn Handler>);
impl Domains {
    pub fn install(ctx: &mut Context, handler: Rc<dyn Handler>) {
        ctx.set_data(Rc::new(Domains(handler)));
    }
    pub(crate) fn of(ctx: &Context) -> Option<Rc<dyn Handler>> {
        ctx.data::<Domains>().map(|d| d.0.clone())
    }
}

/// The client that debugs a context.
pub struct Client(pub(crate) Rc<Agent>);
impl Client {
    pub fn of(ctx: &Context) -> Option<Client> {
        agent(ctx).filter(|a| a.session().client.is_some()).map(Client)
    }
    /// Whether it sent `<domain>.enable`, to this context or one before it.
    pub fn enabled(&self, domain: &str) -> bool {
        self.0.session().domains.contains(domain)
    }
    pub fn event(&self, method: &str, params: Json) {
        self.0.event(method, params);
    }
    /// Id of the target, which stands for the page's frame too.
    pub fn frame(&self) -> &str {
        &self.0.target.shared.id
    }
    /// Id of the context of the page
    pub fn context(&self) -> u64 {
        self.0.id
    }
    /// The value behind an `objectId`
    pub fn value(&self, ctx: &mut Context, object_id: &str) -> Result<Value, String> {
        self.0.value(ctx, Some(object_id)).map_err(|e| e.1)
    }
    /// A `StackTrace` of the code that is running
    pub fn stack(&self, ctx: &mut Context) -> Json {
        self.0.stack(ctx)
    }
    /// The `Location` of a function in a script that is debugged
    pub fn function_place(&self, f: &Object) -> Option<Json> {
        let (source, pos) = nw_js::debug::function_place(f)?;
        self.0.location(&source, pos)
    }
    /// A `RemoteObject`
    pub fn remote(&self, ctx: &mut Context, v: &Value, group: &str) -> Json {
        self.0.remote(ctx, v, &Style::group(group)).unwrap_or_default()
    }
}

impl Agent {
    pub fn others(self: &Rc<Self>, ctx: &mut Context, method: &str, p: &Json) -> Option<Result<Json, Fail>> {
        let handler = Domains::of(ctx)?;
        Some(handler.call(ctx, &Client(self.clone()), method, p)?.map_err(fail))
    }
}

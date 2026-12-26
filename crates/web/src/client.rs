//! What servers hear about who is asking.

use crate::shared::Shared;
use crate::url::Url;

/// A page as servers see it. Can go to other threads.
#[derive(Clone, Default)]
pub struct Client {
    pub user_agent: String,
    pub partition: u32,
    /// Its address if it is from a server, and its referrer policy.
    page: Option<(Url, String)>,
}

impl Client {
    pub fn new(user_agent: String, partition: u32, s: Option<&Shared>) -> Client {
        Client { user_agent, partition, page: s.and_then(page_of) }
    }

    /// `Referer` for a request: the whole address for our own server, just the origin for others,
    /// and nothing when an encrypted page asks in the clear. A policy may say otherwise.
    pub fn referrer(&self, url: &str, policy: &str) -> Option<String> {
        let (page, own) = self.page.as_ref()?;
        let to = Url::parse(url, None)?;
        let same = to.origin() == page.origin();
        let safe = page.scheme != "https" || to.scheme == "https";
        let full = || Url { username: String::new(), password: String::new(), fragment: None, ..page.clone() }.href();
        let origin = || format!("{}/", page.origin());
        match if policy.is_empty() { own } else { policy } {
            "no-referrer" => None,
            "unsafe-url" => Some(full()),
            "origin" => Some(origin()),
            "same-origin" => same.then(full),
            "strict-origin" => safe.then(origin),
            "no-referrer-when-downgrade" => safe.then(full),
            "origin-when-cross-origin" => Some(if same { full() } else { origin() }),
            _ if same => Some(full()),
            _ => safe.then(origin),
        }
    }

    /// Headers for a request. With `origin`, servers learn who asks even if there is no `Referer`.
    pub fn headers(&self, url: &str, policy: &str, origin: bool) -> Vec<(String, String)> {
        let page = self.page.as_ref().filter(|_| origin).map(|p| p.0.origin());
        let all = [("user-agent", Some(self.user_agent.clone())), ("referer", self.referrer(url, policy)), ("origin", page)];
        all.into_iter().filter_map(|(k, v)| Some((k.to_owned(), v?))).collect()
    }
    /// Whether scripts tell the server at `url` where they are from.
    pub fn is_foreign(&self, url: &str) -> bool {
        self.page.as_ref().is_some_and(|p| Url::parse(url, None).is_none_or(|u| u.origin() != p.0.origin()))
    }
}

/// Pages without an address of their own speak for the one around.
fn page_of(s: &Shared) -> Option<(Url, String)> {
    let url = s.location.url.borrow().clone();
    match url.scheme.as_str() {
        "http" | "https" => Some((url, s.loading.referrer_policy.borrow().clone())),
        "about" => page_of(&*s.hooks.outer.as_ref()?.s.upgrade()?),
        _ => None,
    }
}

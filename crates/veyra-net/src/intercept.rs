//! A per-thread hook the engine installs so extensions can block, redirect
//! and rewrite requests.
//!
//! The hook lives on the thread, not on `Client`, because an extension host
//! is a single-threaded `Rc` that cannot be stored in the `Arc<Client>` shared
//! across pages. Every request a page makes in this thread goes through the
//! same hook, which is also how extension filtering behaves: it is
//! session-wide, not per tab.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ResourceType;

/// What the extension filter wants done with a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Allow,
    Block,
    /// Fetch this URL instead of the requested one, as Chromium does for a
    /// `webRequest` listener's `redirectUrl` or a declarative `redirect` rule.
    Redirect(String),
}

pub struct Hooks {
    /// Runs in the request path before the connection is made.
    pub request: Box<dyn Fn(&str, ResourceType) -> Action>,
    /// `webRequest.onBeforeSendHeaders`: the whole outgoing header list.
    pub request_headers: Box<dyn Fn(&str, ResourceType, &mut Vec<(String, String)>)>,
    /// `webRequest.onHeadersReceived`: the parsed response header list.
    pub response_headers: Box<dyn Fn(&str, ResourceType, &mut Vec<(String, String)>)>,
}

thread_local! {
    static HOOKS: RefCell<Option<Rc<Hooks>>> = const { RefCell::new(None) };
}

/// Install (or clear) the request hooks for the current thread. The engine
/// installs one set per page thread; the closures look the extension host up
/// through a weak reference, so a dropped browser leaves no cycles.
pub fn set_hooks(hooks: Option<Rc<Hooks>>) {
    HOOKS.with(|slot| *slot.borrow_mut() = hooks);
}

/// The action the current thread's filter wants for this URL.
pub fn action(url: &str, resource_type: ResourceType) -> Action {
    let hooks = HOOKS.with(|slot| slot.borrow().clone());
    match hooks {
        Some(h) => (h.request)(url, resource_type),
        None => Action::Allow,
    }
}

/// Whether the current thread's filter blocks this request.
pub fn is_blocked(url: &str, resource_type: ResourceType) -> bool {
    matches!(action(url, resource_type), Action::Block)
}

/// Let extension `onBeforeSendHeaders` listeners replace the outgoing headers.
pub fn rewrite_request_headers(
    url: &str,
    resource_type: ResourceType,
    headers: &mut Vec<(String, String)>,
) {
    let hooks = HOOKS.with(|slot| slot.borrow().clone());
    if let Some(h) = hooks {
        (h.request_headers)(url, resource_type, headers);
    }
}

/// Let extension `onHeadersReceived` listeners replace the response headers.
pub fn rewrite_response_headers(
    url: &str,
    resource_type: ResourceType,
    headers: &mut Vec<(String, String)>,
) {
    let hooks = HOOKS.with(|slot| slot.borrow().clone());
    if let Some(h) = hooks {
        (h.response_headers)(url, resource_type, headers);
    }
}

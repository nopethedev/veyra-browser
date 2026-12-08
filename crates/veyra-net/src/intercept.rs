//! A per-thread hook the engine installs so extensions can block requests.
//!
//! The filter lives on the thread, not on `Client`, because an extension host
//! is a single-threaded `Rc` that cannot be stored in the `Arc<Client>` shared
//! across pages. Every request a page makes in this thread goes through the
//! same filter, which is also how `declarativeNetRequest` rules behave: they
//! are session-wide, not per tab.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ResourceType;

type Filter = dyn Fn(&str, ResourceType) -> bool;

thread_local! {
    static FILTER: RefCell<Option<Rc<Filter>>> = const { RefCell::new(None) };
}

/// Install (or clear) the request filter for the current thread. The closure
/// returns `true` when the request must be blocked.
pub fn set_request_filter(filter: Option<Rc<Filter>>) {
    FILTER.with(|slot| *slot.borrow_mut() = filter);
}

/// Whether the current thread's filter blocks this request.
pub fn is_blocked(url: &str, resource_type: ResourceType) -> bool {
    FILTER.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|filter| filter(url, resource_type))
            .unwrap_or(false)
    })
}

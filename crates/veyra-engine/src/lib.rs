//! Veyra's browser engine: loads real pages over HTTP/TLS, builds the DOM and
//! CSSOM, runs JavaScript, performs layout and paints into a software canvas.

pub mod bindings;
pub mod blob_urls;
pub mod ws_api;
pub mod browser;
pub mod browser_compat;
pub mod canvas_api;
pub mod devtools;
pub mod dom_api;
pub mod es_api;
pub mod downloads;
pub mod event_api;
pub mod extensions;
pub mod file_system;
pub mod media_api;
pub mod media_js;
pub mod page;
pub mod pdf;
pub mod print;
pub mod service_worker;
pub mod settings;
pub mod state;
pub mod style_api;
pub mod textsel;
pub mod webgl_api;
pub mod waapi_api;
pub mod worker;
mod webgl_constants;

pub use browser::{Bookmark, Browser, HistoryEntry, Tab};
pub use downloads::{Download, Downloads};
pub use page::{
    ContextMenuInfo,extension_readable, fetch_document, key_code_for, live_pages, FindMatch, KeyInput, LoadOptions, LoadStep, LoadedDocument, Page, MAX_DPR};
pub use devtools::{dock_height, panel_rect, DevConsoleEntry, DevPanel, DevSelection, DevTab};
pub use state::DomState;
pub use settings::{load_user_scripts, applies as user_script_applies, Settings, UserScript};

//! Blob URL registry shared by a page and its dedicated workers.
//!
//! A `blob:` URL made on the page must be readable by a worker (and the other
//! way round). The registry lives in Rust so every thread that serves fetch or
//! script requests sees the same bytes and the same revoke state.

use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Clone, Debug)]
pub struct BlobEntry {
    pub bytes: Vec<u8>,
    pub mime: String,
}

#[derive(Default)]
pub struct BlobUrls {
    entries: Mutex<HashMap<String, BlobEntry>>,
}

impl BlobUrls {
    pub fn new() -> BlobUrls {
        BlobUrls { entries: Mutex::new(HashMap::new()) }
    }

    fn key(url: &str) -> String {
        url.split('#').next().unwrap_or(url).to_string()
    }

    pub fn put(&self, url: &str, bytes: Vec<u8>, mime: &str) {
        if let Ok(mut map) = self.entries.lock() {
            map.insert(Self::key(url), BlobEntry { bytes, mime: mime.to_string() });
        }
    }

    pub fn get(&self, url: &str) -> Option<BlobEntry> {
        self.entries.lock().ok().and_then(|map| map.get(&Self::key(url)).cloned())
    }

    pub fn revoke(&self, url: &str) {
        if let Ok(mut map) = self.entries.lock() {
            map.remove(&Self::key(url));
        }
    }
}

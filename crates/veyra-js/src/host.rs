//! Host services the interpreter needs from the browser shell.

#[derive(Debug, Clone)]
pub struct FetchResponse {
    pub status: u16,
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// The body decoded as UTF-8 (lossy), for `text()`/`json()`.
    pub body: String,
    /// The raw body, for `arrayBuffer()`/`bytes()`: binary downloads
    /// (images, fonts, protobuf, wasm) must not pass through UTF-8.
    pub bytes: std::rc::Rc<Vec<u8>>,
    /// True when redirects were followed to reach `url`.
    pub redirected: bool,
    /// Fetch response type: `basic`, `cors`, `opaque` or `opaqueredirect`.
    pub response_type: String,
}

/// An event published by a host WebSocket connection.
#[derive(Debug, Clone)]
pub enum WsEvent {
    Open {
        id: u64,
        protocol: String,
        extensions: String,
    },
    Text {
        id: u64,
        text: String,
    },
    Binary {
        id: u64,
        data: Vec<u8>,
    },
    Error {
        id: u64,
        message: String,
    },
    Close {
        id: u64,
        code: u16,
        reason: String,
        was_clean: bool,
    },
}

/// An event published by a host EventSource connection.
#[derive(Debug, Clone)]
pub enum EsEvent {
    Open {
        id: u64,
    },
    Message {
        id: u64,
        event: String,
        data: String,
        last_event_id: String,
        origin: String,
    },
    Error {
        id: u64,
        message: String,
        fatal: bool,
    },
}

/// Services provided by the embedding browser.
pub trait Host {
    fn log(&mut self, level: &str, message: &str);
    /// `body` is raw request bytes: page code sends compressed and binary
    /// bodies, which a UTF-8 string cannot carry.
    fn fetch(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        redirect: &str,
        mode: &str,
        credentials: &str,
    ) -> Result<FetchResponse, String>;
    fn now_ms(&mut self) -> f64;
    fn random(&mut self) -> f64;
    /// Origin-scoped persistent page storage, used by IndexedDB. `None` means
    /// this host has no profile directory.
    fn storage_load(&mut self, _key: &str) -> Option<String> {
        None
    }
    fn storage_save(&mut self, _key: &str, _value: &str) {}
    fn storage_delete(&mut self, _key: &str) {}
    fn ws_open(&mut self, _url: &str, _protocols: &[String]) -> Result<u64, String> {
        Err("WebSocket is unavailable without a browser host".into())
    }
    fn ws_send(&mut self, _id: u64, _binary: bool, _data: &[u8]) -> Result<(), String> {
        Err("WebSocket is unavailable without a browser host".into())
    }
    fn ws_close(&mut self, _id: u64, _code: Option<u16>, _reason: &str) {}
    fn ws_poll(&mut self) -> Vec<WsEvent> {
        Vec::new()
    }
    fn ws_buffered(&self, _id: u64) -> u64 {
        0
    }
    fn ws_has_pending(&self) -> bool {
        false
    }
    fn ws_shutdown(&mut self) {}
    fn es_open(&mut self, _url: &str, _with_credentials: bool) -> Result<u64, String> {
        Err("EventSource is unavailable without a browser host".into())
    }
    fn es_close(&mut self, _id: u64) {}
    fn es_poll(&mut self) -> Vec<EsEvent> {
        Vec::new()
    }
    fn es_has_pending(&self) -> bool {
        false
    }
    fn es_shutdown(&mut self) {}
    /// Store a created `blob:` URL so page and workers share its bytes.
    fn blob_url_put(&mut self, _url: &str, _bytes: &[u8], _mime: &str) -> bool {
        false
    }
    fn blob_url_get(&mut self, _url: &str) -> Option<(Vec<u8>, String)> {
        None
    }
    fn blob_url_revoke(&mut self, _url: &str) {}
}

/// A host for tests and headless evaluation.
#[derive(Default)]
pub struct NullHost {
    pub logs: Vec<String>,
    pub time: f64,
}

impl Host for NullHost {
    fn log(&mut self, _level: &str, message: &str) {
        self.logs.push(message.to_string());
    }
    fn fetch(
        &mut self,
        _method: &str,
        _url: &str,
        _headers: &[(String, String)],
        _body: Option<&[u8]>,
        _redirect: &str,
        _mode: &str,
        _credentials: &str,
    ) -> Result<FetchResponse, String> {
        Err("fetch is unavailable without a browser host".into())
    }
    fn now_ms(&mut self) -> f64 {
        self.time
    }
    fn random(&mut self) -> f64 {
        0.5
    }
}

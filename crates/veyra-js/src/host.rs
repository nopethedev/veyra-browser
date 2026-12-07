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

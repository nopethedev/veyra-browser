// XMLHttpRequest for dedicated workers, over the worker host's blocking
// transport (`__veyraHttp`). It follows the page XHR rules and events, with
// worker location as the URL base and the worker host's fetch/CORS/blob: rules.
(function () {
  'use strict';
  var G = globalThis;
  var http = G.__veyraHttp;
  if (typeof http !== 'function') return;
  var STATUS = {
    200: 'OK', 201: 'Created', 202: 'Accepted', 204: 'No Content', 206: 'Partial Content', 301: 'Moved Permanently',
    302: 'Found', 303: 'See Other', 304: 'Not Modified', 307: 'Temporary Redirect', 308: 'Permanent Redirect',
    400: 'Bad Request', 401: 'Unauthorized', 403: 'Forbidden', 404: 'Not Found', 405: 'Method Not Allowed',
    408: 'Request Timeout', 409: 'Conflict', 410: 'Gone', 413: 'Payload Too Large', 429: 'Too Many Requests',
    500: 'Internal Server Error', 501: 'Not Implemented', 502: 'Bad Gateway', 503: 'Service Unavailable', 504: 'Gateway Timeout'
  };
  function domError(name, message) {
    try { return new DOMException(message, name); } catch (e) { var x = new Error(message); x.name = name; return x; }
  }
  function makeEvent(type, loaded, total) {
    var ev;
    try { ev = new ProgressEvent(type, { lengthComputable: total > 0, loaded: loaded || 0, total: total || 0 }); }
    catch (e) {
      try { ev = new Event(type); } catch (e2) { ev = { type: type }; }
      try {
        Object.defineProperty(ev, 'lengthComputable', { value: total > 0, configurable: true });
        Object.defineProperty(ev, 'loaded', { value: loaded || 0, configurable: true });
        Object.defineProperty(ev, 'total', { value: total || 0, configurable: true });
      } catch (e3) {}
    }
    return ev;
  }

  function XMLHttpRequestEventTarget() {}
  var ET = typeof EventTarget === 'function' ? EventTarget.prototype : Object.prototype;
  XMLHttpRequestEventTarget.prototype = Object.create(ET);
  XMLHttpRequestEventTarget.prototype.constructor = XMLHttpRequestEventTarget;
  XMLHttpRequestEventTarget.prototype.addEventListener = function (type, fn, opts) {
    if (!fn) return;
    var once = !!(opts && typeof opts === 'object' && opts.once);
    var map = this.__xl || (Object.defineProperty(this, '__xl', { value: {} }), this.__xl);
    var list = map[type] || (map[type] = []);
    for (var i = 0; i < list.length; i++) if (list[i].fn === fn) return;
    if (opts && typeof opts === 'object' && opts.signal) {
      if (opts.signal.aborted) return;
      var self = this;
      opts.signal.addEventListener('abort', function () { self.removeEventListener(type, fn); });
    }
    list.push({ fn: fn, once: once });
  };
  XMLHttpRequestEventTarget.prototype.removeEventListener = function (type, fn) {
    var list = this.__xl && this.__xl[type];
    if (!list) return;
    for (var i = 0; i < list.length; i++) if (list[i].fn === fn) { list.splice(i, 1); return; }
  };
  XMLHttpRequestEventTarget.prototype.dispatchEvent = function (ev) {
    var self = this;
    try { Object.defineProperty(ev, 'target', { value: self, configurable: true }); } catch (e) {}
    try { Object.defineProperty(ev, 'currentTarget', { value: self, configurable: true }); } catch (e) {}
    var list = ((this.__xl && this.__xl[ev.type]) || []).slice();
    for (var i = 0; i < list.length; i++) {
      var l = list[i];
      if (l.once) this.removeEventListener(ev.type, l.fn);
      try {
        if (typeof l.fn === 'function') l.fn.call(self, ev);
        else if (l.fn && typeof l.fn.handleEvent === 'function') l.fn.handleEvent(ev);
      } catch (err) { setTimeout(function () { throw err; }, 0); }
    }
    var h = this['on' + ev.type];
    if (typeof h === 'function') {
      try { h.call(self, ev); } catch (err) { setTimeout(function () { throw err; }, 0); }
    }
    return !ev.defaultPrevented;
  };
  function XMLHttpRequestUpload() {}
  XMLHttpRequestUpload.prototype = Object.create(XMLHttpRequestEventTarget.prototype);
  XMLHttpRequestUpload.prototype.constructor = XMLHttpRequestUpload;

  var HANDLERS = ['onreadystatechange', 'onloadstart', 'onprogress', 'onabort', 'onerror', 'onload', 'ontimeout', 'onloadend'];
  function XMLHttpRequest() {
    if (!(this instanceof XMLHttpRequest)) throw new TypeError("Failed to construct 'XMLHttpRequest': Please use the 'new' operator.");
    var upload = new XMLHttpRequestUpload();
    for (var i = 0; i < HANDLERS.length; i++) { this[HANDLERS[i]] = null; if (i) upload[HANDLERS[i]] = null; }
    Object.defineProperty(this, '_x', { value: { state: 0, headers: [], resp: null, sent: false, aborted: false, upload: upload } });
    this.timeout = 0;
    this.withCredentials = false;
    this.responseType = '';
  }
  XMLHttpRequest.prototype = Object.create(XMLHttpRequestEventTarget.prototype);
  XMLHttpRequest.prototype.constructor = XMLHttpRequest;
  ['UNSENT', 'OPENED', 'HEADERS_RECEIVED', 'LOADING', 'DONE'].forEach(function (n, i) {
    Object.defineProperty(XMLHttpRequest, n, { value: i, enumerable: true });
    Object.defineProperty(XMLHttpRequest.prototype, n, { value: i, enumerable: true });
  });
  function getter(name, fn) {
    Object.defineProperty(XMLHttpRequest.prototype, name, { get: fn, configurable: true, enumerable: true });
  }
  getter('readyState', function () { return this._x.state; });
  getter('upload', function () { return this._x.upload; });
  getter('status', function () { return this._x.resp && this._x.state >= 2 ? this._x.resp.status : 0; });
  getter('statusText', function () {
    var r = this._x.resp;
    return r && this._x.state >= 2 ? (STATUS[r.status] || '') : '';
  });
  getter('responseURL', function () { return this._x.resp ? String(this._x.resp.url).split('#')[0] : ''; });
  getter('responseText', function () {
    if (this.responseType !== '' && this.responseType !== 'text') {
      throw domError('InvalidStateError', "Failed to read the 'responseText' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'text' (was '" + this.responseType + "').");
    }
    return this._x.resp && this._x.state >= 3 ? this._x.resp.text : '';
  });
  getter('responseXML', function () { return null; });
  getter('response', function () {
    var x = this._x, type = this.responseType;
    if (type === '' || type === 'text') return x.resp && x.state >= 3 ? x.resp.text : '';
    if (!x.resp || x.state !== 4) return null;
    if (x.value !== undefined) return x.value;
    var r = x.resp;
    if (type === 'json') {
      try { x.value = JSON.parse(r.text); } catch (e) { x.value = null; }
    } else if (type === 'arraybuffer') {
      x.value = r.bytes.slice().buffer;
    } else if (type === 'blob') {
      x.value = new Blob([r.bytes], { type: x.mime || this.getResponseHeader('content-type') || '' });
    } else {
      x.value = null;
    }
    return x.value;
  });

  function baseURL() {
    if (typeof location !== 'undefined' && location.href) return location.href;
    return 'about:blank';
  }
  XMLHttpRequest.prototype.open = function (method, url, async) {
    var m = String(method), upper = m.toUpperCase();
    if (/^(DELETE|GET|HEAD|OPTIONS|POST|PUT|PATCH)$/.test(upper)) m = upper;
    var resolved;
    try { resolved = new URL(String(url), baseURL()).href; }
    catch (e) { throw domError('SyntaxError', "Failed to execute 'open' on 'XMLHttpRequest': Invalid URL"); }
    var x = this._x;
    x.method = m; x.url = resolved; x.async = arguments.length < 3 ? true : !!async;
    x.headers = []; x.resp = null; x.sent = false; x.aborted = false; x.value = undefined; x.doc = undefined;
    x.generation = (x.generation || 0) + 1;
    if (x.state !== 1) {
      x.state = 1;
      this.dispatchEvent(makeEvent('readystatechange'));
    }
  };
  XMLHttpRequest.prototype.setRequestHeader = function (name, value) {
    var x = this._x;
    if (x.state !== 1 || x.sent) throw domError('InvalidStateError', "Failed to execute 'setRequestHeader' on 'XMLHttpRequest': The object's state must be OPENED.");
    name = String(name); value = String(value).trim();
    for (var i = 0; i < x.headers.length; i++) {
      if (x.headers[i][0].toLowerCase() === name.toLowerCase()) { x.headers[i][1] += ', ' + value; return; }
    }
    x.headers.push([name, value]);
  };
  XMLHttpRequest.prototype.overrideMimeType = function (mime) { this._x.mime = String(mime); };
  XMLHttpRequest.prototype.getResponseHeader = function (name) {
    var x = this._x;
    if (!x.resp || x.state < 2) return null;
    var want = String(name).toLowerCase(), found = null;
    String(x.resp.headers).split('\r\n').forEach(function (line) {
      var i = line.indexOf(':');
      if (i > 0 && line.slice(0, i).trim().toLowerCase() === want) {
        var v = line.slice(i + 1).trim();
        found = found === null ? v : found + ', ' + v;
      }
    });
    return found;
  };
  XMLHttpRequest.prototype.getAllResponseHeaders = function () {
    var x = this._x;
    if (!x.resp || x.state < 2) return '';
    var merged = {}, order = [];
    String(x.resp.headers).split('\r\n').forEach(function (line) {
      var i = line.indexOf(':');
      if (i <= 0) return;
      var k = line.slice(0, i).trim().toLowerCase(), v = line.slice(i + 1).trim();
      if (k === 'set-cookie' || k === 'set-cookie2') return;
      if (merged[k] === undefined) { merged[k] = v; order.push(k); } else merged[k] += ', ' + v;
    });
    return order.sort().map(function (k) { return k + ': ' + merged[k] + '\r\n'; }).join('');
  };

  function requestBody(xhr, body) {
    var x = xhr._x;
    function hasType() { return x.headers.some(function (h) { return h[0].toLowerCase() === 'content-type'; }); }
    function setType(t) { if (!hasType()) x.headers.push(['Content-Type', t]); }
    if (body === undefined || body === null || x.method === 'GET' || x.method === 'HEAD') return null;
    if (typeof body === 'string') { setType('text/plain;charset=UTF-8'); return body; }
    if (typeof URLSearchParams === 'function' && body instanceof URLSearchParams) {
      setType('application/x-www-form-urlencoded;charset=UTF-8');
      return body.toString();
    }
    if (typeof FormData === 'function' && body instanceof FormData) {
      var boundary = '----VeyraFormBoundary' + Math.random().toString(36).slice(2, 14), out = '';
      (body._entries || []).forEach(function (e) {
        var v = e[1], isBlob = typeof Blob === 'function' && v instanceof Blob;
        out += '--' + boundary + '\r\nContent-Disposition: form-data; name="' + String(e[0]).replace(/"/g, '%22') + '"';
        if (isBlob) out += '; filename="' + String(e[2] || v.name || 'blob').replace(/"/g, '%22') + '"\r\nContent-Type: ' + (v.type || 'application/octet-stream');
        out += '\r\n\r\n' + (isBlob ? new TextDecoder().decode(v._bytes) : String(v)) + '\r\n';
      });
      out += '--' + boundary + '--\r\n';
      setType('multipart/form-data; boundary=' + boundary);
      return out;
    }
    if (typeof Blob === 'function' && body instanceof Blob) {
      if (body.type) setType(body.type);
      return body._bytes;
    }
    if (body instanceof ArrayBuffer || ArrayBuffer.isView(body)) return body;
    setType('text/plain;charset=UTF-8');
    return String(body);
  }

  function perform(xhr, body, generation) {
    var x = xhr._x;
    if (x.aborted || x.generation !== generation) return;
    var started = Date.now();
    var resp;
    try {
      if (x.url.slice(0, 5) === 'blob:') {
        var bytes = G.__veyraBlobBytes && G.__veyraBlobBytes(x.url);
        if (!bytes) throw new TypeError('blob: URL not found');
        var blobType = G.__veyraBlobUrlType ? G.__veyraBlobUrlType(x.url) : '';
        resp = { status: 200, url: x.url, headers: blobType ? 'content-type: ' + blobType + '\r\n' : '', text: new TextDecoder().decode(bytes), bytes: bytes };
      } else {
        resp = http(x.method, x.url, x.headers, body, !!xhr.withCredentials);
      }
    } catch (e) {
      if (x.aborted || x.generation !== generation) return;
      x.state = 4;
      x.resp = null;
      if (!x.async) throw domError('NetworkError', "Failed to execute 'send' on 'XMLHttpRequest': Failed to load '" + x.url + "'.");
      xhr.dispatchEvent(makeEvent('readystatechange'));
      xhr.dispatchEvent(makeEvent('error'));
      xhr.dispatchEvent(makeEvent('loadend'));
      return;
    }
    if (x.aborted || x.generation !== generation) return;
    if (xhr.timeout > 0 && Date.now() - started >= xhr.timeout) {
      x.state = 4;
      x.resp = null;
      if (!x.async) throw domError('TimeoutError', "Failed to execute 'send' on 'XMLHttpRequest': Failed to load '" + x.url + "'.");
      xhr.dispatchEvent(makeEvent('readystatechange'));
      xhr.dispatchEvent(makeEvent('timeout'));
      xhr.dispatchEvent(makeEvent('loadend'));
      return;
    }
    x.resp = resp;
    var total = resp.bytes ? resp.bytes.length : resp.text.length;
    if (x.async) {
      x.state = 2;
      xhr.dispatchEvent(makeEvent('readystatechange'));
      if (x.aborted || x.generation !== generation) return;
      x.state = 3;
      xhr.dispatchEvent(makeEvent('readystatechange'));
      xhr.dispatchEvent(makeEvent('progress', total, total));
      if (x.aborted || x.generation !== generation) return;
    }
    x.state = 4;
    xhr.dispatchEvent(makeEvent('readystatechange'));
    xhr.dispatchEvent(makeEvent('load', total, total));
    xhr.dispatchEvent(makeEvent('loadend', total, total));
  }

  XMLHttpRequest.prototype.send = function (body) {
    var x = this._x;
    if (x.state !== 1 || x.sent) throw domError('InvalidStateError', "Failed to execute 'send' on 'XMLHttpRequest': The object's state must be OPENED.");
    var payload = requestBody(this, body);
    x.sent = true;
    var self = this, generation = x.generation;
    if (!x.async) {
      perform(this, payload, generation);
      return;
    }
    this.dispatchEvent(makeEvent('loadstart'));
    if (payload !== null) x.upload.dispatchEvent(makeEvent('loadstart'));
    setTimeout(function () { perform(self, payload, generation); }, 0);
  };
  XMLHttpRequest.prototype.abort = function () {
    var x = this._x;
    x.aborted = true;
    if ((x.state === 1 && x.sent) || x.state === 2 || x.state === 3) {
      x.state = 4;
      x.resp = null;
      this.dispatchEvent(makeEvent('readystatechange'));
      this.dispatchEvent(makeEvent('abort'));
      this.dispatchEvent(makeEvent('loadend'));
    }
    if (x.state === 4) x.state = 0;
    x.sent = false;
    x.generation = (x.generation || 0) + 1;
  };
  Object.defineProperty(XMLHttpRequest.prototype, Symbol.toStringTag, { value: 'XMLHttpRequest', configurable: true });
  G.XMLHttpRequest = XMLHttpRequest;
  G.XMLHttpRequestEventTarget = XMLHttpRequestEventTarget;
  G.XMLHttpRequestUpload = XMLHttpRequestUpload;
})();

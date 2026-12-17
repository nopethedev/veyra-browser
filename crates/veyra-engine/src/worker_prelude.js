// Worker global scope helpers. The native side installs postMessage, close,
// importScripts, fetch and the rest of the JS builtins before this runs.
(function () {
  var G = globalThis;
  var listeners = Object.create(null);

  function recordFor(fn) {
    return { fn: fn, once: false };
  }

  G.addEventListener = function (type, fn, opts) {
    if (typeof fn !== 'function' && !(fn && typeof fn.handleEvent === 'function')) return;
    type = String(type);
    var arr = listeners[type] || (listeners[type] = []);
    for (var i = 0; i < arr.length; i++) {
      if (arr[i].fn === fn) return;
    }
    var rec = recordFor(fn);
    if (opts && typeof opts === 'object' && opts.once) rec.once = true;
    arr.push(rec);
  };

  G.removeEventListener = function (type, fn) {
    type = String(type);
    var arr = listeners[type];
    if (!arr) return;
    for (var i = 0; i < arr.length; i++) {
      if (arr[i].fn === fn) { arr.splice(i, 1); return; }
    }
  };

  function invoke(fn, ev) {
    if (typeof fn === 'function') return fn.call(G, ev);
    if (fn && typeof fn.handleEvent === 'function') return fn.handleEvent(ev);
  }

  function removeRecord(type, rec) {
    var arr = listeners[type];
    if (!arr) return;
    for (var i = 0; i < arr.length; i++) {
      if (arr[i] === rec) { arr.splice(i, 1); return; }
    }
  }

  G.__veyraWorkerDispatch = function (type, ev) {
    type = String(type);
    if (!ev) ev = { type: type };
    if (!ev.type) ev.type = type;
    try { if (!ev.target) ev.target = G; } catch (e) {}
    try { ev.currentTarget = G; } catch (e) {}
    var prop = 'on' + type;
    var h = G[prop];
    var handlers = [];
    if (typeof h === 'function' || (h && typeof h.handleEvent === 'function')) handlers.push(h);
    try {
      var bare;
      if (type === 'message') bare = onmessage;
      else if (type === 'error') bare = onerror;
      else if (type === 'messageerror') bare = onmessageerror;
      if (bare !== undefined && bare !== null && bare !== h &&
          (typeof bare === 'function' || (bare && typeof bare.handleEvent === 'function'))) {
        handlers.push(bare);
      }
    } catch (e) {}
    try {
      if (type === 'message' && self !== G) {
        var sh = self[prop];
        if (sh !== undefined && sh !== null && sh !== h && sh !== bare) handlers.push(sh);
      }
    } catch (e) {}
    for (var i = 0; i < handlers.length; i++) invoke(handlers[i], ev);
    var arr = listeners[type];
    if (arr && arr.length) {
      var copy = arr.slice();
      for (var j = 0; j < copy.length; j++) {
        var rec = copy[j];
        if (rec.once) removeRecord(type, rec);
        invoke(rec.fn, ev);
      }
    }
  };

  G.dispatchEvent = function (ev) {
    if (!ev || !ev.type) return true;
    G.__veyraWorkerDispatch(ev.type, ev);
    return true;
  };

  G.__veyraWorkerKind = G.__veyraWorkerKind || 'dedicated';
  G.WorkerGlobalScope = G.WorkerGlobalScope || function WorkerGlobalScope() {};
  G.DedicatedWorkerGlobalScope = G.DedicatedWorkerGlobalScope || function DedicatedWorkerGlobalScope() {};
  G.SharedWorkerGlobalScope = G.SharedWorkerGlobalScope || function SharedWorkerGlobalScope() {};
  try {
    Object.defineProperty(G.WorkerGlobalScope, Symbol.hasInstance, {
      value: function (v) { return v === G; },
      configurable: true
    });
    Object.defineProperty(G.DedicatedWorkerGlobalScope, Symbol.hasInstance, {
      value: function (v) { return v === G && G.__veyraWorkerKind === 'dedicated'; },
      configurable: true
    });
    Object.defineProperty(G.SharedWorkerGlobalScope, Symbol.hasInstance, {
      value: function (v) { return v === G && G.__veyraWorkerKind === 'shared'; },
      configurable: true
    });
  } catch (e) {}
  G.onmessage = null;
  G.onerror = null;
  G.onmessageerror = null;
})();

// Blob, File, FileReader, blob: URLs and the helpers the structured clone
// bridge calls. The bytes live in the shared Rust registry so page and worker
// see the same URLs.
(function () {
  var G = globalThis;
  var encoder = new TextEncoder();
  function bytesOf(part) {
    if (part instanceof Blob) return part._bytes;
    if (part instanceof ArrayBuffer) return new Uint8Array(part.slice(0));
    if (ArrayBuffer.isView(part)) return new Uint8Array(part.buffer.slice(part.byteOffset, part.byteOffset + part.byteLength));
    return encoder.encode(String(part));
  }
  function normalizeType(t) {
    t = t === undefined ? '' : String(t);
    return /[^\u0020-\u007e]/.test(t) ? '' : t.toLowerCase();
  }
  function make(proto, bytes, type) {
    var b = Object.create(proto);
    Object.defineProperty(b, '_bytes', { value: bytes });
    Object.defineProperty(b, '_type', { value: type });
    return b;
  }
  function Blob(parts, options) {
    if (!(this instanceof Blob)) throw new TypeError("Failed to construct 'Blob': Please use the 'new' operator.");
    var chunks = [], total = 0;
    if (parts !== undefined && parts !== null) {
      if (typeof parts !== 'object' || typeof parts[Symbol.iterator] !== 'function') {
        throw new TypeError("Failed to construct 'Blob': The provided value cannot be converted to a sequence.");
      }
      for (var part of parts) {
        var b = bytesOf(part);
        chunks.push(b);
        total += b.length;
      }
    }
    var bytes = new Uint8Array(total), at = 0;
    for (var i = 0; i < chunks.length; i++) { bytes.set(chunks[i], at); at += chunks[i].length; }
    Object.defineProperty(this, '_bytes', { value: bytes });
    Object.defineProperty(this, '_type', { value: normalizeType(options && options.type) });
  }
  Object.defineProperty(Blob.prototype, 'size', { get: function () { return this._bytes ? this._bytes.length : 0; }, configurable: true, enumerable: true });
  Object.defineProperty(Blob.prototype, 'type', { get: function () { return this._type || ''; }, configurable: true, enumerable: true });
  Blob.prototype.slice = function (start, end, contentType) {
    var n = this.size;
    function rel(v, d) {
      if (v === undefined) return d;
      v = Math.trunc(Number(v)) || 0;
      return v < 0 ? Math.max(n + v, 0) : Math.min(v, n);
    }
    var from = rel(start, 0), to = rel(end, n);
    return make(Blob.prototype, this._bytes.slice(from, Math.max(from, to)), normalizeType(contentType));
  };
  Blob.prototype.text = function () { return Promise.resolve(new TextDecoder().decode(this._bytes)); };
  Blob.prototype.arrayBuffer = function () { return Promise.resolve(this._bytes.slice().buffer); };
  Blob.prototype.bytes = function () { return Promise.resolve(this._bytes.slice()); };
  Object.defineProperty(Blob.prototype, Symbol.toStringTag, { value: 'Blob', configurable: true });
  G.Blob = Blob;

  var File = function File(bits, name, opts) {
    var b = new G.Blob(bits, opts);
    Object.setPrototypeOf(b, File.prototype);
    b.name = String(name);
    b.lastModified = (opts && opts.lastModified) || Date.now();
    b.webkitRelativePath = '';
    return b;
  };
  File.prototype = Object.create(Blob.prototype);
  File.prototype.constructor = File;
  G.File = File;

  function uuid() {
    if (G.crypto && typeof crypto.randomUUID === 'function') return crypto.randomUUID();
    return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, function (c) {
      var r = Math.random() * 16 | 0;
      return (c === 'x' ? r : (r & 3 | 8)).toString(16);
    });
  }
  URL.createObjectURL = function (obj) {
    if (!(obj instanceof Blob)) {
      throw new TypeError("Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.");
    }
    var origin = location.origin && location.origin !== 'null' ? location.origin : 'null';
    var url = 'blob:' + origin + '/' + uuid();
    if (typeof G.__veyraBlobUrlPut === 'function') {
      G.__veyraBlobUrlPut(url, obj._bytes || new Uint8Array(0), obj.type || '');
    }
    return url;
  };
  URL.revokeObjectURL = function (url) {
    if (typeof G.__veyraBlobUrlRevoke === 'function') G.__veyraBlobUrlRevoke(String(url));
  };
  Object.defineProperty(G, '__veyraBlobBytes', {
    value: function (url) {
      var u = String(url).split('#')[0];
      if (typeof G.__veyraBlobUrlGet === 'function') return G.__veyraBlobUrlGet(u);
      return undefined;
    }
  });

  function fire(target, type) {
    var ev = { type: type, target: target, currentTarget: target };
    var h = target['on' + type];
    if (typeof h === 'function') { try { h.call(target, ev); } catch (e) {} }
    var arr = target.__listeners && target.__listeners[type];
    if (arr && arr.length) {
      var copy = arr.slice();
      for (var i = 0; i < copy.length; i++) {
        try { copy[i].call(target, ev); } catch (e) {}
      }
    }
  }
  function FileReader() {
    this.readyState = 0; this.result = null; this.error = null;
    this.onload = this.onloadend = this.onerror = this.onloadstart = this.onprogress = this.onabort = null;
    this.__listeners = Object.create(null);
  }
  FileReader.prototype.addEventListener = function (type, fn) {
    if (typeof fn !== 'function') return;
    var arr = this.__listeners[type] || (this.__listeners[type] = []);
    if (arr.indexOf(fn) < 0) arr.push(fn);
  };
  FileReader.prototype.removeEventListener = function (type, fn) {
    var arr = this.__listeners[type];
    if (!arr) return;
    var i = arr.indexOf(fn);
    if (i >= 0) arr.splice(i, 1);
  };
  function read(kind) {
    return function (blob) {
      var self = this;
      self.readyState = 1;
      fire(self, 'loadstart');
      var bytes = blob && blob._bytes;
      Promise.resolve(bytes || new Uint8Array(0)).then(function (bytes) {
        var binary = '';
        if (kind === 'url' || kind === 'binary') {
          for (var i = 0; i < bytes.length; i += 8192) binary += String.fromCharCode.apply(null, bytes.subarray(i, i + 8192));
        }
        if (kind === 'text') self.result = new TextDecoder().decode(bytes);
        else if (kind === 'url') self.result = 'data:' + (blob.type || 'application/octet-stream') + ';base64,' + btoa(binary);
        else if (kind === 'buffer') self.result = bytes.slice().buffer;
        else self.result = binary;
        self.readyState = 2;
        fire(self, 'load');
        fire(self, 'loadend');
      }, function (e) {
        self.error = e; self.readyState = 2;
        fire(self, 'error'); fire(self, 'loadend');
      });
    };
  }
  FileReader.prototype.readAsText = read('text');
  FileReader.prototype.readAsDataURL = read('url');
  FileReader.prototype.readAsArrayBuffer = read('buffer');
  FileReader.prototype.readAsBinaryString = read('binary');
  FileReader.prototype.abort = function () { this.readyState = 2; fire(this, 'abort'); };
  FileReader.EMPTY = 0; FileReader.LOADING = 1; FileReader.DONE = 2;
  G.FileReader = FileReader;

  Object.defineProperty(G, '__veyraMakeBlob', {
    value: function (bytes, type) { return new Blob([bytes], { type: type || '' }); }
  });
  Object.defineProperty(G, '__veyraMakeFile', {
    value: function (bytes, name, type, lastModified) {
      return new File([bytes], String(name), { type: type || '', lastModified: lastModified });
    }
  });
  Object.defineProperty(G, '__veyraStructuredKind', {
    value: function (v) {
      if (v === null || typeof v !== 'object') return '';
      if (typeof Blob === 'function' && v instanceof Blob) {
        if (typeof File === 'function' && v instanceof File) return 'file';
        return 'blob';
      }
      if (v._isImageBitmap) return 'imagebitmap';
      if (Array.isArray(v) || v instanceof Date || v instanceof RegExp ||
          (typeof Map === 'function' && v instanceof Map) ||
          (typeof Set === 'function' && v instanceof Set) ||
          (typeof Promise === 'function' && v instanceof Promise) ||
          (typeof ArrayBuffer === 'function' && (v instanceof ArrayBuffer || ArrayBuffer.isView(v))) ||
          v instanceof Error || v instanceof Number || v instanceof String || v instanceof Boolean) return '';
      if (typeof WeakMap === 'function' && v instanceof WeakMap) return 'WeakMap';
      if (typeof WeakSet === 'function' && v instanceof WeakSet) return 'WeakSet';
      if (v === G) return G.__veyraWorkerKind === 'shared' ? 'SharedWorkerGlobalScope' : 'DedicatedWorkerGlobalScope';
      return '';
    }
  });
  G.ImageBitmap = G.ImageBitmap || function ImageBitmap() {};
  Object.defineProperty(G, '__veyraImageBitmapData', {
    value: function (bitmap) {
      if (!bitmap || !bitmap._data) return null;
      return { width: bitmap.width, height: bitmap.height, bytes: bitmap._data };
    }
  });
  Object.defineProperty(G, '__veyraImageBitmapCreate', {
    value: function (width, height, bytes) {
      var b = Object.create(G.ImageBitmap.prototype);
      b.width = width; b.height = height; b._data = bytes; b._isImageBitmap = true;
      b.close = function () { b.width = 0; b.height = 0; b._data = new Uint8Array(0); };
      return b;
    }
  });
  Object.defineProperty(G, '__veyraCloseImageBitmap', {
    value: function (bitmap) {
      if (bitmap && typeof bitmap.close === 'function') {
        try { bitmap.close(); } catch (e) {}
      }
    }
  });
})();

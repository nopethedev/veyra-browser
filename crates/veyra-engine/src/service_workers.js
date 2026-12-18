// Cache Storage plus the ServiceWorker page/container API and the
// ServiceWorkerGlobalScope helpers. Shared by the page prelude and the
// dedicated ServiceWorker thread; the worker branch is selected by
// __veyraWorkerKind === 'serviceworker'.
(function () {
  'use strict';
  var G = globalThis;
  var isServiceWorker = G.__veyraWorkerKind === 'serviceworker';
  var encoder = new TextEncoder();
  var decoder = new TextDecoder();

  function domError(name, message) {
    try { return new DOMException(message, name); }
    catch (e) { var err = new Error(message); err.name = name; return err; }
  }
  function typeError(message) { return domError('TypeError', message); }
  function parseJson(s) {
    if (s === undefined || s === null) return null;
    s = String(s);
    if (!s || s === 'null' || s === 'undefined') return null;
    try { return JSON.parse(s); } catch (e) { return null; }
  }
  function baseHref() {
    try {
      if (G.location && typeof G.location.href === 'string' && G.location.href) return G.location.href;
    } catch (e) {}
    return 'http://localhost/';
  }
  function resolveUrl(raw) {
    return new URL(String(raw), baseHref()).href;
  }
  function headersPairs(h) {
    if (!h) return [];
    if (Array.isArray(h)) {
      var arr = [];
      for (var i = 0; i < h.length; i++) {
        var p = h[i];
        if (Array.isArray(p) && p.length >= 2) arr.push([String(p[0]), String(p[1])]);
        else if (p && typeof p === 'object' && p.name) arr.push([String(p.name), String(p.value)]);
      }
      return arr;
    }
    if (h.__entries && Array.isArray(h.__entries)) {
      return h.__entries.map(function (p) { return [String(p[0]), String(p[1])]; });
    }
    if (typeof h.forEach === 'function') {
      var out = [];
      h.forEach(function (v, k) { out.push([String(k), String(v)]); });
      return out;
    }
    var obj = [];
    for (var k in h) {
      if (Object.prototype.hasOwnProperty.call(h, k) && typeof h[k] !== 'function') {
        obj.push([String(k), String(h[k])]);
      }
    }
    return obj;
  }
  function bytesOfBody(value) {
    if (value === undefined || value === null) return new Uint8Array(0);
    if (value instanceof Uint8Array) return value;
    if (value instanceof ArrayBuffer) return new Uint8Array(value.slice(0));
    if (ArrayBuffer.isView(value)) {
      return new Uint8Array(value.buffer.slice(value.byteOffset, value.byteOffset + value.byteLength));
    }
    if (value && value._bytes) return value._bytes;
    return encoder.encode(String(value));
  }
  function responseBytes(resp) {
    if (!resp) return new Uint8Array(0);
    var b = resp.__body_bytes;
    if (b) {
      if (b instanceof Uint8Array) return b;
      if (Array.isArray(b) || (typeof b === 'object' && typeof b.length === 'number')) {
        return new Uint8Array(Array.prototype.slice.call(b));
      }
    }
    if (typeof resp.__body === 'string') return encoder.encode(resp.__body);
    return new Uint8Array(0);
  }
  function responseHeadersPairs(resp) { return headersPairs(resp.headers); }
  function makeRequestLike(input) {
    if (input && typeof input === 'object' && typeof input.url === 'string') {
      var method = typeof input.method === 'string' ? input.method.toUpperCase() : 'GET';
      return {
        url: resolveUrl(input.url),
        method: method,
        headers: headersPairs(input.headers),
        request: input
      };
    }
    return {
      url: resolveUrl(input),
      method: 'GET',
      headers: [],
      request: null
    };
  }
  function requestJson(req) {
    return JSON.stringify({ url: req.url, method: req.method, headers: req.headers });
  }
  function makeResponseFromEntry(e) {
    var bytes = new Uint8Array(e.body || []);
    var text = decoder.decode(bytes);
    var res;
    try {
      res = new Response(text, {
        status: e.status === undefined ? 200 : e.status,
        statusText: e.statusText || '',
        headers: e.headers || e.responseHeaders || []
      });
    } catch (err) {
      res = new Response(text, { headers: e.headers || e.responseHeaders || [] });
      try { res.status = e.status; } catch (x) {}
    }
    try { res.url = e.responseUrl || e.url || ''; } catch (x) {}
    try { res.type = e.type || 'basic'; } catch (x) {}
    try { res.redirected = !!e.redirected; } catch (x) {}
    try { res.__body_bytes = bytes; } catch (x) {}
    try { res.__body = text; } catch (x) {}
    return res;
  }
  function serializeResponse(resp) {
    if (!resp || typeof resp !== 'object' || resp.status === undefined) {
      throw typeError("Failed to execute 'respondWith' on 'FetchEvent': The provided value is not of type 'Response'.");
    }
    var bytes = responseBytes(resp);
    var headers = responseHeadersPairs(resp);
    var text = (typeof resp.__body === 'string') ? resp.__body : decoder.decode(bytes);
    var out = {
      status: Number(resp.status) || 0,
      statusText: String(resp.statusText || ''),
      headers: headers,
      body: Array.prototype.slice.call(bytes),
      url: String(resp.url || ''),
      type: String(resp.type || 'basic'),
      redirected: !!resp.redirected
    };
    if (typeof resp.__body !== 'string') out.text = text;
    return out;
  }
  function fetchJsonToEntry(j, fallbackUrl) {
    var bytes = new Uint8Array(j.body || []);
    return {
      url: j.url || fallbackUrl,
      method: 'GET',
      headers: [],
      status: j.status,
      statusText: '',
      responseHeaders: j.headers || [],
      body: Array.prototype.slice.call(bytes),
      responseUrl: j.url || fallbackUrl,
      type: 'basic',
      redirected: false
    };
  }

  // ---- Cache Storage API (Window, Worker and ServiceWorker) ----------------
  function Cache(name) {
    if (!(this instanceof Cache)) throw typeError("Failed to construct 'Cache': Please use the 'new' operator.");
    this.__name = String(name);
  }
  Object.defineProperty(Cache.prototype, Symbol.toStringTag, { value: 'Cache', configurable: true });
  Cache.prototype.__native = function (fn, args) {
    if (typeof G[fn] !== 'function') return Promise.reject(typeError('Cache Storage is unavailable'));
    try { return Promise.resolve(G[fn].apply(G, args)); }
    catch (e) { return Promise.reject(e); }
  };
  Cache.prototype.add = function (request) {
    var req = makeRequestLike(request);
    if (req.method !== 'GET') return Promise.reject(typeError("Failed to execute 'add' on 'Cache': Request method is not GET."));
    return this.addAll([request]).then(function () {});
  };
  Cache.prototype.addAll = function (requests) {
    if (!Array.isArray(requests)) return Promise.reject(typeError("Failed to execute 'addAll' on 'Cache': The provided value cannot be converted to a sequence."));
    var reqs = requests.map(makeRequestLike);
    for (var i = 0; i < reqs.length; i++) {
      if (reqs[i].method !== 'GET') {
        return Promise.reject(typeError("Failed to execute 'addAll' on 'Cache': Request method is not GET."));
      }
    }
    var self = this;
    var entries = [];
    var chain = Promise.resolve();
    reqs.forEach(function (req) {
      chain = chain.then(function () {
        if (typeof G.__veyraCacheFetch !== 'function') throw typeError('Cache Storage is unavailable');
        var raw;
        try { raw = G.__veyraCacheFetch(req.url); }
        catch (e) { throw e; }
        var j = parseJson(raw);
        if (!j || !j.ok) throw typeError('Failed to fetch: ' + ((j && j.error) || req.url));
        if (j.status < 200 || j.status >= 300) throw typeError('Request failed: HTTP ' + j.status);
        var entry = fetchJsonToEntry(j, req.url);
        // Keep the stored request headers (Vary matching).
        entry.headers = req.headers;
        entries.push(entry);
      });
    });
    return chain.then(function () {
      for (var i = 0; i < entries.length; i++) {
        var err = G.__veyraCachePut(self.__name, JSON.stringify(entries[i]));
        if (err) throw typeError(err);
      }
    });
  };
  Cache.prototype.put = function (request, response) {
    var req = makeRequestLike(request);
    if (req.method !== 'GET') return Promise.reject(typeError("Failed to execute 'put' on 'Cache': Request method is not GET."));
    var self = this;
    return Promise.resolve().then(function () {
      var r = serializeResponse(response);
      var entry = {
        url: req.url,
        method: req.method,
        headers: req.headers,
        status: r.status,
        statusText: r.statusText,
        responseHeaders: r.headers,
        body: r.body,
        responseUrl: r.url,
        type: r.type,
        redirected: r.redirected
      };
      if (typeof G.__veyraCachePut !== 'function') throw typeError('Cache Storage is unavailable');
      var err = G.__veyraCachePut(self.__name, JSON.stringify(entry));
      if (err) throw typeError(err);
    });
  };
  Cache.prototype.match = function (request, options) {
    var req = makeRequestLike(request);
    var opts = options && typeof options === 'object' ? options : {};
    var self = this;
    return Promise.resolve().then(function () {
      if (typeof G.__veyraCacheMatch !== 'function') return null;
      var raw = G.__veyraCacheMatch(self.__name, requestJson(req), JSON.stringify(opts));
      var e = parseJson(raw);
      return e ? makeResponseFromEntry(e) : undefined;
    });
  };
  Cache.prototype.matchAll = function (request, options) {
    var req = makeRequestLike(request);
    var opts = options && typeof options === 'object' ? options : {};
    var self = this;
    return Promise.resolve().then(function () {
      if (typeof G.__veyraCacheMatchAll !== 'function') return [];
      var raw = G.__veyraCacheMatchAll(self.__name, requestJson(req), JSON.stringify(opts));
      var arr = parseJson(raw) || [];
      return arr.map(makeResponseFromEntry);
    });
  };
  Cache.prototype.delete = function (request, options) {
    var req = makeRequestLike(request);
    var opts = options && typeof options === 'object' ? options : {};
    var self = this;
    return Promise.resolve().then(function () {
      if (typeof G.__veyraCacheDeleteMatches !== 'function') return false;
      return !!G.__veyraCacheDeleteMatches(self.__name, requestJson(req), JSON.stringify(opts));
    });
  };
  Cache.prototype.keys = function (request, options) {
    var hasReq = request !== undefined && request !== null;
    var req = hasReq ? makeRequestLike(request) : null;
    var opts = options && typeof options === 'object' ? options : {};
    var self = this;
    return Promise.resolve().then(function () {
      if (typeof G.__veyraCacheKeys !== 'function') return [];
      var raw = G.__veyraCacheKeys(self.__name, req ? requestJson(req) : null, JSON.stringify(opts));
      var arr = parseJson(raw) || [];
      return arr.map(function (info) {
        try { return new Request(info.url, { method: info.method || 'GET', headers: info.headers || [] }); }
        catch (e) {
          var fallback = { url: info.url, method: info.method || 'GET', headers: new Headers(info.headers || []) };
          return fallback;
        }
      });
    });
  };

  function CacheStorage() {
    if (!(this instanceof CacheStorage)) throw typeError("Failed to construct 'CacheStorage': Please use the 'new' operator.");
  }
  Object.defineProperty(CacheStorage.prototype, Symbol.toStringTag, { value: 'CacheStorage', configurable: true });
  CacheStorage.prototype.open = function (name) {
    if (arguments.length < 1) return Promise.reject(typeError("Failed to execute 'open' on 'CacheStorage': 1 argument required, but only 0 present."));
    name = String(name);
    try {
      if (typeof G.__veyraCacheOpen !== 'function') return Promise.reject(typeError('Cache Storage is unavailable'));
      G.__veyraCacheOpen(name);
      return Promise.resolve(new Cache(name));
    } catch (e) { return Promise.reject(e); }
  };
  CacheStorage.prototype.has = function (name) {
    name = String(name);
    try {
      if (typeof G.__veyraCacheHas !== 'function') return Promise.resolve(false);
      return Promise.resolve(!!G.__veyraCacheHas(name));
    } catch (e) { return Promise.reject(e); }
  };
  CacheStorage.prototype.delete = function (name) {
    name = String(name);
    try {
      if (typeof G.__veyraCacheDrop !== 'function') return Promise.resolve(false);
      return Promise.resolve(!!G.__veyraCacheDrop(name));
    } catch (e) { return Promise.reject(e); }
  };
  CacheStorage.prototype.keys = function () {
    try {
      if (typeof G.__veyraCacheNames !== 'function') return Promise.resolve([]);
      return Promise.resolve(parseJson(G.__veyraCacheNames()) || []);
    } catch (e) { return Promise.reject(e); }
  };
  CacheStorage.prototype.match = function (request, options) {
    if (request === undefined || request === null) return Promise.resolve(undefined);
    var req = makeRequestLike(request);
    var opts = options && typeof options === 'object' ? options : {};
    try {
      if (typeof G.__veyraCacheMatchAny !== 'function') return Promise.resolve(undefined);
      var e = parseJson(G.__veyraCacheMatchAny(requestJson(req), JSON.stringify(opts)));
      return Promise.resolve(e ? makeResponseFromEntry(e) : undefined);
    } catch (err) { return Promise.reject(err); }
  };

  var cacheStorage = new CacheStorage();
  try { Object.defineProperty(G, 'caches', { value: cacheStorage, writable: true, configurable: true, enumerable: true }); }
  catch (e) { G.caches = cacheStorage; }
  try {
    G.CacheStorage = CacheStorage;
    G.Cache = Cache;
    if (G.caches && G.caches.constructor) {
      try { Object.defineProperty(CacheStorage, 'prototype', { value: CacheStorage.prototype, configurable: false }); } catch (e2) {}
    }
  } catch (e) {}

  // ---- Registration helpers shared by pages and workers -------------------
  function swNativePromise(name, args, mapOk) {
    return new Promise(function (resolve, reject) {
      try {
        if (typeof G[name] !== 'function') {
          return reject(typeError('Service Worker API is unavailable'));
        }
        var raw = G[name].apply(G, args);
        var res = parseJson(raw);
        if (!res || res.ok === false) {
          return reject(domError((res && res.name) || 'InvalidStateError',
            (res && res.message) || 'ServiceWorker operation failed'));
        }
        resolve(mapOk ? mapOk(res) : undefined);
      } catch (e) { reject(e); }
    });
  }

  function makeNavigationPreload(scope) {
    var manager = {
      enable: function () {
        return swNativePromise('__veyraSwNavPreloadEnable', [scope], null);
      },
      disable: function () {
        return swNativePromise('__veyraSwNavPreloadDisable', [scope], null);
      },
      setHeaderValue: function (value) {
        if (arguments.length < 1) {
          return Promise.reject(typeError("Failed to execute 'setHeaderValue' on 'NavigationPreloadManager': 1 argument required, but only 0 present."));
        }
        return swNativePromise('__veyraSwNavPreloadSetHeader', [scope, String(value)], null);
      },
      getState: function () {
        return swNativePromise('__veyraSwNavPreloadState', [scope], function (res) {
          return { enabled: !!res.enabled, headerValue: String(res.headerValue) };
        });
      }
    };
    try { Object.defineProperty(manager, Symbol.toStringTag, { value: 'NavigationPreloadManager', configurable: true }); } catch (e) {}
    return manager;
  }

  function makeSyncManager(scope) {
    var manager = {
      register: function (tag) {
        if (arguments.length < 1) {
          return Promise.reject(typeError("Failed to execute 'register' on 'SyncManager': 1 argument required, but only 0 present."));
        }
        return swNativePromise('__veyraSwSyncRegister', [scope, String(tag)], null);
      },
      getTags: function () {
        return swNativePromise('__veyraSwSyncGetTags', [scope], function (res) {
          return (res.tags || []).map(function (t) { return String(t); });
        });
      },
      unregister: function (tag) {
        if (arguments.length < 1) {
          return Promise.reject(typeError("Failed to execute 'unregister' on 'SyncManager': 1 argument required, but only 0 present."));
        }
        return swNativePromise('__veyraSwSyncUnregister', [scope, String(tag)], function (res) {
          return !!res.removed;
        });
      }
    };
    try { Object.defineProperty(manager, Symbol.toStringTag, { value: 'SyncManager', configurable: true }); } catch (e) {}
    return manager;
  }

  function installPermissionsApi() {
    var nav = G.navigator;
    if (!nav) return;
    var statuses = Object.create(null);
    var localStates = Object.create(null);
    function readState(name) {
      try {
        if (typeof G.__veyraPermissionsState === 'function') {
          var s = G.__veyraPermissionsState(name);
          if (typeof s === 'string' && s) return s;
        }
      } catch (e) {}
      return localStates[name] || 'granted';
    }
    function writeState(name, value) {
      localStates[name] = value;
      try {
        if (typeof G.__veyraPermissionsSetState === 'function') {
          G.__veyraPermissionsSetState(name, value);
        }
      } catch (e) {}
    }
    function PermissionStatus() { throw typeError('Illegal constructor'); }
    PermissionStatus.prototype.addEventListener = function (type, fn, opts) {
      if (typeof fn !== 'function' && !(fn && typeof fn.handleEvent === 'function')) return;
      type = String(type);
      var arr = this.__listeners[type] || (this.__listeners[type] = []);
      for (var i = 0; i < arr.length; i++) if (arr[i].fn === fn) return;
      arr.push({ fn: fn, once: !!(opts && opts.once) });
    };
    PermissionStatus.prototype.removeEventListener = function (type, fn) {
      var arr = this.__listeners[String(type)];
      if (!arr) return;
      for (var i = 0; i < arr.length; i++) if (arr[i].fn === fn) { arr.splice(i, 1); return; }
    };
    PermissionStatus.prototype.dispatchEvent = function (ev) {
      if (!ev || !ev.type) return true;
      ev.target = this;
      ev.currentTarget = this;
      if (ev.defaultPrevented === undefined) ev.defaultPrevented = false;
      var h = this.onchange;
      if (typeof h === 'function') { try { h.call(this, ev); } catch (e) {} }
      var arr = this.__listeners[String(ev.type)];
      if (arr && arr.length) {
        var copy = arr.slice();
        for (var i = 0; i < copy.length; i++) {
          var rec = copy[i];
          if (rec.once) {
            var idx = arr.indexOf(rec);
            if (idx >= 0) arr.splice(idx, 1);
          }
          try {
            if (typeof rec.fn === 'function') rec.fn.call(this, ev);
            else if (rec.fn && typeof rec.fn.handleEvent === 'function') rec.fn.handleEvent(ev);
          } catch (e) {}
        }
      }
      return !ev.defaultPrevented;
    };
    try { Object.defineProperty(PermissionStatus.prototype, Symbol.toStringTag, { value: 'PermissionStatus', configurable: true }); } catch (e) {}
    function makeStatus(name) {
      var st = Object.create(PermissionStatus.prototype);
      st.__listeners = Object.create(null);
      st.onchange = null;
      Object.defineProperty(st, 'name', { value: name, enumerable: true, configurable: true });
      Object.defineProperty(st, 'state', {
        get: function () { return readState(name); },
        set: function (value) {
          var old = readState(name);
          var next = String(value);
          if (next === old) return;
          writeState(name, next);
          var ev = {
            type: 'change',
            target: st,
            currentTarget: st,
            defaultPrevented: false,
            preventDefault: function () { this.defaultPrevented = true; },
            stopPropagation: function () {},
            stopImmediatePropagation: function () {}
          };
          st.dispatchEvent(ev);
        },
        enumerable: true, configurable: true
      });
      return st;
    }
    function Permissions() { throw typeError('Illegal constructor'); }
    Permissions.prototype.query = function (desc) {
      try {
        if (arguments.length < 1 || !desc || typeof desc !== 'object') {
          return Promise.reject(typeError("Failed to execute 'query' on 'Permissions': 1 argument required, but only 0 present."));
        }
        if (desc.name === undefined || desc.name === null) {
          return Promise.reject(typeError("Failed to execute 'query' on 'Permissions': required member name is undefined."));
        }
        var name = String(desc.name);
        if (!name) {
          return Promise.reject(typeError("Failed to execute 'query' on 'Permissions': required member name is empty."));
        }
        if (!statuses[name]) statuses[name] = makeStatus(name);
        return Promise.resolve(statuses[name]);
      } catch (e) { return Promise.reject(e); }
    };
    try { Object.defineProperty(Permissions.prototype, Symbol.toStringTag, { value: 'Permissions', configurable: true }); } catch (e) {}
    var permissions = Object.create(Permissions.prototype);
    try { Object.defineProperty(G, 'PermissionStatus', { value: PermissionStatus, writable: true, configurable: true }); } catch (e) { G.PermissionStatus = PermissionStatus; }
    try { Object.defineProperty(G, 'Permissions', { value: Permissions, writable: true, configurable: true }); } catch (e) { G.Permissions = Permissions; }
    try {
      Object.defineProperty(nav, 'permissions', { value: permissions, writable: true, configurable: true, enumerable: true });
    } catch (e) { try { nav.permissions = permissions; } catch (e2) {} }
  }

  function periodicPermissionState() {
    var perms = G.navigator && G.navigator.permissions;
    if (!perms || typeof perms.query !== 'function') return Promise.resolve('granted');
    try {
      return Promise.resolve(perms.query({ name: 'periodic-background-sync' })).then(
        function (st) { return st && typeof st.state === 'string' ? st.state : 'denied'; },
        function () { return 'denied'; }
      );
    } catch (e) { return Promise.resolve('denied'); }
  }

  function makePeriodicSyncManager(scope) {
    var manager = {
      register: function (tag, options) {
        if (arguments.length < 1) {
          return Promise.reject(typeError("Failed to execute 'register' on 'PeriodicSyncManager': 1 argument required, but only 0 present."));
        }
        if (arguments.length < 2 || !options || typeof options !== 'object') {
          return Promise.reject(typeError("Failed to execute 'register' on 'PeriodicSyncManager': required member minInterval is undefined."));
        }
        var minInterval = Number(options.minInterval);
        if (minInterval !== minInterval || minInterval === Infinity || minInterval <= 0) {
          return Promise.reject(typeError("Failed to execute 'register' on 'PeriodicSyncManager': The minInterval must be a positive number."));
        }
        var tagStr = String(tag);
        if (tagStr === '') {
          return Promise.reject(typeError("Failed to execute 'register' on 'PeriodicSyncManager': The tag must not be empty."));
        }
        return periodicPermissionState().then(function (state) {
          if (state !== 'granted') {
            return Promise.reject(domError('NotAllowedError', "Failed to execute 'register' on 'PeriodicSyncManager': The user denied permission to use periodic background sync."));
          }
          return swNativePromise('__veyraSwPeriodicRegister', [scope, tagStr, minInterval], null);
        });
      },
      getTags: function () {
        return swNativePromise('__veyraSwPeriodicGetTags', [scope], function (res) {
          return (res.tags || []).map(function (t) { return String(t); });
        });
      },
      unregister: function (tag) {
        if (arguments.length < 1) {
          return Promise.reject(typeError("Failed to execute 'unregister' on 'PeriodicSyncManager': 1 argument required, but only 0 present."));
        }
        return swNativePromise('__veyraSwPeriodicUnregister', [scope, String(tag)], null);
      }
    };
    try { Object.defineProperty(manager, Symbol.toStringTag, { value: 'PeriodicSyncManager', configurable: true }); } catch (e) {}
    return manager;
  }

  installPermissionsApi();

  if (isServiceWorker) {
    installServiceWorkerGlobal();
  } else {
    installPageContainer();
  }

  // -------------------------------------------------------------------------
  // ServiceWorkerGlobalScope
  // -------------------------------------------------------------------------
  function installServiceWorkerGlobal() {
    var meta = parseJson(G.__veyraSwMeta) || {};
    var scopeUrl = String(meta.scope || '');
    G.__veyraSwWorkerId = meta.workerId || 0;

    function ServiceWorkerGlobalScope() { throw typeError('Illegal constructor'); }
    var WGS = G.WorkerGlobalScope || function WorkerGlobalScope() {};
    ServiceWorkerGlobalScope.prototype = Object.create(WGS.prototype || Object.prototype);
    try { Object.defineProperty(ServiceWorkerGlobalScope.prototype, Symbol.toStringTag, { value: 'ServiceWorkerGlobalScope', configurable: true }); } catch (e) {}
    try {
      Object.defineProperty(ServiceWorkerGlobalScope, Symbol.hasInstance, {
        value: function (v) { return v === G; }, configurable: true
      });
    } catch (e) {}
    G.ServiceWorkerGlobalScope = ServiceWorkerGlobalScope;

    function ExtendableEvent() { throw typeError('Illegal constructor'); }
    function InstallEvent() { throw typeError('Illegal constructor'); }
    function ActivateEvent() { throw typeError('Illegal constructor'); }
    function FetchEvent() { throw typeError('Illegal constructor'); }
    function ExtendableMessageEvent() { throw typeError('Illegal constructor'); }
    function SyncEvent() { throw typeError('Illegal constructor'); }
    function PeriodicSyncEvent() { throw typeError('Illegal constructor'); }
    G.ExtendableEvent = ExtendableEvent;
    G.InstallEvent = InstallEvent;
    G.ActivateEvent = ActivateEvent;
    G.FetchEvent = FetchEvent;
    G.ExtendableMessageEvent = ExtendableMessageEvent;
    G.SyncEvent = SyncEvent;
    G.PeriodicSyncEvent = PeriodicSyncEvent;

    function makeWorkerInfo(info) {
      var obj = {
        scriptURL: info.scriptURL,
        state: info.state,
        onstatechange: null,
        addEventListener: function () {},
        removeEventListener: function () {}
      };
      Object.defineProperty(obj, 'state', {
        get: function () {
          try {
            var reg = parseJson(G.__veyraSwSelfRegistration());
            if (reg) {
              var list = [reg.installing, reg.waiting, reg.active];
              for (var i = 0; i < list.length; i++) {
                if (list[i] && list[i].id === info.id) return list[i].state;
              }
            }
          } catch (e) {}
          return info.state;
        },
        enumerable: true, configurable: true
      });
      return obj;
    }

    function makeRegistration() {
      var reg = { updateViaCache: 'imports' };
      Object.defineProperty(reg, 'scope', { value: scopeUrl, enumerable: true, configurable: true });
      function slot(name) {
        Object.defineProperty(reg, name, {
          get: function () {
            try {
              var info = parseJson(G.__veyraSwSelfRegistration());
              return info && info[name] ? makeWorkerInfo(info[name]) : null;
            } catch (e) { return null; }
          },
          enumerable: true, configurable: true
        });
      }
      slot('installing'); slot('waiting'); slot('active');
      reg.navigationPreload = makeNavigationPreload(scopeUrl);
      reg.sync = makeSyncManager(scopeUrl);
      reg.periodicSync = makePeriodicSyncManager(scopeUrl);
      reg.onupdatefound = null;
      reg.unregister = function () { return Promise.resolve(false); };
      reg.update = function () { return Promise.resolve(reg); };
      reg.addEventListener = function () {};
      reg.removeEventListener = function () {};
      return reg;
    }
    var registration = makeRegistration();
    G.registration = registration;
    try { Object.defineProperty(G, 'scope', { value: scopeUrl, writable: false, enumerable: true, configurable: true }); }
    catch (e) { G.scope = scopeUrl; }

    G.skipWaiting = function skipWaiting() {
      return new Promise(function (resolve, reject) {
        try {
          if (typeof G.__veyraSwSkipWaiting === 'function') resolve(!!G.__veyraSwSkipWaiting());
          else resolve(false);
        } catch (e) { reject(e); }
      });
    };

    function makeClient(info) {
      var c = {
        id: String(info.id),
        url: info.url,
        type: info.type || 'window',
        frameType: 'top-level',
        focused: false,
        visibilityState: 'visible',
        onfocus: null,
        focus: function () { return Promise.resolve(c); }
      };
      c.postMessage = function (message, transfer) {
        if (typeof G.__veyraSwPostClient === 'function') {
          return G.__veyraSwPostClient(info.id, message, transfer || []);
        }
      };
      return c;
    }
    var clients = {
      claim: function claim() {
        return new Promise(function (resolve, reject) {
          try {
            if (typeof G.__veyraSwClientsClaim === 'function') resolve(!!G.__veyraSwClientsClaim());
            else resolve(false);
          } catch (e) { reject(e); }
        });
      },
      matchAll: function matchAll(options) {
        try {
          var opts = options && typeof options === 'object'
            ? { includeUncontrolled: !!options.includeUncontrolled, type: options.type || '' }
            : {};
          var arr = parseJson(G.__veyraSwClientsMatch(JSON.stringify(opts))) || [];
          return Promise.resolve(arr.map(makeClient));
        } catch (e) { return Promise.reject(e); }
      },
      get: function get(id) {
        try {
          var info = parseJson(G.__veyraSwClientsGet(String(id)));
          return Promise.resolve(info ? makeClient(info) : undefined);
        } catch (e) { return Promise.reject(e); }
      }
    };
    G.clients = clients;

    function makeEvent(type) {
      var ev = {
        type: type,
        target: G,
        currentTarget: G,
        srcElement: G,
        defaultPrevented: false,
        cancelable: false,
        bubbles: false,
        __waits: [],
        waitUntil: function (p) {
          this.__waits.push(p);
        },
        preventDefault: function () { this.defaultPrevented = true; },
        stopPropagation: function () {},
        stopImmediatePropagation: function () {}
      };
      return ev;
    }

    function trackPromise(p) {
      var rec = { done: false, ok: false, value: undefined, error: undefined };
      Promise.resolve(p).then(function (v) { rec.done = true; rec.ok = true; rec.value = v; },
        function (e) { rec.done = true; rec.ok = false; rec.error = e; });
      return rec;
    }
    function errorText(e) {
      if (!e) return 'error';
      if (typeof e === 'object' && e.message) return (e.name ? e.name + ': ' : '') + e.message;
      return String(e);
    }

    function makeFetchRequest(info) {
      var bytes = new Uint8Array(info.body || []);
      var headers = info.headers || [];
      var req;
      try {
        req = new Request(info.url, { method: info.method || 'GET', headers: headers });
      } catch (e) {
        req = { url: info.url, method: info.method || 'GET', headers: new Headers(headers) };
      }
      try { req.url = info.url; } catch (e) {}
      try { req.method = info.method || 'GET'; } catch (e) {}
      try { req.mode = info.mode || 'cors'; } catch (e) {}
      try { req.destination = info.destination || ''; } catch (e) {}
      try { req.redirect = info.redirect || 'follow'; } catch (e) {}
      try { req.credentials = info.credentials || 'same-origin'; } catch (e) {}
      try { req.referrer = info.referrer || ''; } catch (e) {}
      try { req.bodyUsed = false; } catch (e) {}
      try { req.__body_bytes = bytes; req.__body = decoder.decode(bytes); } catch (e) {}
      try {
        req.text = function () { return Promise.resolve(decoder.decode(bytes)); };
        req.json = function () { return Promise.resolve(JSON.parse(decoder.decode(bytes))); };
        req.arrayBuffer = function () { return Promise.resolve(bytes.slice().buffer); };
        req.bytes = function () { return Promise.resolve(bytes.slice()); };
        req.clone = function () { return makeFetchRequest(info); };
      } catch (e) {}
      return req;
    }

    var currentFetch = null;
    var currentLifecycle = null;
    var pendingPreloads = [];

    G.__veyraSwFetchBegin = function (requestJsonStr) {
      var info = parseJson(requestJsonStr) || {};
      var req = makeFetchRequest(info);
      var ev = makeEvent('fetch');
      ev.request = req;
      ev.clientId = info.clientId ? String(info.clientId) : '';
      ev.resultingClientId = '';
      ev.handled = null;
      ev.__responded = false;
      ev.__respondedPromise = null;
      ev.preloadResponse = Promise.resolve(undefined);
      if (info.preloadToken) {
        ev.preloadResponse = new Promise(function (resolve, reject) {
          pendingPreloads.push({ token: info.preloadToken, resolve: resolve, reject: reject });
        });
      }
      ev.respondWith = function (p) {
        if (ev.__responded) {
          throw typeError("Failed to execute 'respondWith' on 'FetchEvent': The event has already been responded to.");
        }
        ev.__responded = true;
        ev.__respondedPromise = p;
      };
      ev.passThroughOnException = function () {};
      ev.__waits = [];
      try { G.__veyraWorkerDispatch('fetch', ev); }
      catch (e) { return 'none'; }
      if (!ev.__responded) {
        currentFetch = null;
        return 'none';
      }
      currentFetch = {
        response: trackPromise(ev.__respondedPromise),
        waits: ev.__waits.map(trackPromise)
      };
      return 'wait';
    };

    G.__veyraSwFetchPoll = function () {
      if (pendingPreloads.length) {
        var keep = [];
        for (var p = 0; p < pendingPreloads.length; p++) {
          var entry = pendingPreloads[p];
          var raw = '';
          try {
            if (typeof G.__veyraSwPreloadPoll === 'function') raw = G.__veyraSwPreloadPoll(entry.token);
          } catch (e) { raw = ''; }
          var ps = parseJson(raw);
          if (ps && ps.state === 'done') {
            if (ps.ok && ps.response) {
              try { entry.resolve(makeResponseFromEntry(ps.response)); }
              catch (e2) { entry.reject(e2); }
            } else if (ps.ok) {
              entry.resolve(undefined);
            } else {
              entry.reject(domError('NetworkError', ps.error || 'Navigation preload failed'));
            }
          } else if (ps && ps.state === 'none') {
            entry.resolve(undefined);
          } else {
            keep.push(entry);
          }
        }
        pendingPreloads = keep;
      }
      var state = currentFetch;
      if (!state) return '';
      if (!state.response.done) return '';
      for (var i = 0; i < state.waits.length; i++) {
        if (!state.waits[i].done) return '';
      }
      currentFetch = null;
      if (!state.response.ok) {
        return JSON.stringify({ ok: false, error: errorText(state.response.error) });
      }
      try {
        var resp = state.response.value;
        var out = serializeResponse(resp);
        return JSON.stringify({ ok: true, response: out });
      } catch (e) {
        return JSON.stringify({ ok: false, error: errorText(e) });
      }
    };

    G.__veyraSwDispatchLifecycle = function (type) {
      var ev = makeEvent(String(type));
      ev.__waits = [];
      try { G.__veyraWorkerDispatch(String(type), ev); }
      catch (e) {
        currentLifecycle = { failed: errorText(e) };
        return '';
      }
      currentLifecycle = { waits: ev.__waits.map(trackPromise) };
      return '';
    };

    G.__veyraSwDispatchSync = function (tag) {
      var ev = makeEvent('sync');
      ev.tag = String(tag);
      try { G.__veyraWorkerDispatch('sync', ev); }
      catch (e) {
        currentLifecycle = { failed: errorText(e) };
        return '';
      }
      currentLifecycle = { waits: ev.__waits.map(trackPromise) };
      return '';
    };

    G.__veyraSwDispatchPeriodicSync = function (tag) {
      var ev = makeEvent('periodicsync');
      ev.tag = String(tag);
      try { G.__veyraWorkerDispatch('periodicsync', ev); }
      catch (e) {
        currentLifecycle = { failed: errorText(e) };
        return '';
      }
      currentLifecycle = { waits: ev.__waits.map(trackPromise) };
      return '';
    };

    G.__veyraSwLifecyclePoll = function () {
      var state = currentLifecycle;
      if (!state) return JSON.stringify({ ok: true });
      if (state.failed) {
        var msg = state.failed;
        currentLifecycle = null;
        return JSON.stringify({ ok: false, error: msg });
      }
      for (var i = 0; i < state.waits.length; i++) {
        if (!state.waits[i].done) return '';
      }
      var error = null;
      for (var j = 0; j < state.waits.length; j++) {
        if (!state.waits[j].ok) { error = errorText(state.waits[j].error); break; }
      }
      currentLifecycle = null;
      return error ? JSON.stringify({ ok: false, error: error }) : JSON.stringify({ ok: true });
    };

    G.__veyraSwDeliverMessage = function (data, ports, sourceJson) {
      var sInfo = parseJson(sourceJson);
      var source = null;
      if (sInfo) {
        source = makeClient(sInfo);
      }
      var ev = makeEvent('message');
      ev.data = data;
      ev.ports = ports || [];
      ev.source = source;
      ev.origin = '';
      ev.lastEventId = '';
      try { G.__veyraWorkerDispatch('message', ev); } catch (e) {}
      for (var i = 0; i < (ev.__waits || []).length; i++) {
        try { Promise.resolve(ev.__waits[i]).catch(function () {}); } catch (e) {}
      }
    };

    G.oninstall = null;
    G.onactivate = null;
    G.onfetch = null;
    G.onsync = null;
    G.onperiodicsync = null;
    try { Object.defineProperty(G, Symbol.toStringTag, { value: 'ServiceWorkerGlobalScope', configurable: true }); } catch (e) {}
  }

  // -------------------------------------------------------------------------
  // Window ServiceWorkerContainer
  // -------------------------------------------------------------------------
  function installPageContainer() {
    var listeners = Object.create(null);
    var registrationObjects = Object.create(null);
    var pendingUpdateScopes = [];

    function makeError(info) {
      return domError((info && info.name) || 'Error', (info && info.message) || 'ServiceWorker operation failed');
    }
    function serviceWorkerObject(info) {
      if (!info) return null;
      var obj = {
        scriptURL: String(info.scriptURL || ''),
        onstatechange: null,
        addEventListener: function () {},
        removeEventListener: function () {},
        dispatchEvent: function () { return true; }
      };
      Object.defineProperty(obj, 'state', {
        get: function () {
          try {
            if (typeof G.__veyraSwWorkerInfo === 'function') {
              var latest = parseJson(G.__veyraSwWorkerInfo(info.id));
              if (latest && latest.state) return latest.state;
            }
          } catch (e) {}
          return String(info.state || 'parsed');
        },
        enumerable: true, configurable: true
      });
      obj.postMessage = function (message, transfer) {
        if (typeof G.__veyraSwPostMessage === 'function') {
          G.__veyraSwPostMessage(info.id, message, transfer || []);
        }
      };
      try { Object.defineProperty(obj, Symbol.toStringTag, { value: 'ServiceWorker', configurable: true }); } catch (e) {}
      return obj;
    }

    function ServiceWorkerRegistration(scope) {
      this.__scope = String(scope);
      this.scope = String(scope);
      this.updateViaCache = 'imports';
      this.onupdatefound = null;
      this.__listeners = Object.create(null);
      this.navigationPreload = makeNavigationPreload(this.__scope);
      this.sync = makeSyncManager(this.__scope);
      this.periodicSync = makePeriodicSyncManager(this.__scope);
      var self = this;
      function slot(name) {
        Object.defineProperty(self, name, {
          get: function () {
            try {
              var info = parseJson(G.__veyraSwRegistrationInfo(self.__scope));
              return info && info[name] ? serviceWorkerObject(info[name]) : null;
            } catch (e) { return null; }
          },
          enumerable: true, configurable: true
        });
      }
      slot('installing'); slot('waiting'); slot('active');
    }
    Object.defineProperty(ServiceWorkerRegistration.prototype, Symbol.toStringTag, { value: 'ServiceWorkerRegistration', configurable: true });
    ServiceWorkerRegistration.prototype.unregister = function () {
      var self = this;
      return new Promise(function (resolve, reject) {
        try {
          if (typeof G.__veyraSwUnregister !== 'function') return resolve(false);
          resolve(!!G.__veyraSwUnregister(self.__scope));
        } catch (e) { reject(e); }
      });
    };
    ServiceWorkerRegistration.prototype.update = function () {
      var self = this;
      return new Promise(function (resolve, reject) {
        try {
          var info = parseJson(G.__veyraSwUpdate(self.__scope));
          if (!info || !info.ok) return reject(makeError(info));
          resolve(makeRegistration(info.scope || self.__scope));
        } catch (e) { reject(e); }
      });
    };
    ServiceWorkerRegistration.prototype.addEventListener = function (type, fn) {
      if (typeof fn !== 'function' && !(fn && typeof fn.handleEvent === 'function')) return;
      type = String(type);
      var arr = this.__listeners[type];
      if (!arr) { arr = []; this.__listeners[type] = arr; }
      if (arr.indexOf(fn) < 0) arr.push(fn);
    };
    ServiceWorkerRegistration.prototype.removeEventListener = function (type, fn) {
      var arr = this.__listeners[String(type)];
      if (!arr) return;
      var i = arr.indexOf(fn);
      if (i >= 0) arr.splice(i, 1);
    };
    ServiceWorkerRegistration.prototype.dispatchEvent = function (ev) {
      if (!ev || !ev.type) return true;
      dispatchRegistrationEvent(this, ev);
      return true;
    };

    function dispatchRegistrationEvent(reg, ev) {
      ev.target = reg;
      ev.currentTarget = reg;
      ev.srcElement = reg;
      if (ev.defaultPrevented === undefined) ev.defaultPrevented = false;
      var h = reg['on' + ev.type];
      if (typeof h === 'function') { try { h.call(reg, ev); } catch (e) {} }
      var arr = reg.__listeners[ev.type];
      if (arr) {
        arr = arr.slice();
        for (var i = 0; i < arr.length; i++) {
          var fn = arr[i];
          try {
            if (typeof fn === 'function') fn.call(reg, ev);
            else if (fn && typeof fn.handleEvent === 'function') fn.handleEvent(ev);
          } catch (e) {}
        }
      }
    }
    function fireUpdateFound(reg) {
      var ev = {
        type: 'updatefound',
        target: reg,
        currentTarget: reg,
        srcElement: reg,
        bubbles: false,
        cancelable: false,
        defaultPrevented: false,
        preventDefault: function () { this.defaultPrevented = true; },
        stopPropagation: function () {},
        stopImmediatePropagation: function () {}
      };
      dispatchRegistrationEvent(reg, ev);
    }
    function makeRegistration(scope) {
      scope = String(scope);
      var reg = registrationObjects[scope];
      if (!reg) {
        reg = new ServiceWorkerRegistration(scope);
        registrationObjects[scope] = reg;
        var idx = pendingUpdateScopes.indexOf(scope);
        if (idx >= 0) {
          pendingUpdateScopes.splice(idx, 1);
          setTimeout(function () { fireUpdateFound(reg); }, 0);
        }
      }
      return reg;
    }
    function makeServiceWorker(info) { return serviceWorkerObject(info); }

    function dispatch(type, ev) {
      ev.type = type;
      ev.target = container;
      ev.currentTarget = container;
      ev.srcElement = container;
      if (ev.defaultPrevented === undefined) ev.defaultPrevented = false;
      var h = container['on' + type];
      if (typeof h === 'function') { try { h.call(container, ev); } catch (e) {} }
      var arr = listeners[type];
      if (arr && arr.length) {
        var copy = arr.slice();
        for (var i = 0; i < copy.length; i++) {
          try {
            if (typeof copy[i].fn === 'function') copy[i].fn.call(container, ev);
            else if (copy[i].fn && typeof copy[i].fn.handleEvent === 'function') copy[i].fn.handleEvent(ev);
          } catch (e) {}
        }
      }
    }

    var container = {
      oncontrollerchange: null,
      onmessage: null,
      onmessageerror: null,
      addEventListener: function (type, fn, opts) {
        if (typeof fn !== 'function' && !(fn && typeof fn.handleEvent === 'function')) return;
        type = String(type);
        var arr = listeners[type] || (listeners[type] = []);
        for (var i = 0; i < arr.length; i++) if (arr[i].fn === fn) return;
        arr.push({ fn: fn, once: !!(opts && opts.once) });
      },
      removeEventListener: function (type, fn) {
        type = String(type);
        var arr = listeners[type];
        if (!arr) return;
        for (var i = 0; i < arr.length; i++) if (arr[i].fn === fn) { arr.splice(i, 1); return; }
      },
      dispatchEvent: function (ev) {
        if (!ev || !ev.type) return true;
        dispatch(String(ev.type), ev);
        return true;
      },
      register: function (scriptURL, options) {
        try {
          if (arguments.length < 1) {
            return Promise.reject(typeError("Failed to execute 'register' on 'ServiceWorkerContainer': 1 argument required, but only 0 present."));
          }
          var scope = options && typeof options === 'object' && options.scope !== undefined && options.scope !== null
            ? String(options.scope) : null;
          if (typeof G.__veyraSwRegister !== 'function') {
            return Promise.reject(typeError('ServiceWorker is unavailable'));
          }
          var info = parseJson(G.__veyraSwRegister(String(scriptURL), scope));
          if (!info || !info.ok) return Promise.reject(makeError(info));
          return Promise.resolve(makeRegistration(info.scope));
        } catch (e) {
          return Promise.reject(e);
        }
      },
      getRegistration: function (clientURL) {
        try {
          if (typeof G.__veyraSwGetRegistration !== 'function') return Promise.resolve(undefined);
          var info = parseJson(G.__veyraSwGetRegistration(clientURL === undefined ? null : String(clientURL)));
          return Promise.resolve(info ? makeRegistration(info.scope) : undefined);
        } catch (e) { return Promise.reject(e); }
      },
      getRegistrations: function () {
        try {
          if (typeof G.__veyraSwGetRegistrations !== 'function') return Promise.resolve([]);
          var arr = parseJson(G.__veyraSwGetRegistrations()) || [];
          return Promise.resolve(arr.map(function (info) { return makeRegistration(info.scope); }));
        } catch (e) { return Promise.reject(e); }
      },
      unregister: function () {
        try {
          if (typeof G.__veyraSwGetRegistration !== 'function') return Promise.resolve(false);
          var info = parseJson(G.__veyraSwGetRegistration(null));
          if (!info) return Promise.resolve(false);
          return Promise.resolve(!!G.__veyraSwUnregister(info.scope));
        } catch (e) { return Promise.reject(e); }
      }
    };
    Object.defineProperty(container, 'controller', {
      get: function () {
        try {
          if (typeof G.__veyraSwController !== 'function') return null;
          var info = parseJson(G.__veyraSwController());
          return info ? makeServiceWorker(info) : null;
        } catch (e) { return null; }
      },
      enumerable: true, configurable: true
    });
    var readyState = null;
    Object.defineProperty(container, 'ready', {
      get: function () {
        if (readyState) return readyState;
        readyState = new Promise(function (resolve) {
          function check() {
            try {
              if (typeof G.__veyraSwActiveForPage === 'function') {
                var info = parseJson(G.__veyraSwActiveForPage());
                if (info && info.active) {
                  resolve(makeRegistration(info.scope));
                  readyState = null;
                  return;
                }
              }
            } catch (e) {}
            setTimeout(check, 5);
          }
          check();
        });
        return readyState;
      },
      enumerable: true, configurable: true
    });
    try { Object.defineProperty(container, Symbol.toStringTag, { value: 'ServiceWorkerContainer', configurable: true }); } catch (e) {}
    try { if (typeof G.ServiceWorkerContainer !== 'function') G.ServiceWorkerContainer = function ServiceWorkerContainer() { throw typeError('Illegal constructor'); }; } catch (e) {}
    try { if (typeof G.ServiceWorkerRegistration !== 'function') G.ServiceWorkerRegistration = ServiceWorkerRegistration; } catch (e) {}
    try { if (typeof G.ServiceWorker !== 'function') G.ServiceWorker = function ServiceWorker() { throw typeError('Illegal constructor'); }; } catch (e) {}

    var nav = G.navigator;
    if (nav) {
      try {
        Object.defineProperty(nav, 'serviceWorker', {
          value: container, writable: true, configurable: true, enumerable: true
        });
      } catch (e) { try { nav.serviceWorker = container; } catch (e2) {} }
    }

    G.__veyraSwPageMessage = function (data, ports) {
      var ev = {
        type: 'message',
        data: data,
        ports: ports || [],
        origin: '',
        lastEventId: '',
        source: null,
        defaultPrevented: false,
        preventDefault: function () { this.defaultPrevented = true; },
        stopPropagation: function () {},
        stopImmediatePropagation: function () {}
      };
      dispatch('message', ev);
    };
    G.__veyraSwPageUpdateFound = function (scope) {
      scope = String(scope);
      var reg = registrationObjects[scope];
      if (!reg) {
        if (pendingUpdateScopes.indexOf(scope) < 0) pendingUpdateScopes.push(scope);
        return;
      }
      fireUpdateFound(reg);
    };
    G.__veyraSwPageControllerChange = function () {
      var ev = {
        type: 'controllerchange',
        defaultPrevented: false,
        preventDefault: function () { this.defaultPrevented = true; },
        stopPropagation: function () {},
        stopImmediatePropagation: function () {}
      };
      dispatch('controllerchange', ev);
    };
  }
})();

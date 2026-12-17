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

  G.WorkerGlobalScope = G.WorkerGlobalScope || function WorkerGlobalScope() {};
  G.DedicatedWorkerGlobalScope = G.DedicatedWorkerGlobalScope || function DedicatedWorkerGlobalScope() {};
  G.onmessage = null;
  G.onerror = null;
  G.onmessageerror = null;
})();

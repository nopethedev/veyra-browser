// MessageChannel and MessagePort shared by the page and dedicated workers.
// Native helpers own the endpoint table; this file keeps the JS wrappers and
// dispatches 'message' events to onmessage and addEventListener listeners.
(function () {
  'use strict';
  var G = globalThis;
  var ports = Object.create(null);

  function domError(name, message) {
    try { return new DOMException(message, name); }
    catch (e) { var x = new Error(message); x.name = name; return x; }
  }

  function initPort(port, id) {
    Object.defineProperty(port, '__veyraPortId', {
      value: id, enumerable: false, writable: false, configurable: false
    });
    Object.defineProperty(port, '__veyraPortNeutered', {
      value: false, enumerable: false, writable: true, configurable: true
    });
    Object.defineProperty(port, '__veyraPortClosed', {
      value: false, enumerable: false, writable: true, configurable: true
    });
    Object.defineProperty(port, '__veyraPortStarted', {
      value: false, enumerable: false, writable: true, configurable: true
    });
    Object.defineProperty(port, '__veyraPortRequireStart', {
      value: false, enumerable: false, writable: true, configurable: true
    });
    Object.defineProperty(port, '__veyraPortPending', {
      value: [], enumerable: false, writable: true, configurable: true
    });
    Object.defineProperty(port, '__veyraPortListeners', {
      value: Object.create(null), enumerable: false, writable: true, configurable: true
    });
    port.onmessage = null;
    port.onmessageerror = null;
    return port;
  }

  function makePort(id) {
    var port = Object.create(MessagePort.prototype);
    return initPort(port, id);
  }

  function MessagePort() {
    throw new TypeError("Failed to construct 'MessagePort': Illegal constructor");
  }
  MessagePort.prototype.addEventListener = function (type, fn, opts) {
    if (!fn) return;
    type = String(type);
    var map = this.__veyraPortListeners;
    var list = map[type] || (map[type] = []);
    for (var i = 0; i < list.length; i++) {
      if (list[i].fn === fn) return;
    }
    var once = !!(opts && typeof opts === 'object' && opts.once);
    if (opts && typeof opts === 'object' && opts.signal) {
      if (opts.signal.aborted) return;
      var self = this;
      try {
        opts.signal.addEventListener('abort', function () {
          self.removeEventListener(type, fn);
        });
      } catch (e) {}
    }
    list.push({ fn: fn, once: once });
  };
  MessagePort.prototype.removeEventListener = function (type, fn) {
    type = String(type);
    var map = this.__veyraPortListeners;
    var list = map && map[type];
    if (!list) return;
    for (var i = 0; i < list.length; i++) {
      if (list[i].fn === fn) { list.splice(i, 1); return; }
    }
  };
  MessagePort.prototype.dispatchEvent = function (ev) {
    if (!ev || !ev.type) return true;
    dispatchToPort(this, ev);
    return !ev.defaultPrevented;
  };
  MessagePort.prototype.start = function () {
    if (this.__veyraPortNeutered) return;
    this.__veyraPortStarted = true;
    var pending = this.__veyraPortPending;
    if (pending && pending.length) {
      this.__veyraPortPending = [];
      for (var i = 0; i < pending.length; i++) {
        if (this.__veyraPortClosed || this.__veyraPortNeutered) break;
        dispatchToPort(this, makeEvent('message', pending[i].data, pending[i].ports, this));
      }
    }
  };
  MessagePort.prototype.close = function () {
    if (this.__veyraPortNeutered || this.__veyraPortClosed) return;
    this.__veyraPortClosed = true;
    this.__veyraPortPending = [];
    if (typeof G.__veyraPortClose === 'function') {
      G.__veyraPortClose(this.__veyraPortId);
    }
  };
  MessagePort.prototype.postMessage = function (message, transfer) {
    if (this.__veyraPortNeutered) {
      throw domError('DataCloneError', "Failed to execute 'postMessage' on 'MessagePort': The port has been transferred.");
    }
    if (this.__veyraPortClosed) return;
    if (typeof G.__veyraPortPost !== 'function') {
      throw domError('InvalidStateError', "Failed to execute 'postMessage' on 'MessagePort': Port transport is unavailable.");
    }
    G.__veyraPortPost(this.__veyraPortId, message, transfer);
  };
  Object.defineProperty(MessagePort.prototype, Symbol.toStringTag, {
    value: 'MessagePort', configurable: true
  });

  function makeEvent(type, data, portsArr, port) {
    var ev;
    if (typeof MessageEvent === 'function') {
      try { ev = new MessageEvent(type, { data: data, ports: portsArr || [] }); } catch (e) {}
    }
    if (!ev) {
      try { ev = new Event(type); } catch (e2) { ev = {}; }
    }
    ev.type = type;
    try { ev.data = data; } catch (e) {
      try { Object.defineProperty(ev, 'data', { value: data, configurable: true }); } catch (e2) {}
    }
    var list = portsArr || [];
    try { ev.ports = list; } catch (e) {
      try { Object.defineProperty(ev, 'ports', { value: list, configurable: true }); } catch (e2) {}
    }
    try { ev.target = port; } catch (e) {}
    try { ev.currentTarget = port; } catch (e) {}
    try { ev.srcElement = port; } catch (e) {}
    if (ev.origin === undefined) { try { ev.origin = ''; } catch (e) {} }
    if (ev.lastEventId === undefined) { try { ev.lastEventId = ''; } catch (e) {} }
    if (ev.defaultPrevented === undefined) { try { ev.defaultPrevented = false; } catch (e) {} }
    if (typeof ev.preventDefault !== 'function') {
      try {
        ev.preventDefault = function () { try { ev.defaultPrevented = true; } catch (e) {} };
      } catch (e) {}
    }
    if (typeof ev.stopPropagation !== 'function') {
      try { ev.stopPropagation = function () {}; } catch (e) {}
    }
    return ev;
  }

  function dispatchToPort(port, ev) {
    var h = port['on' + ev.type];
    if (typeof h === 'function') h.call(port, ev);
    else if (h && typeof h.handleEvent === 'function') h.handleEvent(ev);
    var list = (port.__veyraPortListeners && port.__veyraPortListeners[ev.type] || []).slice();
    for (var i = 0; i < list.length; i++) {
      var rec = list[i];
      if (rec.once) port.removeEventListener(ev.type, rec.fn);
      if (typeof rec.fn === 'function') rec.fn.call(port, ev);
      else if (rec.fn && typeof rec.fn.handleEvent === 'function') rec.fn.handleEvent(ev);
    }
  }

  Object.defineProperty(G, '__veyraMakePort', {
    value: function (id) {
      var key = String(id);
      var existing = ports[key];
      if (existing && !existing.__veyraPortNeutered && !existing.__veyraPortClosed) {
        return existing;
      }
      var port = makePort(id);
      ports[key] = port;
      return port;
    },
    enumerable: false, configurable: true, writable: true
  });

  Object.defineProperty(G, '__veyraPortDispatch', {
    value: function (endpointId, data, portsArr) {
      var key = String(endpointId);
      var port = ports[key];
      if (!port) return false;
      if (port.__veyraPortClosed || port.__veyraPortNeutered) return true;
      if (port.__veyraPortRequireStart && !port.__veyraPortStarted) {
        port.__veyraPortPending.push({ data: data, ports: portsArr || [] });
        return true;
      }
      dispatchToPort(port, makeEvent('message', data, portsArr, port));
      return true;
    },
    enumerable: false, configurable: true, writable: true
  });

  function MessageChannel() {
    if (!(this instanceof MessageChannel)) {
      throw new TypeError("Failed to construct 'MessageChannel': Please use the 'new' operator.");
    }
    var ids = G.__veyraPortChannel();
    this.port1 = G.__veyraMakePort(ids[0]);
    this.port2 = G.__veyraMakePort(ids[1]);
  }
  Object.defineProperty(MessageChannel.prototype, Symbol.toStringTag, {
    value: 'MessageChannel', configurable: true
  });

  function SharedWorker(url, options) {
    if (!(this instanceof SharedWorker)) {
      throw new TypeError("Failed to construct 'SharedWorker': Please use the 'new' operator.");
    }
    if (arguments.length < 1) {
      throw new TypeError("Failed to construct 'SharedWorker': 1 argument required, but only 0 present.");
    }
    var raw = String(url);
    var name = '';
    var type = 'classic';
    if (options !== undefined && options !== null) {
      if (typeof options !== 'object' && typeof options !== 'function') {
        throw new TypeError("Failed to construct 'SharedWorker': The provided value is not of type 'WorkerOptions'.");
      }
      if (options.name !== undefined) name = String(options.name);
      if (options.type !== undefined) type = String(options.type);
    }
    if (type !== 'classic' && type !== 'module') {
      throw new TypeError("Failed to construct 'SharedWorker': The provided value '" + type + "' is not a valid enum value of type WorkerType.");
    }
    if (typeof G.__veyraSharedWorkerConnect !== 'function') {
      throw domError('InvalidStateError', "Failed to construct 'SharedWorker': Shared workers are unavailable.");
    }
    var portId = G.__veyraSharedWorkerConnect(raw, name, type);
    var port = G.__veyraMakePort(portId);
    port.__veyraPortRequireStart = true;
    this.port = port;
    this.onerror = null;
  }
  Object.defineProperty(SharedWorker.prototype, Symbol.toStringTag, {
    value: 'SharedWorker', configurable: true
  });

  function define(name, value) {
    try {
      Object.defineProperty(G, name, {
        value: value, writable: true, configurable: true, enumerable: false
      });
    } catch (e) {
      G[name] = value;
    }
  }
  define('MessagePort', MessagePort);
  define('MessageChannel', MessageChannel);
  define('SharedWorker', SharedWorker);
})();

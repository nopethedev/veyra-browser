// Standard Web and ECMAScript APIs that pages expect and the native engine
// does not provide yet, written on top of what it does provide. Runs once per
// page, after the DOM bindings and before any page script.
//
// Every definition is "only if missing", so a native implementation always
// wins, and each one follows the specification closely enough for the code
// that feature-detects it: a library that finds `FormData` or
// `Object.groupBy` will call it, so a stub that returns the wrong shape is
// worse than none. Where a real implementation is impossible here (no
// service workers), the object behaves like a browser where the operation
// failed, asynchronously and through the normal error path.
(function () {
  'use strict';
  var G = globalThis;
  function def(obj, name, value) {
    if (!obj) return;
    try {
      if (name in obj && obj[name] !== undefined) return;
    } catch (e) { return; }
    try {
      Object.defineProperty(obj, name, { value: value, writable: true, configurable: true, enumerable: false });
    } catch (e) {
      try { obj[name] = value; } catch (e2) {}
    }
  }
  function getter(obj, name, get, set) {
    if (!obj) return;
    try {
      if (name in obj) return;
    } catch (e) { return; }
    try {
      Object.defineProperty(obj, name, { get: get, set: set, configurable: true, enumerable: true });
    } catch (e) {}
  }
  function proto(ctor) { return ctor && ctor.prototype; }
  var resolved = function (v) { return Promise.resolve(v); };
  var rejected = function (name, msg) {
    var e = new Error(msg || name);
    e.name = name;
    return Promise.reject(e);
  };

  // ---- ECMAScript --------------------------------------------------------

  def(Object, 'groupBy', function (items, fn) {
    var out = Object.create(null), i = 0;
    for (var x of items) {
      var k = fn(x, i++);
      (out[k] || (out[k] = [])).push(x);
    }
    return out;
  });
  def(Map, 'groupBy', function (items, fn) {
    var out = new Map(), i = 0;
    for (var x of items) {
      var k = fn(x, i++);
      if (!out.has(k)) out.set(k, []);
      out.get(k).push(x);
    }
    return out;
  });
  def(Object.prototype, '__defineGetter__', function (k, f) {
    Object.defineProperty(this, k, { get: f, enumerable: true, configurable: true });
  });
  def(Object.prototype, '__defineSetter__', function (k, f) {
    Object.defineProperty(this, k, { set: f, enumerable: true, configurable: true });
  });
  def(Object.prototype, '__lookupGetter__', function (k) {
    for (var o = this; o; o = Object.getPrototypeOf(o)) {
      var d = Object.getOwnPropertyDescriptor(o, k);
      if (d) return d.get;
    }
  });
  def(Object.prototype, '__lookupSetter__', function (k) {
    for (var o = this; o; o = Object.getPrototypeOf(o)) {
      var d = Object.getOwnPropertyDescriptor(o, k);
      if (d) return d.set;
    }
  });

  var AP = Array.prototype;
  def(AP, 'toSpliced', function () {
    var copy = AP.slice.call(this);
    AP.splice.apply(copy, arguments);
    return copy;
  });
  def(AP, 'with', function (index, value) {
    var len = this.length, i = Math.trunc(index) || 0;
    if (i < 0) i += len;
    if (i < 0 || i >= len) throw new RangeError('Invalid index : ' + index);
    var copy = AP.slice.call(this);
    copy[i] = value;
    return copy;
  });
  def(Array, 'fromAsync', async function (items, fn, thisArg) {
    var out = [], i = 0;
    if (items && typeof items[Symbol.asyncIterator] === 'function') {
      for await (var x of items) out.push(fn ? await fn.call(thisArg, x, i++) : x);
    } else {
      for (var y of Array.from(items)) out.push(fn ? await fn.call(thisArg, await y, i++) : await y);
    }
    return out;
  });

  var SP = String.prototype;
  def(SP, 'trimLeft', SP.trimStart || function () { return String(this).replace(/^\s+/, ''); });
  def(SP, 'trimRight', SP.trimEnd || function () { return String(this).replace(/\s+$/, ''); });
  def(SP, 'toLocaleLowerCase', function () { return String(this).toLowerCase(); });
  def(SP, 'toLocaleUpperCase', function () { return String(this).toUpperCase(); });
  def(SP, 'isWellFormed', function () {
    var s = String(this);
    for (var i = 0; i < s.length; i++) {
      var c = s.charCodeAt(i);
      if (c >= 0xd800 && c <= 0xdbff) {
        var d = s.charCodeAt(i + 1);
        if (!(d >= 0xdc00 && d <= 0xdfff)) return false;
        i++;
      } else if (c >= 0xdc00 && c <= 0xdfff) return false;
    }
    return true;
  });
  def(SP, 'toWellFormed', function () {
    var s = String(this), out = '';
    for (var i = 0; i < s.length; i++) {
      var c = s.charCodeAt(i);
      if (c >= 0xd800 && c <= 0xdbff && s.charCodeAt(i + 1) >= 0xdc00 && s.charCodeAt(i + 1) <= 0xdfff) {
        out += s[i] + s[i + 1];
        i++;
      } else if (c >= 0xd800 && c <= 0xdfff) out += '�';
      else out += s[i];
    }
    return out;
  });
  ['anchor:a:name', 'big:big', 'blink:blink', 'bold:b', 'fixed:tt', 'fontcolor:font:color', 'fontsize:font:size',
   'italics:i', 'link:a:href', 'small:small', 'strike:strike', 'sub:sub', 'sup:sup'].forEach(function (spec) {
    var p = spec.split(':');
    def(SP, p[0], function (v) {
      var attr = p[2] ? ' ' + p[2] + '="' + String(v).replace(/"/g, '&quot;') + '"' : '';
      return '<' + p[1] + attr + '>' + this + '</' + p[1] + '>';
    });
  });

  // `escape`/`unescape` still carry the classic UTF-8 trick
  // `unescape(encodeURIComponent(s))` in many base64 helpers.
  def(G, 'escape', function (s) {
    s = String(s);
    var out = '';
    for (var i = 0; i < s.length; i++) {
      var c = s.charCodeAt(i), ch = s[i];
      if (/[A-Za-z0-9@*_+\-./]/.test(ch)) out += ch;
      else if (c < 256) out += '%' + (c < 16 ? '0' : '') + c.toString(16).toUpperCase();
      else out += '%u' + ('000' + c.toString(16).toUpperCase()).slice(-4);
    }
    return out;
  });
  def(G, 'unescape', function (s) {
    return String(s).replace(/%u([0-9a-fA-F]{4})|%([0-9a-fA-F]{2})/g, function (_, u, b) {
      return String.fromCharCode(parseInt(u || b, 16));
    });
  });

  var SetP = Set.prototype;
  function toSet(o) { return o instanceof Set ? o : new Set(o && typeof o.keys === 'function' ? o.keys() : o); }
  def(SetP, 'union', function (o) { var r = new Set(this); toSet(o).forEach(function (v) { r.add(v); }); return r; });
  def(SetP, 'intersection', function (o) { var b = toSet(o), r = new Set(); this.forEach(function (v) { if (b.has(v)) r.add(v); }); return r; });
  def(SetP, 'difference', function (o) { var b = toSet(o), r = new Set(); this.forEach(function (v) { if (!b.has(v)) r.add(v); }); return r; });
  def(SetP, 'symmetricDifference', function (o) {
    var b = toSet(o), r = new Set(this);
    b.forEach(function (v) { if (r.has(v)) r.delete(v); else r.add(v); });
    return r;
  });
  def(SetP, 'isSubsetOf', function (o) { var b = toSet(o), ok = true; this.forEach(function (v) { if (!b.has(v)) ok = false; }); return ok; });
  def(SetP, 'isSupersetOf', function (o) { var self = this, ok = true; toSet(o).forEach(function (v) { if (!self.has(v)) ok = false; }); return ok; });
  def(SetP, 'isDisjointFrom', function (o) { var b = toSet(o), ok = true; this.forEach(function (v) { if (b.has(v)) ok = false; }); return ok; });
  def(Map.prototype, 'getOrInsert', function (k, v) { if (!this.has(k)) this.set(k, v); return this.get(k); });
  def(Map.prototype, 'getOrInsertComputed', function (k, f) { if (!this.has(k)) this.set(k, f(k)); return this.get(k); });

  def(Promise, 'withResolvers', function () {
    var r = {};
    r.promise = new this(function (res, rej) { r.resolve = res; r.reject = rej; });
    return r;
  });
  def(Promise, 'try', function (fn) {
    var args = AP.slice.call(arguments, 1);
    return new this(function (res) { res(fn.apply(undefined, args)); });
  });

  // V8's stack API. Many libraries (Node polyfills, error helpers, Sentry,
  // Axios) call `Error.captureStackTrace(this, Ctor)` in their error
  // constructors and crash without it.
  def(Error, 'captureStackTrace', function (target) {
    if (target && typeof target === 'object') {
      try { target.stack = new Error().stack || ''; } catch (e) {}
    }
  });
  if (!('stackTraceLimit' in Error)) Error.stackTraceLimit = 10;
  def(Error, 'isError', function (v) { return v instanceof Error; });

  def(Proxy, 'revocable', function (target, handler) {
    var p = new Proxy(target, handler);
    return { proxy: p, revoke: function () {} };
  });

  def(Date.prototype, 'getYear', function () { return this.getFullYear() - 1900; });
  def(Date.prototype, 'toTimeString', function () {
    var p = function (n) { return (n < 10 ? '0' : '') + n; };
    var off = -this.getTimezoneOffset(), sign = off >= 0 ? '+' : '-';
    off = Math.abs(off);
    return p(this.getHours()) + ':' + p(this.getMinutes()) + ':' + p(this.getSeconds()) +
      ' GMT' + sign + p(Math.floor(off / 60)) + p(off % 60);
  });

  if (typeof BigInt === 'function') {
    def(BigInt, 'asUintN', function (bits, n) { var m = BigInt(2) ** BigInt(bits); return ((n % m) + m) % m; });
    def(BigInt, 'asIntN', function (bits, n) {
      var m = BigInt(2) ** BigInt(bits), r = ((n % m) + m) % m;
      return r >= m / BigInt(2) ? r - m : r;
    });
  }

  if (typeof TextEncoder === 'function') {
    def(TextEncoder.prototype, 'encodeInto', function (str, dest) {
      var bytes = this.encode(str), n = Math.min(bytes.length, dest.length), read = 0, used = 0;
      for (var ch of String(str)) {
        var len = new TextEncoder().encode(ch).length;
        if (used + len > n) break;
        used += len;
        read += ch.length;
      }
      for (var i = 0; i < used; i++) dest[i] = bytes[i];
      return { read: read, written: used };
    });
  }

  // `get [Symbol.species]() { return this; }` on the built-in constructors.
  ['Array', 'Map', 'Set', 'Promise', 'RegExp', 'ArrayBuffer'].forEach(function (n) {
    var C = G[n];
    if (C && typeof Symbol.species !== 'undefined') {
      try {
        if (!Object.getOwnPropertyDescriptor(C, Symbol.species)) {
          Object.defineProperty(C, Symbol.species, { get: function () { return this; }, configurable: true });
        }
      } catch (e) {}
    }
  });
  if (typeof Symbol.unscopables !== 'undefined' && !AP[Symbol.unscopables]) {
    try {
      Object.defineProperty(AP, Symbol.unscopables, { value: { at: true, copyWithin: true, entries: true, fill: true, find: true, findIndex: true, findLast: true, findLastIndex: true, flat: true, flatMap: true, includes: true, keys: true, toReversed: true, toSorted: true, toSpliced: true, values: true }, configurable: true });
    } catch (e) {}
  }

  // ---- DOM: nodes and elements -----------------------------------------

  var NP = proto(G.Node), EP = proto(G.Element), HP = proto(G.HTMLElement), DP = proto(G.Document);
  var XHTML = 'http://www.w3.org/1999/xhtml', SVGNS = 'http://www.w3.org/2000/svg';
  def(NP, 'hasChildNodes', function () { return !!this.firstChild; });
  def(NP, 'lookupNamespaceURI', function (prefix) { return prefix ? null : XHTML; });
  def(NP, 'lookupPrefix', function () { return null; });
  def(NP, 'isDefaultNamespace', function (ns) { return ns === XHTML; });
  // The document base URL: the first `<base href>` resolved against the
  // document URL. (`document` is a Node too, so this must not read
  // `document.baseURI` back.)
  getter(NP, 'baseURI', function () {
    var doc = G.document, u = String((doc && doc.URL) || location.href);
    var b = doc && doc.querySelector ? doc.querySelector('base[href]') : null;
    if (b) { try { return new URL(b.getAttribute('href'), u).href; } catch (e) {} }
    return u;
  });

  // Only HTML elements have upper-case tag names; SVG ones keep theirs.
  function inSvg(el) {
    var tag = String(el.tagName || '');
    return tag !== tag.toUpperCase();
  }
  getter(EP, 'namespaceURI', function () { return inSvg(this) ? SVGNS : XHTML; });
  getter(EP, 'prefix', function () { return null; });
  def(EP, 'webkitMatchesSelector', function (s) { return this.matches(s); });
  def(EP, 'msMatchesSelector', function (s) { return this.matches(s); });
  def(EP, 'getAttributeNode', function (name) {
    if (!this.hasAttribute(name)) return null;
    return { name: name, localName: name, value: this.getAttribute(name), specified: true, ownerElement: this, nodeType: 2 };
  });

  // DOMRect and friends.
  function DOMRectReadOnly(x, y, w, h) {
    this.x = +x || 0; this.y = +y || 0; this.width = +w || 0; this.height = +h || 0;
    this.top = Math.min(this.y, this.y + this.height); this.bottom = Math.max(this.y, this.y + this.height);
    this.left = Math.min(this.x, this.x + this.width); this.right = Math.max(this.x, this.x + this.width);
  }
  DOMRectReadOnly.prototype.toJSON = function () {
    return { x: this.x, y: this.y, width: this.width, height: this.height, top: this.top, right: this.right, bottom: this.bottom, left: this.left };
  };
  DOMRectReadOnly.fromRect = function (r) { r = r || {}; return new this(r.x, r.y, r.width, r.height); };
  def(G, 'DOMRectReadOnly', DOMRectReadOnly);
  function DOMRect(x, y, w, h) { DOMRectReadOnly.call(this, x, y, w, h); }
  DOMRect.prototype = Object.create(DOMRectReadOnly.prototype);
  DOMRect.prototype.constructor = DOMRect;
  DOMRect.fromRect = DOMRectReadOnly.fromRect;
  def(G, 'DOMRect', DOMRect);
  function DOMPointReadOnly(x, y, z, w) { this.x = +x || 0; this.y = +y || 0; this.z = +z || 0; this.w = w === undefined ? 1 : +w; }
  DOMPointReadOnly.fromPoint = function (p) { p = p || {}; return new this(p.x, p.y, p.z, p.w); };
  DOMPointReadOnly.prototype.toJSON = function () { return { x: this.x, y: this.y, z: this.z, w: this.w }; };
  def(G, 'DOMPointReadOnly', DOMPointReadOnly);
  function DOMPoint(x, y, z, w) { DOMPointReadOnly.call(this, x, y, z, w); }
  DOMPoint.prototype = Object.create(DOMPointReadOnly.prototype);
  DOMPoint.fromPoint = DOMPointReadOnly.fromPoint;
  def(G, 'DOMPoint', DOMPoint);

  // A 2D DOMMatrix (the 3D components stay identity).
  function DOMMatrix(init) {
    var m = [1, 0, 0, 1, 0, 0];
    if (Array.isArray(init) && init.length >= 6) {
      m = init.length === 16 ? [init[0], init[1], init[4], init[5], init[12], init[13]] : init.slice(0, 6);
    } else if (typeof init === 'string' && init !== 'none') {
      var nums = (init.match(/-?[\d.]+(e-?\d+)?/g) || []).map(Number);
      if (nums.length >= 6) m = nums.slice(0, 6);
    }
    this.a = this.m11 = m[0]; this.b = this.m12 = m[1];
    this.c = this.m21 = m[2]; this.d = this.m22 = m[3];
    this.e = this.m41 = m[4]; this.f = this.m42 = m[5];
    this.m13 = this.m14 = this.m23 = this.m24 = this.m31 = this.m32 = this.m34 = this.m43 = 0;
    this.m33 = this.m44 = 1;
    this.is2D = true;
    this.isIdentity = m[0] === 1 && m[1] === 0 && m[2] === 0 && m[3] === 1 && m[4] === 0 && m[5] === 0;
  }
  DOMMatrix.prototype.multiply = function (o) {
    o = o instanceof DOMMatrix ? o : new DOMMatrix(o);
    var a = this;
    return new DOMMatrix([a.a * o.a + a.c * o.b, a.b * o.a + a.d * o.b, a.a * o.c + a.c * o.d, a.b * o.c + a.d * o.d,
      a.a * o.e + a.c * o.f + a.e, a.b * o.e + a.d * o.f + a.f]);
  };
  DOMMatrix.prototype.translate = function (x, y) { return this.multiply(new DOMMatrix([1, 0, 0, 1, x || 0, y || 0])); };
  DOMMatrix.prototype.scale = function (sx, sy) { if (sy === undefined) sy = sx; return this.multiply(new DOMMatrix([sx, 0, 0, sy, 0, 0])); };
  DOMMatrix.prototype.rotate = function (deg) {
    var r = (deg || 0) * Math.PI / 180, c = Math.cos(r), s = Math.sin(r);
    return this.multiply(new DOMMatrix([c, s, -s, c, 0, 0]));
  };
  DOMMatrix.prototype.inverse = function () {
    var det = this.a * this.d - this.b * this.c;
    if (!det) return new DOMMatrix([NaN, NaN, NaN, NaN, NaN, NaN]);
    return new DOMMatrix([this.d / det, -this.b / det, -this.c / det, this.a / det,
      (this.c * this.f - this.d * this.e) / det, (this.b * this.e - this.a * this.f) / det]);
  };
  DOMMatrix.prototype.transformPoint = function (p) {
    p = p || {};
    var x = p.x || 0, y = p.y || 0;
    return new DOMPoint(this.a * x + this.c * y + this.e, this.b * x + this.d * y + this.f, p.z || 0, p.w === undefined ? 1 : p.w);
  };
  DOMMatrix.prototype.toString = function () {
    return 'matrix(' + [this.a, this.b, this.c, this.d, this.e, this.f].join(', ') + ')';
  };
  DOMMatrix.fromMatrix = function (m) { return new DOMMatrix(m ? [m.a, m.b, m.c, m.d, m.e, m.f] : undefined); };
  def(G, 'DOMMatrix', DOMMatrix);
  def(G, 'DOMMatrixReadOnly', DOMMatrix);
  def(G, 'WebKitCSSMatrix', DOMMatrix);

  // Per-fragment client rects need layout support for inline boxes; the
  // border box is the one fragment of every other element, and none at all
  // for an element without a box (display: none, detached).
  def(EP, 'getClientRects', function () {
    var list = [];
    if (this.isConnected !== false) {
      var cs = G.getComputedStyle ? getComputedStyle(this) : null;
      if (!cs || cs.display !== 'none') {
        var r = this.getBoundingClientRect();
        if (cs && cs.display === 'contents') r = null;
        if (r) list.push(new DOMRect(r.x, r.y, r.width, r.height));
      }
    }
    list.item = function (i) { return this[i] || null; };
    return list;
  });
  def(EP, 'checkVisibility', function (opts) {
    if (!this.isConnected) return false;
    for (var el = this; el && el.nodeType === 1; el = el.parentElement) {
      var cs = getComputedStyle(el);
      if (cs.display === 'none') return false;
      if (opts && (opts.opacityProperty || opts.checkOpacity) && cs.opacity === '0') return false;
    }
    if (opts && (opts.visibilityProperty || opts.checkVisibilityCSS) && getComputedStyle(this).visibility !== 'visible') return false;
    return true;
  });
  getter(EP, 'offsetParent', function () {
    var cs = getComputedStyle(this);
    if (cs.display === 'none' || cs.position === 'fixed' || !this.isConnected) return null;
    for (var p = this.parentElement; p; p = p.parentElement) {
      var tag = p.tagName.toLowerCase();
      if (tag === 'body') return p;
      if (getComputedStyle(p).position !== 'static') return p;
      if ((tag === 'td' || tag === 'th' || tag === 'table') && cs.position === 'static') return p;
    }
    return null;
  });
  getter(EP, 'clientTop', function () { return Math.round(parseFloat(getComputedStyle(this).borderTopWidth) || 0); });
  getter(EP, 'clientLeft', function () { return Math.round(parseFloat(getComputedStyle(this).borderLeftWidth) || 0); });
  def(EP, 'setPointerCapture', function () {});
  def(EP, 'releasePointerCapture', function () {});
  def(EP, 'hasPointerCapture', function () { return false; });
  def(EP, 'requestFullscreen', function () { return rejected('TypeError', 'Permissions check failed'); });
  def(EP, 'webkitRequestFullscreen', EP && EP.requestFullscreen);
  def(EP, 'requestPointerLock', function () { return rejected('NotSupportedError'); });
  def(EP, 'computedStyleMap', function () {
    var cs = getComputedStyle(this);
    return { get: function (p) { var v = cs.getPropertyValue(p); return v ? { value: v, toString: function () { return v; } } : null; } };
  });

  function reflectString(target, prop, attr) {
    getter(target, prop, function () { var v = this.getAttribute(attr); return v === null ? '' : v; },
      function (v) { this.setAttribute(attr, String(v)); });
  }
  function reflectBool(target, prop, attr) {
    getter(target, prop, function () { return this.hasAttribute(attr); },
      function (v) { if (v) this.setAttribute(attr, ''); else this.removeAttribute(attr); });
  }
  var ARIA = ['Atomic', 'AutoComplete', 'BrailleLabel', 'BrailleRoleDescription', 'Busy', 'Checked', 'ColCount',
    'ColIndex', 'ColSpan', 'Current', 'Description', 'Disabled', 'Expanded', 'HasPopup', 'Hidden', 'Invalid',
    'KeyShortcuts', 'Label', 'Level', 'Live', 'Modal', 'MultiLine', 'MultiSelectable', 'Orientation', 'Placeholder',
    'PosInSet', 'Pressed', 'ReadOnly', 'Relevant', 'Required', 'RoleDescription', 'RowCount', 'RowIndex', 'RowSpan',
    'Selected', 'SetSize', 'Sort', 'ValueMax', 'ValueMin', 'ValueNow', 'ValueText'];
  ARIA.forEach(function (n) {
    getter(EP, 'aria' + n, function () { return this.getAttribute('aria-' + n.toLowerCase()); },
      function (v) { if (v === null) this.removeAttribute('aria-' + n.toLowerCase()); else this.setAttribute('aria-' + n.toLowerCase(), String(v)); });
  });
  getter(EP, 'role', function () { return this.getAttribute('role'); },
    function (v) { if (v === null) this.removeAttribute('role'); else this.setAttribute('role', String(v)); });
  reflectString(EP, 'slot', 'slot');
  getter(EP, 'assignedSlot', function () { return null; });
  getter(EP, 'part', function () {
    var el = this;
    var list = function () { return (el.getAttribute('part') || '').split(/\s+/).filter(Boolean); };
    var save = function (l) { el.setAttribute('part', l.join(' ')); };
    return {
      get length() { return list().length; },
      get value() { return el.getAttribute('part') || ''; },
      contains: function (t) { return list().indexOf(t) >= 0; },
      add: function () { var l = list(); for (var i = 0; i < arguments.length; i++) if (l.indexOf(arguments[i]) < 0) l.push(arguments[i]); save(l); },
      remove: function () { var a = AP.slice.call(arguments); save(list().filter(function (t) { return a.indexOf(t) < 0; })); },
      toggle: function (t, force) { var has = this.contains(t), want = force === undefined ? !has : !!force; if (want && !has) this.add(t); if (!want && has) this.remove(t); return want; },
      item: function (i) { return list()[i] || null; },
      forEach: function (f, t) { list().forEach(f, t); },
      toString: function () { return this.value; }
    };
  });

  getter(HP, 'tabIndex', function () {
    var v = parseInt(this.getAttribute('tabindex'), 10);
    if (!isNaN(v)) return v;
    var tag = this.tagName.toLowerCase();
    return /^(input|select|textarea|button|iframe)$/.test(tag) || (tag === 'a' && this.hasAttribute('href')) ? 0 : -1;
  }, function (v) { this.setAttribute('tabindex', String(v | 0)); });
  reflectString(HP, 'accessKey', 'accesskey');
  reflectBool(HP, 'inert', 'inert');
  getter(HP, 'draggable', function () {
    var v = this.getAttribute('draggable');
    if (v === 'true') return true;
    if (v === 'false') return false;
    var tag = this.tagName.toLowerCase();
    return tag === 'img' || (tag === 'a' && this.hasAttribute('href'));
  }, function (v) { this.setAttribute('draggable', v ? 'true' : 'false'); });
  getter(HP, 'spellcheck', function () { return this.getAttribute('spellcheck') !== 'false'; },
    function (v) { this.setAttribute('spellcheck', v ? 'true' : 'false'); });
  getter(HP, 'contentEditable', function () {
    var v = this.getAttribute('contenteditable');
    return v === null ? 'inherit' : (v === '' ? 'true' : v);
  }, function (v) { if (v === 'inherit') this.removeAttribute('contenteditable'); else this.setAttribute('contenteditable', String(v)); });
  getter(HP, 'isContentEditable', function () {
    for (var el = this; el && el.nodeType === 1; el = el.parentElement) {
      var v = el.getAttribute('contenteditable');
      if (v !== null) return v !== 'false';
    }
    return false;
  });
  reflectString(HP, 'enterKeyHint', 'enterkeyhint');
  reflectString(HP, 'inputMode', 'inputmode');
  reflectString(HP, 'autocapitalize', 'autocapitalize');
  getter(HP, 'popover', function () { return this.getAttribute('popover'); },
    function (v) { if (v === null) this.removeAttribute('popover'); else this.setAttribute('popover', String(v)); });
  def(HP, 'showPopover', function () {
    this.setAttribute('data-veyra-popover-open', '');
    try { this.dispatchEvent(new Event('toggle')); } catch (e) {}
  });
  def(HP, 'hidePopover', function () {
    this.removeAttribute('data-veyra-popover-open');
    try { this.dispatchEvent(new Event('toggle')); } catch (e) {}
  });
  def(HP, 'togglePopover', function (force) {
    var open = this.hasAttribute('data-veyra-popover-open'), want = force === undefined ? !open : !!force;
    if (want) this.showPopover(); else this.hidePopover();
    return want;
  });
  // Form-associated custom elements call this in their constructor.
  def(HP, 'attachInternals', function () {
    var host = this, value = null;
    return {
      form: null,
      labels: [],
      states: new Set(),
      shadowRoot: host.shadowRoot,
      validity: { valid: true, valueMissing: false, customError: false },
      validationMessage: '',
      willValidate: true,
      setFormValue: function (v) { value = v; },
      setValidity: function (flags, msg) { this.validity = Object.assign({ valid: !flags || !Object.keys(flags).some(function (k) { return flags[k]; }) }, flags || {}); this.validationMessage = msg || ''; },
      checkValidity: function () { return this.validity.valid; },
      reportValidity: function () { return this.validity.valid; },
      get value() { return value; }
    };
  });
  def(G, 'ElementInternals', function ElementInternals() { throw new TypeError('Illegal constructor'); });

  // ---- DOM: document -----------------------------------------------------

  var D = G.document;
  if (D) {
    getter(D, 'forms', function () { return D.querySelectorAll('form'); });
    getter(D, 'images', function () { return D.querySelectorAll('img'); });
    getter(D, 'links', function () { return D.querySelectorAll('a[href], area[href]'); });
    getter(D, 'embeds', function () { return D.querySelectorAll('embed'); });
    getter(D, 'plugins', function () { return D.querySelectorAll('embed'); });
    getter(D, 'anchors', function () { return D.querySelectorAll('a[name]'); });
    // The document's real DocumentType node.
    getter(D, 'doctype', function () {
      var kids = D.childNodes;
      for (var i = 0; i < kids.length; i++) if (kids[i].nodeType === 10) return kids[i];
      return null;
    });
    if (G.DocumentType && DocumentType.prototype) {
      var DTP = DocumentType.prototype;
      getter(DTP, 'name', function () { return String(this.nodeName || '').toLowerCase(); });
      getter(DTP, 'publicId', function () { return ''; });
      getter(DTP, 'systemId', function () { return ''; });
    }
    getter(D, 'lastModified', function () {
      var d = new Date(), p = function (n) { return (n < 10 ? '0' : '') + n; };
      return p(d.getMonth() + 1) + '/' + p(d.getDate()) + '/' + d.getFullYear() + ' ' + p(d.getHours()) + ':' + p(d.getMinutes()) + ':' + p(d.getSeconds());
    });
    getter(D, 'fullscreenElement', function () { return null; });
    getter(D, 'fullscreenEnabled', function () { return false; });
    getter(D, 'pictureInPictureEnabled', function () { return false; });
    getter(D, 'pointerLockElement', function () { return null; });
    def(D, 'exitFullscreen', function () { return rejected('TypeError', 'Document not active'); });
    def(D, 'exitPointerLock', function () {});
    def(D, 'execCommand', function () { return false; });
    def(D, 'queryCommandSupported', function () { return false; });
    def(D, 'queryCommandEnabled', function () { return false; });
    def(D, 'queryCommandState', function () { return false; });
    def(D, 'caretRangeFromPoint', function () { return null; });
    def(D, 'caretPositionFromPoint', function () { return null; });
    def(D, 'elementsFromPoint', function (x, y) {
      var out = [], el = D.elementFromPoint(x, y);
      for (; el; el = el.parentElement) out.push(el);
      return out;
    });
    def(D, 'createEvent', function (type) {
      var name = String(type).replace(/s$/, '');
      var Ctor = G[name] || G[name + 'Event'] || (name === 'HTMLEvent' || name === 'UIEvent' ? G.Event : null) || G.Event;
      var ev = new Ctor('');
      if (typeof ev.initEvent !== 'function') {
        ev.initEvent = function (t, b, c) { this.type = t; this.bubbles = !!b; this.cancelable = !!c; };
      }
      if (/Custom/.test(name) && typeof ev.initCustomEvent !== 'function') {
        ev.initCustomEvent = function (t, b, c, d) { this.initEvent(t, b, c); this.detail = d; };
      }
      return ev;
    });
    def(D, 'createNodeIterator', function (root, what, filter) {
      var walker = D.createTreeWalker(root, what === undefined ? 0xffffffff : what, filter || null);
      var started = false, current = null;
      var accept = function (n) {
        var show = what === undefined ? 0xffffffff : what;
        if (!(show & (1 << (n.nodeType - 1)))) return false;
        if (!filter) return true;
        var r = typeof filter === 'function' ? filter(n) : filter.acceptNode(n);
        return r === 1 || r === undefined || r === true;
      };
      return {
        root: root, whatToShow: what, filter: filter || null,
        nextNode: function () {
          if (!started) {
            started = true;
            if (accept(root)) { current = root; return root; }
          }
          var n = walker.nextNode();
          current = n;
          return n;
        },
        previousNode: function () { var n = walker.previousNode(); current = n; return n; },
        detach: function () {}
      };
    });
    def(D, 'startViewTransition', function (cb) {
      var done = Promise.resolve().then(function () { return typeof cb === 'function' ? cb() : (cb && cb.update ? cb.update() : undefined); });
      return {
        updateCallbackDone: done,
        ready: done.then(function () {}),
        finished: done.then(function () {}),
        skipTransition: function () {},
        types: new Set()
      };
    });
    getter(D, 'timeline', function () { return { currentTime: performance.now() }; });
  }

  // ---- Window ------------------------------------------------------------

  def(G, 'scroll', G.scrollTo);
  getter(G, 'pageXOffset', function () { return G.scrollX || 0; });
  getter(G, 'pageYOffset', function () { return G.scrollY || 0; });
  getter(G, 'origin', function () { return location.origin; });
  def(G, 'open', function () { return null; });
  def(G, 'close', function () {});
  def(G, 'print', function () {});
  def(G, 'stop', function () {});
  def(G, 'focus', function () {});
  def(G, 'blur', function () {});
  def(G, 'moveTo', function () {});
  def(G, 'moveBy', function () {});
  def(G, 'resizeTo', function () {});
  def(G, 'resizeBy', function () {});
  def(G, 'captureEvents', function () {});
  def(G, 'releaseEvents', function () {});
  def(G, 'find', function () { return false; });
  def(G, 'webkitRequestAnimationFrame', G.requestAnimationFrame);
  def(G, 'webkitCancelAnimationFrame', G.cancelAnimationFrame);
  def(G, 'webkitURL', G.URL);
  function bitmapCanvas(source) {
    if (source && source._canvas) source = source._canvas;
    var c = document.createElement('canvas');
    if (source && source.tagName === 'CANVAS') {
      c.width = source.width; c.height = source.height;
      c.getContext('2d').drawImage(source, 0, 0);
    } else if (source && source.tagName === 'IMG') {
      c.width = source.naturalWidth || source.width || 0;
      c.height = source.naturalHeight || source.height || 0;
      c.getContext('2d').drawImage(source, 0, 0);
    } else if (source && source.data && typeof source.width === 'number') {
      c.width = source.width; c.height = source.height;
      c.getContext('2d').putImageData(source, 0, 0);
    } else {
      throw new TypeError('createImageBitmap: unsupported source');
    }
    def(c, 'close', function () { c.width = 0; c.height = 0; });
    def(c, '_isImageBitmap', true);
    return c;
  }
  function cropBitmap(bitmap, sx, sy, sw, sh) {
    if (!(sw > 0) || !(sh > 0)) throw new RangeError('createImageBitmap: crop size must be positive');
    var cropped = document.createElement('canvas');
    cropped.width = Math.floor(sw); cropped.height = Math.floor(sh);
    cropped.getContext('2d').drawImage(bitmap, sx, sy, sw, sh, 0, 0, sw, sh);
    def(cropped, 'close', function () { cropped.width = 0; cropped.height = 0; });
    def(cropped, '_isImageBitmap', true);
    return cropped;
  }
  function bitmapFromBlob(source, sx, sy, sw, sh) {
    return new Promise(function (resolve, reject) {
      var bytes = source._bytes;
      if (!bytes || !bytes.length) {
        reject(new DOMException('The source image could not be decoded.', 'InvalidStateError'));
        return;
      }
      var binary = '', step = 0x8000;
      for (var i = 0; i < bytes.length; i += step) {
        binary += String.fromCharCode.apply(null, bytes.subarray(i, i + step));
      }
      var img = new Image();
      img.onload = function () {
        try {
          var bitmap = bitmapCanvas(img);
          if (typeof sx === 'number' && typeof sy === 'number' &&
              typeof sw === 'number' && typeof sh === 'number') {
            bitmap = cropBitmap(bitmap, sx, sy, sw, sh);
          }
          resolve(bitmap);
        } catch (e) { reject(e); }
      };
      img.onerror = function () {
        reject(new DOMException('The source image could not be decoded.', 'InvalidStateError'));
      };
      var type = /^image\//i.test(source.type || '') ? source.type : 'image/png';
      img.src = 'data:' + type + ';base64,' + btoa(binary);
    });
  }
  def(G, 'createImageBitmap', function (source, sx, sy, sw, sh) {
    if (G.Blob && source instanceof G.Blob) {
      return bitmapFromBlob(source, sx, sy, sw, sh);
    }
    try {
      var bitmap = bitmapCanvas(source);
      if (typeof sx === 'number' && typeof sy === 'number' &&
          typeof sw === 'number' && typeof sh === 'number') {
        bitmap = cropBitmap(bitmap, sx, sy, sw, sh);
      }
      return resolved(bitmap);
    } catch (e) {
      return Promise.reject(e);
    }
  });
  def(G, 'OffscreenCanvas', function OffscreenCanvas(width, height) {
    var c = document.createElement('canvas');
    c.width = width; c.height = height;
    Object.defineProperty(this, '_canvas', { value: c, configurable: true });
    Object.defineProperty(this, 'width', {
      get: function () { return c.width; },
      set: function (v) { c.width = v; },
      configurable: true
    });
    Object.defineProperty(this, 'height', {
      get: function () { return c.height; },
      set: function (v) { c.height = v; },
      configurable: true
    });
  });
  def(G.OffscreenCanvas.prototype, 'getContext', function (type, opts) {
    return this._canvas.getContext(type, opts);
  });
  def(G.OffscreenCanvas.prototype, 'transferToImageBitmap', function () {
    var bitmap = bitmapCanvas(this._canvas);
    var ctx = this._canvas.getContext('2d');
    if (ctx) ctx.clearRect(0, 0, this._canvas.width, this._canvas.height);
    return bitmap;
  });
  def(G.OffscreenCanvas.prototype, 'convertToBlob', function (opts) {
    var self = this;
    return new Promise(function (resolve, reject) {
      try {
        var url = self._canvas.toDataURL('image/png');
        var bin = atob(url.split(',')[1]);
        var bytes = new Uint8Array(bin.length);
        for (var i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
        resolve(new Blob([bytes], { type: 'image/png' }));
      } catch (e) { reject(e); }
    });
  });
  abstract('ImageBitmap');
  getter(G, 'visualViewport', function () {
    var vv = {
      get width() { return G.innerWidth; }, get height() { return G.innerHeight; },
      scale: 1, offsetLeft: 0, offsetTop: 0,
      get pageLeft() { return G.scrollX || 0; }, get pageTop() { return G.scrollY || 0; },
      addEventListener: function () {}, removeEventListener: function () {}, dispatchEvent: function () { return true; },
      onresize: null, onscroll: null
    };
    Object.defineProperty(G, 'visualViewport', { value: vv, configurable: true });
    return vv;
  });

  function eventTargetClass(name, init) {
    var C = function () {
      this._listeners = {};
      if (init) init.apply(this, arguments);
    };
    C.prototype.addEventListener = function (t, f) { (this._listeners[t] || (this._listeners[t] = [])).push(f); };
    C.prototype.removeEventListener = function (t, f) { var l = this._listeners[t]; if (l) this._listeners[t] = l.filter(function (x) { return x !== f; }); };
    C.prototype.dispatchEvent = function (ev) {
      var self = this, l = (this._listeners[ev.type] || []).slice();
      try { Object.defineProperty(ev, 'target', { value: self, configurable: true }); } catch (e) {}
      l.forEach(function (f) { try { typeof f === 'function' ? f.call(self, ev) : f.handleEvent(ev); } catch (e) { setTimeout(function () { throw e; }); } });
      var h = self['on' + ev.type];
      if (typeof h === 'function') { try { h.call(self, ev); } catch (e) {} }
      return true;
    };
    Object.defineProperty(C, 'name', { value: name });
    return C;
  }
  function fire(target, type, extra) {
    var ev;
    try { ev = new Event(type); } catch (e) { ev = { type: type }; }
    if (extra) for (var k in extra) try { Object.defineProperty(ev, k, { value: extra[k], configurable: true }); } catch (e) {}
    target.dispatchEvent(ev);
  }

  // ---- WebSocket: real socket through the host bridge --------------------
  (function () {
    var encoder = new TextEncoder();
    var registry = {};
    function wsError(name, message) {
      try { return new DOMException(message, name); }
      catch (e) { var err = new Error(message); err.name = name; return err; }
    }
    function wsEvent(type) {
      try { return new Event(type); } catch (e) { return { type: type }; }
    }
    function wsMessageEvent(data, origin) {
      try {
        if (typeof MessageEvent === 'function') return new MessageEvent('message', { data: data, origin: origin });
      } catch (e) {}
      var ev = wsEvent('message');
      try {
        Object.defineProperty(ev, 'data', { value: data, enumerable: true, configurable: true });
        Object.defineProperty(ev, 'origin', { value: origin, enumerable: true, configurable: true });
      } catch (e) {}
      return ev;
    }
    function wsCloseEvent(code, reason, wasClean) {
      try {
        if (typeof CloseEvent === 'function') {
          return new CloseEvent('close', { code: code, reason: reason, wasClean: wasClean });
        }
      } catch (e) {}
      var ev = wsEvent('close');
      try {
        Object.defineProperty(ev, 'code', { value: code, enumerable: true, configurable: true });
        Object.defineProperty(ev, 'reason', { value: reason, enumerable: true, configurable: true });
        Object.defineProperty(ev, 'wasClean', { value: wasClean, enumerable: true, configurable: true });
      } catch (e) {}
      return ev;
    }
    function wsOriginOf(href) {
      var m = /^(wss?):\/\/(\[[^\]]+\]|[^\/:?#]+)(?::(\d+))?/i.exec(href);
      if (!m) return '';
      var scheme = m[1].toLowerCase() === 'wss' ? 'https' : 'http';
      return scheme + '://' + m[2] + (m[3] ? ':' + m[3] : '');
    }
    function WebSocket(url, protocols) {
      if (!(this instanceof WebSocket)) {
        throw new TypeError("Failed to construct 'WebSocket': Please use the 'new' operator.");
      }
      if (arguments.length === 0) {
        throw new TypeError("Failed to construct 'WebSocket': 1 argument required, but only 0 present.");
      }
      var raw = String(url);
      var parsed;
      try { parsed = new URL(raw, G.location && G.location.href ? G.location.href : 'about:blank'); }
      catch (e) {
        throw wsError('SyntaxError', "Failed to construct 'WebSocket': The URL '" + raw + "' is invalid.");
      }
      var href = parsed.href;
      if (!/^wss?:\/\//i.test(href)) {
        throw wsError('SyntaxError', "Failed to construct 'WebSocket': The URL's scheme must be either 'ws' or 'wss'. '" + raw + "' is not allowed.");
      }
      if (href.indexOf('#') >= 0) {
        throw wsError('SyntaxError', "Failed to construct 'WebSocket': The URL contains a fragment identifier ('" + raw + "').");
      }
      var list = [];
      if (protocols !== undefined) {
        if (typeof protocols === 'string') {
          list.push(protocols);
        } else if (protocols !== null && typeof protocols === 'object' && typeof protocols[Symbol.iterator] === 'function') {
          for (var p of protocols) list.push(String(p));
        } else {
          throw new TypeError("Failed to construct 'WebSocket': The protocols argument must be a string or a sequence of strings.");
        }
      }
      this._listeners = {};
      Object.defineProperty(this, '_binaryType', { value: 'blob', writable: true, configurable: true });
      this.url = href;
      this.protocol = '';
      this.extensions = '';
      this.readyState = 0;
      this.onopen = null;
      this.onmessage = null;
      this.onerror = null;
      this.onclose = null;
      this._urlOrigin = wsOriginOf(href);
      this._closedDispatched = false;
      var id;
      if (typeof __veyraWsOpen !== 'function') {
        var self = this;
        setTimeout(function () {
          if (self.readyState === 3) return;
          self.readyState = 3;
          self.dispatchEvent(wsEvent('error'));
          self.dispatchEvent(wsCloseEvent(1006, '', false));
        }, 0);
        return;
      }
      id = __veyraWsOpen(href, list);
      this._id = id;
      registry[id] = this;
    }
    WebSocket.prototype.addEventListener = function (type, fn, options) {
      if (fn === null || fn === undefined) return;
      var list = this._listeners[type] || (this._listeners[type] = []);
      for (var i = 0; i < list.length; i++) if (list[i].fn === fn) return;
      var once = !!(options && typeof options === 'object' && options.once);
      var entry = { fn: fn, once: once };
      list.push(entry);
      if (options && typeof options === 'object' && options.signal) {
        var self = this;
        try {
          options.signal.addEventListener('abort', function () { self.removeEventListener(type, fn); }, { once: true });
        } catch (e) {}
      }
    };
    WebSocket.prototype.removeEventListener = function (type, fn) {
      var list = this._listeners[type];
      if (!list) return;
      this._listeners[type] = list.filter(function (entry) { return entry.fn !== fn; });
    };
    WebSocket.prototype.dispatchEvent = function (ev) {
      if (!ev || typeof ev.type !== 'string') throw new TypeError("Failed to execute 'dispatchEvent' on 'EventTarget': parameter 1 is not of type 'Event'.");
      try { Object.defineProperty(ev, 'target', { value: this, configurable: true }); } catch (e) {}
      try { Object.defineProperty(ev, 'currentTarget', { value: this, configurable: true }); } catch (e) {}
      var self = this;
      var list = (this._listeners[ev.type] || []).slice();
      for (var i = 0; i < list.length; i++) {
        var entry = list[i];
        if (entry.once) this.removeEventListener(ev.type, entry.fn);
        try {
          if (typeof entry.fn === 'function') entry.fn.call(self, ev);
          else if (entry.fn && typeof entry.fn.handleEvent === 'function') entry.fn.handleEvent(ev);
        } catch (e) { setTimeout(function () { throw e; }); }
      }
      var handler = this['on' + ev.type];
      if (typeof handler === 'function') {
        try { handler.call(self, ev); } catch (e) { setTimeout(function () { throw e; }); }
      }
      return !ev.defaultPrevented;
    };
    WebSocket.prototype.send = function (data) {
      if (this.readyState === 0) {
        throw wsError('InvalidStateError', "Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.");
      }
      if (this.readyState !== 1) return;
      if (typeof data === 'string') {
        __veyraWsSendText(this._id, data);
        return;
      }
      if (typeof Blob === 'function' && data instanceof Blob) {
        __veyraWsSendBinary(this._id, data._bytes || new Uint8Array(0));
        return;
      }
      if (data && typeof data === 'object' && data._bytes instanceof Uint8Array) {
        __veyraWsSendBinary(this._id, data._bytes);
        return;
      }
      if (data instanceof ArrayBuffer || (ArrayBuffer.isView && ArrayBuffer.isView(data))) {
        __veyraWsSendBinary(this._id, data);
        return;
      }
      __veyraWsSendText(this._id, String(data));
    };
    WebSocket.prototype.close = function (code, reason) {
      var hasCode = code !== undefined;
      var c = 0;
      if (hasCode) {
        c = Math.trunc(Number(code)) & 0xffff;
        if (c !== 1000 && !(c >= 3000 && c <= 4999)) {
          throw wsError('InvalidAccessError', "Failed to execute 'close' on 'WebSocket': The code must be either 1000, or between 3000 and 4999. " + code + " is neither.");
        }
      }
      var r = reason === undefined ? '' : String(reason);
      if (r) {
        if (encoder.encode(r).length > 123) {
          throw wsError('SyntaxError', "Failed to execute 'close' on 'WebSocket': The close reason must not be greater than 123 UTF-8 bytes.");
        }
      }
      if (this.readyState === 2 || this.readyState === 3) return;
      this.readyState = 2;
      if (this._id !== undefined && typeof __veyraWsClose === 'function') __veyraWsClose(this._id, hasCode ? 1 : 0, c, r);
    };
    Object.defineProperty(WebSocket.prototype, 'binaryType', {
      get: function () { return this._binaryType; },
      set: function (v) {
        v = String(v);
        if (v === 'blob' || v === 'arraybuffer') this._binaryType = v;
      },
      configurable: true,
      enumerable: true
    });
    Object.defineProperty(WebSocket.prototype, 'bufferedAmount', {
      get: function () {
        if (this._id !== undefined && typeof __veyraWsBuffered === 'function') return __veyraWsBuffered(this._id);
        return 0;
      },
      configurable: true,
      enumerable: true
    });
    WebSocket.CONNECTING = WebSocket.prototype.CONNECTING = 0;
    WebSocket.OPEN = WebSocket.prototype.OPEN = 1;
    WebSocket.CLOSING = WebSocket.prototype.CLOSING = 2;
    WebSocket.CLOSED = WebSocket.prototype.CLOSED = 3;
    Object.defineProperty(WebSocket.prototype, 'constructor', { value: WebSocket, writable: true, configurable: true });
    Object.defineProperty(WebSocket.prototype, Symbol.toStringTag, { value: 'WebSocket', configurable: true });
    try { Object.setPrototypeOf(WebSocket.prototype, (G.EventTarget || Object).prototype); } catch (e) {}
    def(G, 'WebSocket', WebSocket);

    // Called by the page event loop whenever the host has queued events.
    def(G, '__veyraWebSocketPump', function () {
      if (typeof __veyraWsPoll !== 'function') return 0;
      var events;
      try { events = __veyraWsPoll(); } catch (e) { return 0; }
      var count = 0;
      for (var i = 0; i < events.length; i++) {
        var ev = events[i];
        var ws = registry[ev.id];
        if (!ws) continue;
        count++;
        if (ev.type === 'open') {
          if (ws.readyState !== 0) continue;
          ws.protocol = ev.protocol || '';
          ws.extensions = ev.extensions || '';
          ws.readyState = 1;
          ws.dispatchEvent(wsEvent('open'));
        } else if (ev.type === 'message') {
          if (ws.readyState === 3) continue;
          var data;
          if (ev.binary) {
            if (ws.binaryType === 'arraybuffer') data = ev.data;
            else {
              try { data = new Blob([ev.data]); } catch (e) { data = ev.data; }
            }
          } else {
            data = ev.data;
          }
          ws.dispatchEvent(wsMessageEvent(data, ws._urlOrigin));
        } else if (ev.type === 'error') {
          if (ws.readyState === 3) continue;
          if (ws.readyState !== 2) ws.readyState = 2;
          ws.dispatchEvent(wsEvent('error'));
        } else if (ev.type === 'close') {
          if (ws._closedDispatched) continue;
          ws._closedDispatched = true;
          ws.readyState = 3;
          delete registry[ev.id];
          ws.dispatchEvent(wsCloseEvent(ev.code, ev.reason || '', !!ev.wasClean));
        }
      }
      return count;
    });
  })();

  // ---- EventSource: real SSE stream through the host bridge ---------------
  (function () {
    var registry = {};
    function esError(name, message) {
      try { return new DOMException(message, name); }
      catch (e) { var err = new Error(message); err.name = name; return err; }
    }
    function esEvent(type) {
      try { return new Event(type); } catch (e) { return { type: type }; }
    }
    function esMessageEvent(type, data, origin, lastEventId) {
      try {
        if (typeof MessageEvent === 'function') {
          return new MessageEvent(type, { data: data, origin: origin, lastEventId: lastEventId });
        }
      } catch (e) {}
      var ev = esEvent(type);
      try {
        Object.defineProperty(ev, 'data', { value: data, enumerable: true, configurable: true });
        Object.defineProperty(ev, 'origin', { value: origin, enumerable: true, configurable: true });
        Object.defineProperty(ev, 'lastEventId', { value: lastEventId, enumerable: true, configurable: true });
      } catch (e) {}
      return ev;
    }
    function EventSource(url, opts) {
      if (!(this instanceof EventSource)) {
        throw new TypeError("Failed to construct 'EventSource': Please use the 'new' operator.");
      }
      if (arguments.length === 0) {
        throw new TypeError("Failed to construct 'EventSource': 1 argument required, but only 0 present.");
      }
      var raw = String(url);
      var parsed;
      try { parsed = new URL(raw, G.location && G.location.href ? G.location.href : 'about:blank'); }
      catch (e) {
        throw esError('SyntaxError', "Failed to construct 'EventSource': The URL '" + raw + "' is invalid.");
      }
      var href = parsed.href;
      if (!/^https?:\/\//i.test(href)) {
        throw esError('SyntaxError', "Failed to construct 'EventSource': The URL's scheme must be either 'http' or 'https'. '" + raw + "' is not allowed.");
      }
      this._listeners = {};
      this.url = href;
      this.withCredentials = !!(opts && opts.withCredentials);
      this.readyState = 0;
      this.onopen = null;
      this.onmessage = null;
      this.onerror = null;
      var id;
      if (typeof __veyraEsOpen !== 'function') {
        var self = this;
        setTimeout(function () {
          if (self.readyState === 2) return;
          self.readyState = 2;
          self.dispatchEvent(esEvent('error'));
        }, 0);
        return;
      }
      id = __veyraEsOpen(href, this.withCredentials);
      this._id = id;
      registry[id] = this;
    }
    EventSource.prototype.addEventListener = function (type, fn, options) {
      if (fn === null || fn === undefined) return;
      var list = this._listeners[type] || (this._listeners[type] = []);
      for (var i = 0; i < list.length; i++) if (list[i].fn === fn) return;
      var once = !!(options && typeof options === 'object' && options.once);
      list.push({ fn: fn, once: once });
      if (options && typeof options === 'object' && options.signal) {
        var self = this;
        try {
          options.signal.addEventListener('abort', function () { self.removeEventListener(type, fn); }, { once: true });
        } catch (e) {}
      }
    };
    EventSource.prototype.removeEventListener = function (type, fn) {
      var list = this._listeners[type];
      if (!list) return;
      this._listeners[type] = list.filter(function (entry) { return entry.fn !== fn; });
    };
    EventSource.prototype.dispatchEvent = function (ev) {
      if (!ev || typeof ev.type !== 'string') throw new TypeError("Failed to execute 'dispatchEvent' on 'EventTarget': parameter 1 is not of type 'Event'.");
      try { Object.defineProperty(ev, 'target', { value: this, configurable: true }); } catch (e) {}
      try { Object.defineProperty(ev, 'currentTarget', { value: this, configurable: true }); } catch (e) {}
      var self = this;
      var list = (this._listeners[ev.type] || []).slice();
      for (var i = 0; i < list.length; i++) {
        var entry = list[i];
        if (entry.once) this.removeEventListener(ev.type, entry.fn);
        try {
          if (typeof entry.fn === 'function') entry.fn.call(self, ev);
          else if (entry.fn && typeof entry.fn.handleEvent === 'function') entry.fn.handleEvent(ev);
        } catch (e) { setTimeout(function () { throw e; }); }
      }
      var handler = this['on' + ev.type];
      if (typeof handler === 'function') {
        try { handler.call(self, ev); } catch (e) { setTimeout(function () { throw e; }); }
      }
      return !ev.defaultPrevented;
    };
    EventSource.prototype.close = function () {
      if (this.readyState === 2) return;
      this.readyState = 2;
      if (this._id !== undefined) {
        delete registry[this._id];
        if (typeof __veyraEsClose === 'function') __veyraEsClose(this._id);
      }
    };
    EventSource.CONNECTING = EventSource.prototype.CONNECTING = 0;
    EventSource.OPEN = EventSource.prototype.OPEN = 1;
    EventSource.CLOSED = EventSource.prototype.CLOSED = 2;
    Object.defineProperty(EventSource.prototype, 'constructor', { value: EventSource, writable: true, configurable: true });
    Object.defineProperty(EventSource.prototype, Symbol.toStringTag, { value: 'EventSource', configurable: true });
    try { Object.setPrototypeOf(EventSource.prototype, (G.EventTarget || Object).prototype); } catch (e) {}
    def(G, 'EventSource', EventSource);

    // Called by the page event loop whenever the host has queued SSE events.
    def(G, '__veyraEventSourcePump', function () {
      if (typeof __veyraEsPoll !== 'function') return 0;
      var events;
      try { events = __veyraEsPoll(); } catch (e) { return 0; }
      var count = 0;
      for (var i = 0; i < events.length; i++) {
        var ev = events[i];
        var es = registry[ev.id];
        if (!es) continue;
        count++;
        if (ev.type === 'open') {
          if (es.readyState === 2) continue;
          es.readyState = 1;
          es.dispatchEvent(esEvent('open'));
        } else if (ev.type === 'message') {
          if (es.readyState === 2) continue;
          es.dispatchEvent(esMessageEvent(ev.event || 'message', ev.data || '', ev.origin || '', ev.lastEventId || ''));
        } else if (ev.type === 'error') {
          if (es.readyState === 2) continue;
          if (ev.fatal) {
            es.readyState = 2;
            delete registry[ev.id];
            if (typeof __veyraEsClose === 'function') __veyraEsClose(ev.id);
            es.dispatchEvent(esEvent('error'));
          } else {
            es.readyState = 0;
            es.dispatchEvent(esEvent('error'));
          }
        }
      }
      return count;
    });
  })();

  var BC = eventTargetClass('BroadcastChannel', function (name) { this.name = String(name); this.onmessage = null; });
  BC.prototype.postMessage = function () {};
  BC.prototype.close = function () {};
  def(G, 'BroadcastChannel', BC);
  var RO = function ReportingObserver(cb, opts) { this._cb = cb; };
  RO.prototype.observe = function () {};
  RO.prototype.disconnect = function () {};
  RO.prototype.takeRecords = function () { return []; };
  def(G, 'ReportingObserver', RO);
  var Notif = eventTargetClass('Notification', function (title, opts) {
    this.title = String(title); this.body = (opts && opts.body) || '';
    var self = this;
    setTimeout(function () { fire(self, 'error'); }, 0);
  });
  Notif.permission = 'default';
  Notif.requestPermission = function (cb) { if (cb) setTimeout(function () { cb('denied'); }); return resolved('denied'); };
  Notif.prototype.close = function () {};
  def(G, 'Notification', Notif);

  // FormData, as the XHR/fetch body and as a form serialiser.
  function FormData(form, submitter) {
    this._entries = [];
    if (form && form.querySelectorAll) {
      var els = form.querySelectorAll('input, select, textarea, button');
      for (var i = 0; i < els.length; i++) {
        var el = els[i], name = el.getAttribute('name');
        if (!name || el.disabled || el.hasAttribute('disabled')) continue;
        var tag = el.tagName.toLowerCase(), type = (el.getAttribute('type') || '').toLowerCase();
        if (tag === 'button' || /^(submit|button|reset|image)$/.test(type)) {
          if (el === submitter) this.append(name, el.value || '');
          continue;
        }
        if (type === 'checkbox' || type === 'radio') { if (el.checked) this.append(name, el.getAttribute('value') || 'on'); continue; }
        if (type === 'file') continue;
        if (tag === 'select') {
          var opts = el.querySelectorAll('option'), chosen = null;
          for (var j = 0; j < opts.length; j++) if (opts[j].selected || opts[j].hasAttribute('selected')) chosen = opts[j];
          if (!chosen && opts.length) chosen = opts[0];
          if (chosen) this.append(name, chosen.getAttribute('value') !== null ? chosen.getAttribute('value') : chosen.textContent.trim());
          continue;
        }
        this.append(name, el.value != null ? String(el.value) : '');
      }
    }
  }
  FormData.prototype.append = function (k, v, filename) { this._entries.push([String(k), v instanceof G.Blob ? v : String(v), filename === undefined ? undefined : String(filename)]); };
  FormData.prototype.set = function (k, v, filename) {
    k = String(k);
    var at = -1;
    this._entries = this._entries.filter(function (e, i) { if (e[0] === k) { if (at < 0) at = i; return false; } return true; });
    var val = v instanceof G.Blob ? v : String(v);
    var entry = [k, val, filename === undefined ? undefined : String(filename)];
    if (at < 0) this._entries.push(entry); else this._entries.splice(at, 0, entry);
  };
  FormData.prototype.get = function (k) { for (var i = 0; i < this._entries.length; i++) if (this._entries[i][0] === String(k)) return this._entries[i][1]; return null; };
  FormData.prototype.getAll = function (k) { return this._entries.filter(function (e) { return e[0] === String(k); }).map(function (e) { return e[1]; }); };
  FormData.prototype.has = function (k) { return this.get(k) !== null; };
  FormData.prototype.delete = function (k) { this._entries = this._entries.filter(function (e) { return e[0] !== String(k); }); };
  FormData.prototype.entries = function () { return this._entries.map(function (e) { return [e[0], e[1]]; })[Symbol.iterator](); };
  FormData.prototype.keys = function () { return this._entries.map(function (e) { return e[0]; })[Symbol.iterator](); };
  FormData.prototype.values = function () { return this._entries.map(function (e) { return e[1]; })[Symbol.iterator](); };
  FormData.prototype.forEach = function (f, t) { var self = this; this._entries.forEach(function (e) { f.call(t, e[1], e[0], self); }); };
  FormData.prototype[Symbol.iterator] = FormData.prototype.entries;
  FormData.prototype.toString = function () { return '[object FormData]'; };
  def(G, 'FormData', FormData);

  // ---- Blob and blob: URLs ------------------------------------------------
  // The native Blob only measured its parts. This one keeps the bytes, so
  // `text()`, `arrayBuffer()`, FileReader, `slice()` and blob: URLs (script,
  // image and fetch sources that bundlers and players create) return real
  // content.
  (function () {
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

    var registry = new Map();
    function uuid() {
      if (G.crypto && typeof crypto.randomUUID === 'function') return crypto.randomUUID();
      return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, function (c) {
        var r = Math.random() * 16 | 0;
        return (c === 'x' ? r : (r & 3 | 8)).toString(16);
      });
    }
    URL.createObjectURL = function (obj) {
      if (!(obj instanceof Blob) && !(G.MediaSource && obj instanceof G.MediaSource)) {
        throw new TypeError("Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.");
      }
      var origin = location.origin && location.origin !== 'null' ? location.origin : 'null';
      var url = 'blob:' + origin + '/' + uuid();
      var bytes = obj && obj._bytes ? obj._bytes : new Uint8Array(0);
      var stored = false;
      if (typeof G.__veyraBlobUrlPut === 'function') {
        stored = G.__veyraBlobUrlPut(url, bytes, obj.type || '');
      }
      if (!stored) registry.set(url, obj);
      return url;
    };
    URL.revokeObjectURL = function (url) {
      url = String(url);
      registry.delete(url);
      if (typeof G.__veyraBlobUrlRevoke === 'function') G.__veyraBlobUrlRevoke(url);
    };
    // The engine reads blob: URL content through this (scripts, images).
    Object.defineProperty(G, '__veyraBlobBytes', {
      value: function (url) {
        var u = String(url).split('#')[0];
        var b = registry.get(u);
        if (b && b._bytes) return b._bytes;
        if (typeof G.__veyraBlobUrlGet === 'function') return G.__veyraBlobUrlGet(u);
        return undefined;
      }
    });
    if (typeof G.fetch === 'function' && typeof G.Response === 'function') {
      var nativeFetch = G.fetch;
      var enc = new TextEncoder();
      function abortError(reason) {
        if (reason) return reason;
        var e;
        try { e = new DOMException('The operation was aborted.', 'AbortError'); }
        catch (_) { e = new Error('The operation was aborted.'); e.name = 'AbortError'; }
        return e;
      }
      function withType(headers, type) {
        var o = {};
        if (headers && typeof headers.forEach === 'function' && !Array.isArray(headers)) {
          headers.forEach(function (v, k) { o[k] = v; });
        } else if (Array.isArray(headers)) {
          headers.forEach(function (h) { o[h[0]] = h[1]; });
        } else if (headers) {
          for (var k in headers) o[k] = headers[k];
        }
        o['Content-Type'] = type;
        return o;
      }
      function multipart(fd) {
        var boundary = '----VeyraFormBoundary' + Math.random().toString(36).slice(2, 14);
        var parts = [];
        (fd._entries || []).forEach(function (e) {
          var v = e[1], isBlob = typeof Blob === 'function' && v instanceof Blob;
          var head = '--' + boundary + '\r\nContent-Disposition: form-data; name="' +
            String(e[0]).replace(/"/g, '%22') + '"';
          if (isBlob) head += '; filename="' + String(e[2] || v.name || 'blob').replace(/"/g, '%22') +
            '"\r\nContent-Type: ' + (v.type || 'application/octet-stream');
          parts.push(enc.encode(head + '\r\n\r\n'));
          parts.push(isBlob ? (v._bytes || new Uint8Array(0)) : enc.encode(String(v)));
          parts.push(enc.encode('\r\n'));
        });
        parts.push(enc.encode('--' + boundary + '--\r\n'));
        var total = 0;
        parts.forEach(function (p) { total += p.length; });
        var out = new Uint8Array(total), at = 0;
        parts.forEach(function (p) { out.set(p, at); at += p.length; });
        return { bytes: out, type: 'multipart/form-data; boundary=' + boundary };
      }
      G.fetch = function fetch(input, init) {
        init = init || {};
        var signal = init.signal;
        if (typeof FormData === 'function' && init.body instanceof FormData) {
          var body = multipart(init.body);
          init = Object.assign({}, init, { body: body.bytes, headers: withType(init.headers, body.type) });
        }
        if (signal && signal.aborted) return Promise.reject(abortError(signal.reason));
        var p = nativeFetch.call(this, input, init);
        if (!signal) return p;
        return p.then(function (r) {
          if (signal.aborted) throw abortError(signal.reason);
          ['text', 'json', 'arrayBuffer', 'blob', 'bytes'].forEach(function (m) {
            var fn = r[m];
            if (typeof fn !== 'function') return;
            r[m] = function () {
              if (signal.aborted) return Promise.reject(abortError(signal.reason));
              return fn.apply(r, arguments);
            };
          });
          return r;
        }, function (e) {
          if (signal.aborted) throw abortError(signal.reason);
          throw e;
        });
      };
    }
  })();

  if (G.Blob) {
    var BP = G.Blob.prototype;
    def(BP, 'text', function () {
      var self = this;
      return new Promise(function (res) {
        var parts = self._parts || self.parts || [];
        if (typeof self.__text === 'string') return res(self.__text);
        res(parts.map(function (p) { return typeof p === 'string' ? p : (p && p.__text) || String(p); }).join(''));
      });
    });
    def(BP, 'arrayBuffer', function () {
      return this.text().then(function (t) { return new TextEncoder().encode(t).buffer || new TextEncoder().encode(t); });
    });
    var File = function File(bits, name, opts) {
      var b = new G.Blob(bits, opts);
      Object.setPrototypeOf(b, File.prototype);
      b.name = String(name);
      b.lastModified = (opts && opts.lastModified) || Date.now();
      b.webkitRelativePath = '';
      return b;
    };
    File.prototype = Object.create(BP);
    File.prototype.constructor = File;
    def(G, 'File', File);
    var FR = eventTargetClass('FileReader', function () {
      this.readyState = 0; this.result = null; this.error = null;
      this.onload = this.onloadend = this.onerror = this.onloadstart = this.onprogress = this.onabort = null;
    });
    function read(kind) {
      return function (blob) {
        var self = this;
        self.readyState = 1;
        fire(self, 'loadstart');
        var bytes = blob && blob._bytes;
        (bytes ? Promise.resolve(bytes) : Promise.resolve(new Uint8Array(0))).then(function (bytes) {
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
    FR.prototype.readAsText = read('text');
    FR.prototype.readAsDataURL = read('url');
    FR.prototype.readAsArrayBuffer = read('buffer');
    FR.prototype.readAsBinaryString = read('binary');
    FR.prototype.abort = function () { this.readyState = 2; fire(this, 'abort'); };
    FR.EMPTY = 0; FR.LOADING = 1; FR.DONE = 2;
    def(G, 'FileReader', FR);
    Object.defineProperty(G, '__veyraMakeBlob', {
      value: function (bytes, type) {
        return new Blob([bytes], { type: type || '' });
      }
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
        if (typeof Node === 'function' && v instanceof Node) return 'Node';
        if (v === G || (typeof Window === 'function' && v instanceof Window)) return 'Window';
        return '';
      }
    });
    Object.defineProperty(G, '__veyraImageBitmapData', {
      value: function (bitmap) {
        var c = bitmap && bitmap._canvas ? bitmap._canvas : bitmap;
        if (!c || typeof c.getContext !== 'function') return null;
        var w = c.width | 0, h = c.height | 0;
        var img = c.getContext('2d').getImageData(0, 0, w, h);
        var out = new Uint8Array(img.data.length);
        for (var i = 0; i < out.length; i++) out[i] = img.data[i];
        return { width: w, height: h, bytes: out };
      }
    });
    Object.defineProperty(G, '__veyraImageBitmapCreate', {
      value: function (width, height, bytes) {
        var c = document.createElement('canvas');
        c.width = width; c.height = height;
        var img = new ImageData(new Uint8ClampedArray(bytes), width, height);
        c.getContext('2d').putImageData(img, 0, 0);
        def(c, 'close', function () { c.width = 0; c.height = 0; });
        def(c, '_isImageBitmap', true);
        return c;
      }
    });
    Object.defineProperty(G, '__veyraCloseImageBitmap', {
      value: function (bitmap) {
        if (bitmap && typeof bitmap.close === 'function') {
          try { bitmap.close(); } catch (e) {}
        }
        if (bitmap && bitmap.width) {
          try { bitmap.width = 0; bitmap.height = 0; } catch (e) {}
        }
      }
    });
  }

  // DOMParser over a fresh HTML document; XMLSerializer over outerHTML.
  function DOMParser() {}
  DOMParser.prototype.parseFromString = function (str, type) {
    var doc = D.implementation.createHTMLDocument('');
    str = String(str);
    var html = doc.documentElement;
    var m = /<html[^>]*>([\s\S]*)<\/html>/i.exec(str);
    if (m) {
      html.innerHTML = m[1];
    } else if (/^\s*<\?xml|^\s*<(svg|rss|feed)\b/i.test(str) && type !== 'text/html') {
      doc.body.innerHTML = str.replace(/^\s*<\?xml[^>]*>/, '');
      var root = doc.body.firstElementChild;
      if (root) {
        try { Object.defineProperty(doc, 'documentElement', { value: root, configurable: true }); } catch (e) {}
      }
    } else {
      var hm = /<head[^>]*>([\s\S]*?)<\/head>/i.exec(str), bm = /<body[^>]*>([\s\S]*?)(<\/body>|$)/i.exec(str);
      if (hm && doc.head) doc.head.innerHTML = hm[1];
      doc.body.innerHTML = bm ? bm[1] : (hm ? str.replace(hm[0], '') : str);
    }
    return doc;
  };
  def(G, 'DOMParser', DOMParser);
  function XMLSerializer() {}
  XMLSerializer.prototype.serializeToString = function (node) {
    if (!node) return '';
    if (node.nodeType === 9) return node.documentElement ? node.documentElement.outerHTML : '';
    if (node.nodeType === 3) return node.textContent;
    if (node.nodeType === 11) { var d = D.createElement('div'); d.appendChild(node.cloneNode(true)); return d.innerHTML; }
    return node.outerHTML || '';
  };
  def(G, 'XMLSerializer', XMLSerializer);

  def(G, 'Option', function Option(text, value, defaultSelected, selected) {
    var o = D.createElement('option');
    if (text !== undefined) o.textContent = String(text);
    if (value !== undefined) o.setAttribute('value', String(value));
    if (defaultSelected) o.setAttribute('selected', '');
    if (selected) o.selected = true;
    return o;
  });
  def(G, 'FontFace', function FontFace(family, source, desc) {
    this.family = String(family); this.status = 'unloaded';
    desc = desc || {};
    this.style = desc.style || 'normal'; this.weight = desc.weight || 'normal'; this.display = desc.display || 'auto';
    var self = this;
    this.loaded = Promise.resolve().then(function () { self.status = 'loaded'; return self; });
    this.load = function () { return self.loaded; };
  });
  def(G, 'ImageData', function ImageData(a, b, c) {
    if (typeof a === 'number') { this.width = a; this.height = b; this.data = new Uint8ClampedArray(a * b * 4); }
    else { this.data = a; this.width = b; this.height = c || (a.length / 4 / b); }
    this.colorSpace = 'srgb';
  });
  def(G, 'Path2D', function Path2D() { this.ops = []; });
  ['moveTo', 'lineTo', 'arc', 'arcTo', 'rect', 'roundRect', 'ellipse', 'bezierCurveTo', 'quadraticCurveTo', 'closePath', 'addPath'].forEach(function (m) {
    def(G.Path2D.prototype, m, function () { this.ops.push([m].concat(AP.slice.call(arguments))); });
  });
  function abstract(name, statics) {
    var C = function () { throw new TypeError('Illegal constructor'); };
    Object.defineProperty(C, 'name', { value: name });
    for (var k in statics || {}) C[k] = statics[k];
    def(G, name, C);
  }
  abstract('MediaQueryList');
  abstract('StyleSheet');
  abstract('CSSRule', { STYLE_RULE: 1, CHARSET_RULE: 2, IMPORT_RULE: 3, MEDIA_RULE: 4, FONT_FACE_RULE: 5, PAGE_RULE: 6, KEYFRAMES_RULE: 7, KEYFRAME_RULE: 8, SUPPORTS_RULE: 12 });
  abstract('CSSStyleRule');
  abstract('CSSMediaRule');
  abstract('CSSStyleDeclaration');
  function waapiCopyTiming(t) {
    t = t || {};
    return {
      delay: Number(t.delay) || 0,
      endDelay: Number(t.endDelay) || 0,
      iterationStart: Number(t.iterationStart) || 0,
      iterations: t.iterations === undefined ? 1 : Number(t.iterations),
      duration: t.duration === undefined || t.duration === 'auto' ? 0 : (Number(t.duration) || 0),
      direction: t.direction || 'normal',
      fill: t.fill || 'none',
      easing: t.easing || 'linear'
    };
  }
  function waapiNormalizeTiming(options) {
    if (typeof options === 'number') return waapiCopyTiming({ duration: options });
    return waapiCopyTiming(options);
  }
  function ScrollTimeline(options) {
    if (!(this instanceof ScrollTimeline)) throw new TypeError("Failed to construct 'ScrollTimeline': Please use the 'new' operator.");
    options = options || {};
    this._kind = 'scroll';
    this._source = options.source === undefined ? null : options.source;
    this._axis = options.axis || 'block';
    this._inset = 'auto';
  }
  if (ScrollTimeline.prototype) {
    Object.defineProperty(ScrollTimeline.prototype, 'source', {
      get: function () { return this._source || null; }, configurable: true, enumerable: true
    });
    Object.defineProperty(ScrollTimeline.prototype, 'axis', {
      get: function () { return this._axis || 'block'; }, configurable: true, enumerable: true
    });
    Object.defineProperty(ScrollTimeline.prototype, 'currentTime', {
      get: function () { return null; }, configurable: true, enumerable: true
    });
  }
  def(G, 'ScrollTimeline', ScrollTimeline);
  function ViewTimeline(options) {
    if (!(this instanceof ViewTimeline)) throw new TypeError("Failed to construct 'ViewTimeline': Please use the 'new' operator.");
    options = options || {};
    this._kind = 'view';
    this._source = options.source === undefined ? null : options.source;
    this._subject = options.subject === undefined ? null : options.subject;
    this._axis = options.axis || 'block';
    this._inset = options.inset === undefined ? 'auto' : String(options.inset);
  }
  if (ViewTimeline.prototype) {
    if (G.ScrollTimeline) { try { Object.setPrototypeOf(ViewTimeline.prototype, G.ScrollTimeline.prototype); } catch (e) {} }
    Object.defineProperty(ViewTimeline.prototype, 'subject', {
      get: function () { return this._subject || null; }, configurable: true, enumerable: true
    });
    Object.defineProperty(ViewTimeline.prototype, 'inset', {
      get: function () { return this._inset || 'auto'; }, configurable: true, enumerable: true
    });
    Object.defineProperty(ViewTimeline.prototype, 'currentTime', {
      get: function () { return null; }, configurable: true, enumerable: true
    });
  }
  def(G, 'ViewTimeline', ViewTimeline);
  def(G, 'Animation', function Animation(effect, timeline) {
    if (!(this instanceof Animation)) throw new TypeError("Failed to construct 'Animation': Please use the 'new' operator.");
    if (effect && typeof G.__veyraCreateAnimation === 'function') {
      var target = effect._target !== undefined ? effect._target : effect.target;
      if (target && typeof target.__node === 'number') {
        var made = G.__veyraCreateAnimation(effect, timeline === undefined ? null : timeline);
        if (made) {
          try { effect._animation = made; } catch (e) {}
          return made;
        }
      }
    }
    this.effect = effect || null;
    if (effect) { try { effect._animation = this; } catch (e) {} }
    this.currentTime = null;
    this.startTime = null;
    this.playState = 'idle';
    this.playbackRate = 1;
    this.pending = false;
    this.onfinish = null;
    this.oncancel = null;
    this.finished = new Promise(function () {});
    this.ready = Promise.resolve(this);
  });
  if (G.Animation) {
    def(G.Animation.prototype, 'play', function () {
      if (this.playState === 'finished') this.currentTime = 0;
      if (this.currentTime === null) this.currentTime = 0;
      this.playState = 'running';
      this.startTime = performance.now() - (this.currentTime || 0) / (this.playbackRate || 1);
    });
    def(G.Animation.prototype, 'pause', function () {
      if (this.playState === 'idle') this.currentTime = 0;
      this.playState = 'paused';
      this.startTime = null;
    });
    def(G.Animation.prototype, 'cancel', function () {
      this.playState = 'idle';
      this.currentTime = null;
      this.startTime = null;
    });
    def(G.Animation.prototype, 'finish', function () {
      this.playState = 'finished';
      this.startTime = null;
    });
    def(G.Animation.prototype, 'reverse', function () {
      this.playbackRate = -this.playbackRate;
      if (this.playState !== 'running') {
        if (this.currentTime === null) this.currentTime = 0;
        this.playState = 'running';
      }
      this.startTime = performance.now() - (this.currentTime || 0) / (this.playbackRate || 1);
    });
    def(G.Animation.prototype, 'commitStyles', function () {});
    def(G.Animation.prototype, 'persist', function () {
      if (this._replaceState !== 'removed') this._replaceState = 'persisted';
    });
    def(G.Animation.prototype, 'updatePlaybackRate', function (rate) { this.playbackRate = rate; });
    if (!Object.getOwnPropertyDescriptor(G.Animation.prototype, 'replaceState')) {
      Object.defineProperty(G.Animation.prototype, 'replaceState', {
        get: function () { return this._replaceState || 'active'; },
        configurable: true, enumerable: true
      });
    }
    if (G.EventTarget) { try { Object.setPrototypeOf(G.Animation.prototype, G.EventTarget.prototype); } catch (e) {} }
  }
  def(G, 'KeyframeEffect', function KeyframeEffect(target, keyframes, options) {
    if (!(this instanceof KeyframeEffect)) throw new TypeError("Failed to construct 'KeyframeEffect': Please use the 'new' operator.");
    this._target = target || null;
    this._keyframes = keyframes === undefined ? [] : keyframes;
    this._timing = waapiNormalizeTiming(options);
    this._timelineOption = (options && typeof options === 'object' && options.timeline !== undefined) ? options.timeline : null;
    function validComp(c) { return c === 'replace' || c === 'add' || c === 'accumulate'; }
    var comp = (options && typeof options === 'object' && options.composite !== undefined) ? options.composite : 'replace';
    if (!validComp(comp)) {
      throw new TypeError("Invalid composite operation: " + comp);
    }
    if (Array.isArray(keyframes)) {
      for (var ki = 0; ki < keyframes.length; ki++) {
        var kf = keyframes[ki];
        if (kf && typeof kf === 'object' && kf.composite !== undefined && !validComp(kf.composite)) {
          throw new TypeError("Invalid composite operation: " + kf.composite);
        }
      }
    } else if (keyframes && typeof keyframes === 'object' && keyframes.composite !== undefined && !validComp(keyframes.composite)) {
      throw new TypeError("Invalid composite operation: " + keyframes.composite);
    }
    this._composite = comp;
    this._animation = null;
  });
  function waapiKeyframeValueText(v) {
    if (typeof v === 'number') return String(v);
    if (typeof v === 'string') return v;
    return String(v);
  }
  function waapiComputedKeyframes(effect) {
    var raw = effect._keyframes;
    var effectComp = effect._composite || 'replace';
    var frames = [];
    if (Array.isArray(raw)) {
      for (var i = 0; i < raw.length; i++) {
        var item = raw[i];
        if (!item || typeof item !== 'object') { frames.push({ raw: {}, offset: null, composite: 'auto' }); continue; }
        var props = {};
        for (var k in item) {
          if (!Object.prototype.hasOwnProperty.call(item, k)) continue;
          if (k === 'offset' || k === 'easing' || k === 'composite') continue;
          props[k] = waapiKeyframeValueText(item[k]);
        }
        frames.push({
          raw: props,
          offset: (typeof item.offset === 'number' && isFinite(item.offset)) ? item.offset : null,
          easing: typeof item.easing === 'string' ? item.easing : 'linear',
          composite: (typeof item.composite === 'string') ? item.composite : 'auto'
        });
      }
    } else if (raw && typeof raw === 'object') {
      var props2 = [];
      var maxLen = 0;
      var objComp = (raw.composite !== undefined) ? raw.composite : 'auto';
      var objOffset = (typeof raw.offset === 'number' && isFinite(raw.offset)) ? raw.offset : null;
      var objEasing = (typeof raw.easing === 'string') ? raw.easing : 'linear';
      for (var key in raw) {
        if (!Object.prototype.hasOwnProperty.call(raw, key)) continue;
        if (key === 'offset' || key === 'easing' || key === 'composite') continue;
        var val = raw[key];
        var arr = Array.isArray(val) ? val : [val];
        if (!arr.length) continue;
        maxLen = Math.max(maxLen, arr.length);
        props2.push([key, arr]);
      }
      for (var j = 0; j < maxLen; j++) {
        var p = {};
        for (var q = 0; q < props2.length; q++) {
          var vals = props2[q][1];
          p[props2[q][0]] = waapiKeyframeValueText(vals[Math.min(j, vals.length - 1)]);
        }
        frames.push({ raw: p, offset: objOffset, easing: objEasing, composite: objComp });
      }
    }
    // Resolve computed offsets the same way the animation engine does.
    var n = frames.length;
    var explicit = frames.map(function (f) { return f.offset; });
    if (n > 0) {
      if (explicit[0] === null) explicit[0] = 0;
      if (n === 1) { if (frames[0].offset === null) explicit[0] = 1; }
      else if (explicit[n - 1] === null) explicit[n - 1] = 1;
    }
    var computed = new Array(n);
    for (var a = 0; a < n; a++) {
      if (explicit[a] !== null) { computed[a] = Math.max(0, Math.min(1, explicit[a])); continue; }
      var prev = [0, 0];
      for (var b = a - 1; b >= 0; b--) { if (explicit[b] !== null) { prev = [b, explicit[b]]; break; } }
      var next = [n - 1, 1];
      for (var c = a + 1; c < n; c++) { if (explicit[c] !== null) { next = [c, explicit[c]]; break; } }
      var denom = Math.max(1, next[0] - prev[0]);
      computed[a] = prev[1] + (next[1] - prev[1]) * ((a - prev[0]) / denom);
    }
    var out = [];
    for (var d = 0; d < n; d++) {
      var o = { offset: frames[d].offset, computedOffset: computed[d], easing: frames[d].easing, composite: frames[d].composite };
      for (var prop in frames[d].raw) {
        if (Object.prototype.hasOwnProperty.call(frames[d].raw, prop)) o[prop] = frames[d].raw[prop];
      }
      out.push(o);
    }
    return out;
  }
  if (G.KeyframeEffect) {
    Object.defineProperty(G.KeyframeEffect.prototype, 'target', {
      get: function () { return this._target || null; },
      configurable: true, enumerable: true
    });
    Object.defineProperty(G.KeyframeEffect.prototype, 'pseudoElement', {
      get: function () { return null; },
      configurable: true, enumerable: true
    });
    Object.defineProperty(G.KeyframeEffect.prototype, 'composite', {
      get: function () { return this._composite || 'replace'; },
      set: function (v) {
        if (v !== 'replace' && v !== 'add' && v !== 'accumulate') {
          throw new TypeError("Invalid composite operation: " + v);
        }
        this._composite = v;
        if (this._animation && typeof this._animation.__veyra_updateComposite === 'function') {
          this._animation.__veyra_updateComposite(v);
        }
      },
      configurable: true, enumerable: true
    });
    def(G.KeyframeEffect.prototype, 'getKeyframes', function () {
      return waapiComputedKeyframes(this);
    });
    Object.defineProperty(G.KeyframeEffect.prototype, 'timing', {
      get: function () { return waapiCopyTiming(this._timing); },
      configurable: true, enumerable: true
    });
    Object.defineProperty(G.KeyframeEffect.prototype, 'computedTiming', {
      get: function () { return this.getComputedTiming(); },
      configurable: true, enumerable: true
    });
    def(G.KeyframeEffect.prototype, 'getTiming', function () {
      return waapiCopyTiming(this._timing);
    });
    def(G.KeyframeEffect.prototype, 'getComputedTiming', function () {
      var t = waapiCopyTiming(this._timing);
      var duration = t.duration < 0 ? 0 : t.duration;
      var iterations = isNaN(t.iterations) ? 1 : t.iterations;
      var activeDuration = iterations === Infinity ? Infinity : duration * iterations;
      var delay = t.delay || 0;
      var endTime = delay + activeDuration;
      var a = this._animation;
      var ct = (a && typeof a.currentTime === 'number') ? a.currentTime : null;
      var localTime = ct === null ? null : ct - delay;
      var progress = null, currentIteration = null;
      if (localTime !== null) {
        var fill = t.fill || 'none';
        var alternate = (t.direction === 'alternate' || t.direction === 'alternate-reverse');
        var alternateReverse = (t.direction === 'alternate-reverse');
        if (localTime < 0) {
          if (fill === 'backwards' || fill === 'both') { progress = 0; currentIteration = 0; }
        } else if (activeDuration !== Infinity && localTime >= activeDuration - 1e-6) {
          if ((fill === 'forwards' || fill === 'both') && iterations > 0) {
            var idx = (iterations - Math.floor(iterations) < 1e-6) ? Math.max(0, Math.ceil(iterations) - 1) : Math.floor(iterations);
            var frac = (iterations - Math.floor(iterations) < 1e-6) ? 1 : iterations - Math.floor(iterations);
            if (t.direction === 'reverse' || (alternate && ((idx % 2 === 1) !== alternateReverse))) frac = 1 - frac;
            progress = frac; currentIteration = idx;
          }
        } else if (duration > 0) {
          var total = localTime / duration;
          var index = Math.floor(total);
          var local = total - index;
          if (t.direction === 'reverse' || (alternate && ((index % 2 === 1) !== alternateReverse))) local = 1 - local;
          progress = local; currentIteration = index;
        } else if (iterations > 0) {
          progress = 0; currentIteration = 0;
        }
      }
      return {
        delay: delay, endDelay: t.endDelay, iterationStart: t.iterationStart,
        iterations: iterations, duration: duration, direction: t.direction,
        fill: t.fill, easing: t.easing, activeDuration: activeDuration,
        endTime: endTime, localTime: localTime, progress: progress,
        currentIteration: currentIteration
      };
    });
    def(G.KeyframeEffect.prototype, 'updateTiming', function (timing) {
      if (!timing || typeof timing !== 'object') return;
      var t = this._timing || (this._timing = waapiCopyTiming({}));
      if (timing.delay !== undefined) t.delay = Number(timing.delay) || 0;
      if (timing.endDelay !== undefined) t.endDelay = Number(timing.endDelay) || 0;
      if (timing.iterationStart !== undefined) t.iterationStart = Number(timing.iterationStart) || 0;
      if (timing.iterations !== undefined) t.iterations = Number(timing.iterations);
      if (timing.duration !== undefined) t.duration = timing.duration === 'auto' ? 0 : (Number(timing.duration) || 0);
      if (timing.direction !== undefined) t.direction = timing.direction;
      if (timing.fill !== undefined) t.fill = timing.fill;
      if (timing.easing !== undefined) t.easing = timing.easing;
      if (this._animation && typeof this._animation.__veyra_updateTiming === 'function') {
        this._animation.__veyra_updateTiming(timing);
      }
    });
  }
  abstract('CSSAnimation');
  abstract('CSSTransition');
  if (G.CSSAnimation && G.Animation) { try { Object.setPrototypeOf(G.CSSAnimation.prototype, G.Animation.prototype); } catch (e) {} }
  if (G.CSSTransition && G.Animation) { try { Object.setPrototypeOf(G.CSSTransition.prototype, G.Animation.prototype); } catch (e) {} }
  abstract('ViewTransition');
  abstract('CanvasRenderingContext2D');
  if (G.MediaQueryList && G.matchMedia) {
    try { Object.setPrototypeOf(G.MediaQueryList.prototype, (G.EventTarget || Object).prototype); } catch (e) {}
  }

  // ---- Navigator ---------------------------------------------------------

  var N = G.navigator;
  if (N) {
    // Analytics beacons: a fire-and-forget POST.
    def(N, 'sendBeacon', function (url, data) {
      try {
        G.fetch(String(url), { method: 'POST', body: data === undefined ? null : data, keepalive: true, credentials: 'include' }).catch(function () {});
      } catch (e) {}
      return true;
    });
    def(N, 'deviceMemory', 8);
    def(N, 'doNotTrack', null);
    def(N, 'pdfViewerEnabled', false);
    def(N, 'vibrate', function () { return false; });
    def(N, 'canShare', function () { return false; });
    def(N, 'share', function () { return rejected('NotAllowedError', 'Share is not supported'); });
    def(N, 'getGamepads', function () { return []; });
    def(N, 'javaEnabled', function () { return false; });
    def(N, 'registerProtocolHandler', function () {});
    def(N, 'geolocation', {
      getCurrentPosition: function (ok, err) { if (err) setTimeout(function () { err({ code: 1, message: 'User denied Geolocation', PERMISSION_DENIED: 1, POSITION_UNAVAILABLE: 2, TIMEOUT: 3 }); }); },
      watchPosition: function (ok, err) { this.getCurrentPosition(ok, err); return 0; },
      clearWatch: function () {}
    });
    def(N, 'storage', {
      estimate: function () { return resolved({ quota: 1073741824, usage: 0, usageDetails: {} }); },
      persist: function () { return resolved(false); },
      persisted: function () { return resolved(false); },
      getDirectory: function () { return rejected('SecurityError'); }
    });
    def(N, 'locks', {
      request: function (name, opts, cb) {
        if (typeof opts === 'function') cb = opts;
        return Promise.resolve().then(function () { return cb({ name: name, mode: 'exclusive' }); });
      },
      query: function () { return resolved({ held: [], pending: [] }); }
    });
    def(N, 'scheduling', { isInputPending: function () { return false; } });
    def(N, 'mediaDevices', {
      enumerateDevices: function () { return resolved([]); },
      getUserMedia: function () { return rejected('NotAllowedError', 'Permission denied'); },
      getDisplayMedia: function () { return rejected('NotAllowedError', 'Permission denied'); },
      getSupportedConstraints: function () { return {}; },
      addEventListener: function () {}, removeEventListener: function () {}
    });
    def(N, 'credentials', {
      get: function () { return resolved(null); },
      store: function (c) { return resolved(c); },
      create: function () { return resolved(null); },
      preventSilentAccess: function () { return resolved(); }
    });
  }
})();

// HTML attribute reflection (HTML §2.6.1). IDL properties such as
// `form.method`, `td.colSpan`, `script.defer` or `label.htmlFor` mirror a
// content attribute with typed conversion; frameworks read and write them
// directly. Accessors live on the interface prototypes, so a native property
// on a node wrapper still takes precedence.
(function () {
  if (typeof document === 'undefined' || typeof HTMLElement === 'undefined') return;
  function str(attr) {
    return {
      get: function () { var v = this.getAttribute(attr); return v === null ? '' : v; },
      set: function (v) { this.setAttribute(attr, String(v)); }
    };
  }
  function bool(attr) {
    return {
      get: function () { return this.hasAttribute(attr); },
      set: function (v) { if (v) this.setAttribute(attr, ''); else this.removeAttribute(attr); }
    };
  }
  function parseIntAttr(v) {
    var m = /^[\t\n\f\r ]*([-+]?\d+)/.exec(v);
    return m ? parseInt(m[1], 10) : NaN;
  }
  // `limited`: values below `min` fall back to the default; `clamp`: they
  // are clamped into [min, max].
  function num(attr, def, min, max, clamp) {
    return {
      get: function () {
        var v = this.getAttribute(attr);
        if (v === null) return def;
        var n = parseIntAttr(v);
        if (isNaN(n)) return def;
        if (min !== undefined && n < min) return clamp ? min : def;
        if (max !== undefined && n > max) return clamp ? max : def;
        return n;
      },
      set: function (v) {
        var n = Math.trunc(Number(v)) || 0;
        if (min !== undefined && min >= 0 && n < 0 && !clamp) throw new DOMException('The value provided is negative.', 'IndexSizeError');
        this.setAttribute(attr, String(n));
      }
    };
  }
  function dbl(attr, def, positive) {
    return {
      get: function () {
        var v = this.getAttribute(attr);
        var n = v === null ? NaN : parseFloat(v);
        if (isNaN(n) || !isFinite(n) || (positive && n <= 0)) return def;
        return n;
      },
      set: function (v) { this.setAttribute(attr, String(Number(v))); }
    };
  }
  function en(attr, values, missing, invalid) {
    return {
      get: function () {
        var v = this.getAttribute(attr);
        if (v === null) return missing;
        var lower = v.toLowerCase();
        return values.indexOf(lower) >= 0 ? lower : invalid;
      },
      set: function (v) {
        if (v === null && missing === null) this.removeAttribute(attr);
        else this.setAttribute(attr, String(v));
      }
    };
  }
  function cors() {
    var d = en('crossorigin', ['anonymous', 'use-credentials'], null, 'anonymous');
    var get = d.get;
    d.get = function () { var v = this.getAttribute('crossorigin'); return v === '' ? 'anonymous' : get.call(this); };
    return d;
  }
  function url(attr, docFallback) {
    return {
      get: function () {
        var v = this.getAttribute(attr);
        if (v === null) return docFallback ? String(document.URL) : '';
        try { return new URL(v, document.baseURI).href; } catch (e) { return v; }
      },
      set: function (v) { this.setAttribute(attr, String(v)); }
    };
  }
  var textProp = {
    get: function () { return this.textContent; },
    set: function (v) { this.textContent = v === null ? '' : String(v); }
  };
  var priority = en('fetchpriority', ['high', 'low', 'auto'], 'auto', 'auto');
  var formMethod = en('formmethod', ['get', 'post', 'dialog'], '', 'get');
  var formEnctype = en('formenctype', ['application/x-www-form-urlencoded', 'multipart/form-data', 'text/plain'], '', 'application/x-www-form-urlencoded');
  var enctype = en('enctype', ['application/x-www-form-urlencoded', 'multipart/form-data', 'text/plain'], 'application/x-www-form-urlencoded', 'application/x-www-form-urlencoded');
  // Scripts made by `createElement` are "force async" until `async = false`.
  var parserScripts = new WeakSet(), asyncCleared = new WeakSet();
  try {
    var initial = document.querySelectorAll('script');
    for (var i = 0; i < initial.length; i++) parserScripts.add(initial[i]);
  } catch (e) {}
  var table = {
    HTMLElement: {
      autofocus: bool('autofocus'), nonce: str('nonce'), enterKeyHint: str('enterkeyhint'),
      autocapitalize: str('autocapitalize'),
      translate: {
        get: function () {
          for (var e = this; e && e.getAttribute; e = e.parentNode) {
            var v = e.getAttribute('translate');
            if (v !== null) { v = v.toLowerCase(); if (v === '' || v === 'yes') return true; if (v === 'no') return false; }
          }
          return true;
        },
        set: function (v) { this.setAttribute('translate', v ? 'yes' : 'no'); }
      }
    },
    HTMLInputElement: {
      readOnly: bool('readonly'), required: bool('required'), multiple: bool('multiple'),
      placeholder: str('placeholder'), maxLength: num('maxlength', -1, 0), minLength: num('minlength', -1, 0),
      size: num('size', 20, 1), min: str('min'), max: str('max'), step: str('step'), pattern: str('pattern'),
      autocomplete: str('autocomplete'), accept: str('accept'), alt: str('alt'), dirName: str('dirname'),
      defaultValue: str('value'), defaultChecked: bool('checked'), formNoValidate: bool('formnovalidate'),
      formAction: url('formaction', true), formMethod: formMethod, formEnctype: formEnctype, formTarget: str('formtarget'),
      src: url('src'), width: num('width', 0, 0), height: num('height', 0, 0),
      list: { get: function () { var id = this.getAttribute('list'); return id ? document.getElementById(id) : null; } }
    },
    HTMLButtonElement: {
      type: en('type', ['submit', 'reset', 'button'], 'submit', 'submit'),
      formAction: url('formaction', true), formMethod: formMethod, formEnctype: formEnctype,
      formNoValidate: bool('formnovalidate'), formTarget: str('formtarget')
    },
    HTMLFormElement: {
      method: en('method', ['get', 'post', 'dialog'], 'get', 'get'), action: url('action', true),
      enctype: enctype, encoding: enctype, target: str('target'), noValidate: bool('novalidate'),
      acceptCharset: str('accept-charset'), autocomplete: en('autocomplete', ['on', 'off'], 'on', 'on'), rel: str('rel')
    },
    HTMLTextAreaElement: {
      rows: num('rows', 2, 1), cols: num('cols', 20, 1), placeholder: str('placeholder'), readOnly: bool('readonly'),
      required: bool('required'), maxLength: num('maxlength', -1, 0), minLength: num('minlength', -1, 0),
      wrap: str('wrap'), autocomplete: str('autocomplete'), dirName: str('dirname'), defaultValue: textProp
    },
    HTMLSelectElement: { multiple: bool('multiple'), size: num('size', 0, 0), required: bool('required'), autocomplete: str('autocomplete') },
    HTMLOptionElement: {
      defaultSelected: bool('selected'),
      label: {
        get: function () { var l = this.getAttribute('label'); return l !== null ? l : this.textContent.replace(/[\t\n\f\r ]+/g, ' ').trim(); },
        set: function (v) { this.setAttribute('label', String(v)); }
      }
    },
    HTMLOptGroupElement: { label: str('label') },
    HTMLFieldSetElement: { name: str('name') },
    HTMLLabelElement: { htmlFor: str('for') },
    HTMLDetailsElement: { open: bool('open') },
    HTMLDialogElement: { open: bool('open') },
    HTMLTableCellElement: {
      colSpan: num('colspan', 1, 1, 1000, true), rowSpan: num('rowspan', 1, 0, 65534, true),
      headers: str('headers'), scope: str('scope'), abbr: str('abbr')
    },
    HTMLTableColElement: { span: num('span', 1, 1, 1000, true) },
    HTMLOListElement: { start: num('start', 1), reversed: bool('reversed'), type: str('type') },
    HTMLLIElement: { value: num('value', 0) },
    HTMLMediaElement: {
      autoplay: bool('autoplay'), controls: bool('controls'), loop: bool('loop'), defaultMuted: bool('muted'),
      preload: str('preload'), crossOrigin: cors()
    },
    HTMLVideoElement: { playsInline: bool('playsinline'), poster: url('poster'), width: num('width', 0, 0), height: num('height', 0, 0) },
    HTMLIFrameElement: {
      allow: str('allow'), allowFullscreen: bool('allowfullscreen'), loading: en('loading', ['lazy', 'eager'], 'eager', 'eager'),
      referrerPolicy: str('referrerpolicy'), srcdoc: str('srcdoc'), width: str('width'), height: str('height')
    },
    HTMLImageElement: {
      crossOrigin: cors(), referrerPolicy: str('referrerpolicy'), useMap: str('usemap'), isMap: bool('ismap'),
      fetchPriority: priority
    },
    HTMLLinkElement: {
      crossOrigin: cors(), integrity: str('integrity'), referrerPolicy: str('referrerpolicy'),
      imageSrcset: str('imagesrcset'), imageSizes: str('imagesizes'), fetchPriority: priority, disabled: bool('disabled')
    },
    HTMLScriptElement: {
      text: textProp, crossOrigin: cors(), integrity: str('integrity'), noModule: bool('nomodule'), defer: bool('defer'),
      charset: str('charset'), referrerPolicy: str('referrerpolicy'), fetchPriority: priority, event: str('event'),
      htmlFor: str('for'),
      async: {
        get: function () {
          return this.hasAttribute('async') || (!parserScripts.has(this) && !asyncCleared.has(this));
        },
        set: function (v) {
          if (v) this.setAttribute('async', '');
          else { this.removeAttribute('async'); asyncCleared.add(this); }
        }
      }
    },
    HTMLTimeElement: { dateTime: str('datetime') },
    HTMLDataElement: { value: str('value') },
    HTMLSourceElement: { src: url('src'), srcset: str('srcset'), sizes: str('sizes'), media: str('media'), type: str('type') },
    HTMLTrackElement: { src: url('src'), kind: str('kind'), srclang: str('srclang'), label: str('label'), default: bool('default') },
    HTMLAnchorElement: { hreflang: str('hreflang'), type: str('type'), ping: str('ping'), referrerPolicy: str('referrerpolicy'), text: textProp },
    HTMLAreaElement: { alt: str('alt'), coords: str('coords'), shape: str('shape'), ping: str('ping'), referrerPolicy: str('referrerpolicy') },
    HTMLBaseElement: { target: str('target') },
    HTMLStyleElement: { media: str('media') },
    HTMLProgressElement: { max: dbl('max', 1, true) },
    HTMLMeterElement: { min: dbl('min', 0), max: dbl('max', 1), low: dbl('low', 0), high: dbl('high', 1), optimum: dbl('optimum', 0.5) },
    HTMLCanvasElement: { width: num('width', 300, 0), height: num('height', 150, 0) },
    HTMLEmbedElement: { type: str('type'), width: str('width'), height: str('height'), src: url('src') },
    HTMLObjectElement: { type: str('type'), width: str('width'), height: str('height'), data: url('data') },
    HTMLQuoteElement: { cite: url('cite') },
    HTMLModElement: { cite: url('cite'), dateTime: str('datetime') }
  };
  for (var iface in table) {
    var C = window[iface];
    if (typeof C !== 'function' || !C.prototype) continue;
    var P = C.prototype, props = table[iface];
    for (var name in props) {
      if (Object.prototype.hasOwnProperty.call(P, name)) continue;
      var d = props[name];
      Object.defineProperty(P, name, { get: d.get, set: d.set, enumerable: true, configurable: true });
    }
  }
})();

// ---- Browsing contexts and image decoding --------------------------------
(function () {
  'use strict';
  var W = window;
  function value(obj, name, v) {
    if (name in obj) return;
    try { Object.defineProperty(obj, name, { value: v, writable: true, configurable: true, enumerable: true }); } catch (e) {}
  }
  // `window.frames` is the window itself; `length` counts child frames.
  // Consent and ad stubs walk `frames` and `parent` looking for a locator
  // frame, and read properties of `window.frames` unguarded.
  value(W, 'frames', W);
  value(W, 'opener', null);
  value(W, 'closed', false);
  value(W, 'frameElement', null);
  value(W, 'status', '');
  if (!('length' in W)) {
    try {
      Object.defineProperty(W, 'length', {
        get: function () { return document.querySelectorAll('iframe,frame').length; },
        configurable: true, enumerable: true
      });
    } catch (e) {}
  }
  ['locationbar', 'menubar', 'personalbar', 'scrollbars', 'statusbar', 'toolbar'].forEach(function (n) {
    value(W, n, { visible: true });
  });

  // A connected <iframe> has a window. Veyra does not run nested documents,
  // so this is an about:blank-like window: it shares this realm's builtins
  // (`frame.contentWindow.Array`), has its own empty document, an
  // EventTarget of its own, and accepts postMessage.
  var frames = new WeakMap();
  function frameWindow(el) {
    if (!el.isConnected) return null;
    var w = frames.get(el);
    if (w) return w;
    w = Object.create(W);
    var doc = null;
    try { doc = document.implementation.createHTMLDocument(''); } catch (e) {}
    var target = typeof EventTarget === 'function' ? new EventTarget() : null;
    var own = {
      window: w, self: w, frames: w, parent: W.parent === W ? W : W.parent, top: W.top,
      frameElement: el, document: doc, opener: null, closed: false, length: 0,
      name: el.getAttribute('name') || '',
      location: { href: 'about:blank', origin: 'null', protocol: 'about:', host: '', hostname: '', pathname: 'blank', search: '', hash: '', toString: function () { return 'about:blank'; }, replace: function () {}, assign: function () {}, reload: function () {} },
      addEventListener: function (t, f, o) { if (target) target.addEventListener(t, f, o); },
      removeEventListener: function (t, f, o) { if (target) target.removeEventListener(t, f, o); },
      dispatchEvent: function (e) { return target ? target.dispatchEvent(e) : true; },
      postMessage: function (data) {
        var source = W;
        setTimeout(function () {
          var ev;
          try { ev = new MessageEvent('message', { data: data, origin: location.origin, source: source }); }
          catch (e) { ev = { type: 'message', data: data, origin: location.origin, source: source }; }
          if (target) target.dispatchEvent(ev);
          if (typeof w.onmessage === 'function') w.onmessage(ev);
        }, 0);
      }
    };
    for (var k in own) {
      try { Object.defineProperty(w, k, { value: own[k], writable: true, configurable: true, enumerable: true }); } catch (e) {}
    }
    frames.set(el, w);
    return w;
  }
  var IF = typeof HTMLIFrameElement === 'function' && HTMLIFrameElement.prototype;
  if (IF && !Object.prototype.hasOwnProperty.call(IF, 'contentWindow')) {
    Object.defineProperty(IF, 'contentWindow', {
      get: function () { return frameWindow(this); }, configurable: true, enumerable: true
    });
    Object.defineProperty(IF, 'contentDocument', {
      get: function () {
        // Cross-origin frames expose no document.
        var src = this.getAttribute('src');
        if (src && !/^\s*(about:|javascript:)/i.test(src)) {
          try { if (new URL(src, document.baseURI).origin !== location.origin) return null; } catch (e) { return null; }
        }
        var w = frameWindow(this);
        return w ? w.document : null;
      },
      configurable: true, enumerable: true
    });
  }

  // `img.decode()` settles once the image has loaded or failed.
  var IMG = typeof HTMLImageElement === 'function' && HTMLImageElement.prototype;
  if (IMG && !IMG.decode) {
    Object.defineProperty(IMG, 'decode', {
      value: function () {
        var img = this;
        return new Promise(function (resolve, reject) {
          function fail() {
            var e;
            try { e = new DOMException('The source image cannot be decoded.', 'EncodingError'); }
            catch (x) { e = new Error('The source image cannot be decoded.'); }
            reject(e);
          }
          if (img.complete) {
            if (img.naturalWidth > 0) resolve(); else fail();
            return;
          }
          img.addEventListener('load', function () { resolve(); }, { once: true });
          img.addEventListener('error', fail, { once: true });
        });
      },
      writable: true, configurable: true
    });
  }
})();

// ---- XMLHttpRequest ------------------------------------------------------
// The XHR standard over the engine's blocking transport (`__veyraHttp`): an
// async request completes in a later task, with readystatechange 1-4,
// loadstart/progress/load/loadend and EventTarget listeners, and
// `responseType` text/json/arraybuffer/blob/document. The old native object
// completed inside `send()` and had no addEventListener, so loaders that
// fetch-and-eval ran their code before the page defined its globals.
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

  // EventTarget behaviour for XHR objects: listeners (deduplicated, with
  // `once` and handleEvent objects) and then the `on…` handler.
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
  getter('responseXML', function () {
    var x = this._x;
    if (!x.resp || x.state !== 4 || (this.responseType !== '' && this.responseType !== 'document')) return null;
    var ct = (this.getResponseHeader('content-type') || '').toLowerCase();
    if (this.responseType === '' && !/xml|html/.test(ct)) return null;
    if (x.doc === undefined) {
      try { x.doc = new DOMParser().parseFromString(x.resp.text, /html/.test(ct) ? 'text/html' : 'application/xml'); }
      catch (e) { x.doc = null; }
    }
    return x.doc;
  });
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
    } else if (type === 'document') {
      x.value = this.responseXML;
    } else {
      x.value = null;
    }
    return x.value;
  });

  XMLHttpRequest.prototype.open = function (method, url, async) {
    var m = String(method), upper = m.toUpperCase();
    if (/^(DELETE|GET|HEAD|OPTIONS|POST|PUT|PATCH)$/.test(upper)) m = upper;
    var resolved;
    try { resolved = new URL(String(url), document.baseURI).href; }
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
    if (body && body.nodeType === 9) {
      setType('text/html;charset=UTF-8');
      return body.documentElement ? body.documentElement.outerHTML : '';
    }
    setType('text/plain;charset=UTF-8');
    return String(body);
  }

  function perform(xhr, body, generation) {
    var x = xhr._x;
    if (x.aborted || x.generation !== generation) return;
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
      x.state = 4;
      x.resp = null;
      if (!x.async) throw domError('NetworkError', "Failed to execute 'send' on 'XMLHttpRequest': Failed to load '" + x.url + "'.");
      xhr.dispatchEvent(makeEvent('readystatechange'));
      xhr.dispatchEvent(makeEvent('error'));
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
  };
  Object.defineProperty(XMLHttpRequest.prototype, Symbol.toStringTag, { value: 'XMLHttpRequest', configurable: true });
  G.XMLHttpRequest = XMLHttpRequest;
  G.XMLHttpRequestEventTarget = XMLHttpRequestEventTarget;
  G.XMLHttpRequestUpload = XMLHttpRequestUpload;
})();

// ---- Streams -------------------------------------------------------------
// Enough of the WHATWG Streams surface for libraries that pipe responses
  // through transforms. DocSearch checks `TransformStream` at startup; its
// absence was an uncaught ReferenceError that stopped the search control
// from being created at all.
(function () {
  'use strict';
  var G = globalThis;
  function def(obj, name, value) {
    if (!obj) return;
    try { if (name in obj && obj[name] !== undefined) return; } catch (e) { return; }
    try { Object.defineProperty(obj, name, { value: value, writable: true, configurable: true, enumerable: false }); }
    catch (e) { try { obj[name] = value; } catch (e2) {} }
  }
  function ReadableStream(source, strategy) {
    if (!(this instanceof ReadableStream)) throw new TypeError("Failed to construct 'ReadableStream': Please use the 'new' operator.");
    source = source || {};
    this._source = source;
    this._queue = [];
    this._reads = [];
    this._state = 'readable';
    this._error = undefined;
    this._pulling = false;
    this._locked = false;
    var self = this;
    var controller = {
      enqueue: function (chunk) {
        if (self._state !== 'readable') throw new TypeError('The stream is not in a state that permits enqueue');
        var read = self._reads.shift();
        if (read) read.resolve({ value: chunk, done: false });
        else self._queue.push(chunk);
        if (!self._queue.length) self._pull();
      },
      close: function () {
        if (self._state !== 'readable') throw new TypeError('The stream is not in a state that permits close');
        self._state = 'closed';
        while (self._reads.length) self._reads.shift().resolve({ value: undefined, done: true });
      },
      error: function (e) {
        if (self._state !== 'readable') return;
        self._state = 'errored';
        self._error = e;
        self._queue.length = 0;
        while (self._reads.length) self._reads.shift().reject(e);
      }
    };
    Object.defineProperty(controller, 'desiredSize', {
      get: function () { return self._state === 'errored' ? null : (self._queue.length ? 0 : 1); }
    });
    this._controller = controller;
    if (typeof source.start === 'function') {
      try { Promise.resolve(source.start(controller)).catch(function (e) { controller.error(e); }); }
      catch (e) { controller.error(e); }
    }
  }
  ReadableStream.prototype._pull = function () {
    var self = this;
    if (this._state !== 'readable' || this._pulling || !this._source.pull) return;
    if (!this._reads.length && this._queue.length) return;
    this._pulling = true;
    try {
      Promise.resolve(this._source.pull(this._controller)).then(function () {
        self._pulling = false;
        if (self._reads.length && !self._queue.length) self._pull();
      }, function (e) {
        self._pulling = false;
        self._controller.error(e);
      });
    } catch (e) {
      this._pulling = false;
      this._controller.error(e);
    }
  };
  ReadableStream.prototype._read = function () {
    var self = this;
    if (this._state === 'errored') return Promise.reject(this._error);
    if (this._queue.length) {
      var value = this._queue.shift();
      return Promise.resolve({ value: value, done: false }).then(function (r) {
        if (!self._queue.length) self._pull();
        return r;
      });
    }
    if (this._state === 'closed') return Promise.resolve({ value: undefined, done: true });
    return new Promise(function (resolve, reject) {
      self._reads.push({ resolve: resolve, reject: reject });
      self._pull();
    });
  };
  ReadableStream.prototype.getReader = function () {
    if (this._locked) throw new TypeError('The stream is locked to a reader');
    return new ReadableStreamDefaultReader(this);
  };
  ReadableStream.prototype.cancel = function (reason) {
    var self = this;
    if (this._state === 'closed') return Promise.resolve();
    this._state = 'closed';
    while (this._reads.length) this._reads.shift().resolve({ value: undefined, done: true });
    this._queue.length = 0;
    if (typeof this._source.cancel === 'function') {
      try { return Promise.resolve(this._source.cancel(reason)); } catch (e) { return Promise.reject(e); }
    }
    return Promise.resolve();
  };
  ReadableStream.prototype.pipeTo = function (destination, options) {
    var self = this;
    var reader = this.getReader();
    var writer = destination.getWriter();
    function pump() {
      return reader.read().then(function (r) {
        if (r.done) return writer.close();
        return writer.write(r.value).then(pump);
      });
    }
    var result = pump();
    result.then(function () { if (reader.releaseLock) reader.releaseLock(); }, function (e) {
      if (writer.abort) return writer.abort(e);
      throw e;
    });
    return result;
  };
  ReadableStream.prototype.pipeThrough = function (transform, options) {
    var result = this.pipeTo(transform.writable, options);
    // The consumer reads errors from the transformed side; do not also report
    // the piping promise as unhandled.
    if (result && typeof result.catch === 'function') result.catch(function () {});
    return transform.readable;
  };
  ReadableStream.prototype.tee = function () {
    var reader = this.getReader(), a = [], b = [], done = false, error = null;
    var waiters = [];
    function notify() { waiters.splice(0).forEach(function (w) { w(); }); }
    function fill() {
      if (done) return Promise.resolve();
      return reader.read().then(function (r) {
        if (r.done) { done = true; } else { a.push(r.value); b.push(r.value); }
        notify();
        return fill();
      }, function (e) { error = e; done = true; notify(); });
    }
    fill();
    function branch(queue) {
      return new ReadableStream({
        pull: function (c) {
          if (queue.length) { c.enqueue(queue.shift()); return; }
          if (error) { c.error(error); return; }
          if (done) { c.close(); return; }
          return new Promise(function (resolve) { waiters.push(resolve); }).then(function () { return branchPull(c, queue); });
        }
      });
    }
    function branchPull(c, queue) {
      if (queue.length) c.enqueue(queue.shift());
      else if (error) c.error(error);
      else if (done) c.close();
    }
    return [branch(a), branch(b)];
  };
  Object.defineProperty(ReadableStream.prototype, 'locked', {
    get: function () { return !!this._locked; }, configurable: true
  });
  Object.defineProperty(ReadableStream.prototype, Symbol.toStringTag, { value: 'ReadableStream', configurable: true });

  function ReadableStreamDefaultReader(stream) {
    this._stream = stream;
    stream._locked = true;
    var self = this;
    this.closed = new Promise(function (resolve, reject) {
      var check = function () {
        if (stream._state === 'closed') resolve();
        else if (stream._state === 'errored') reject(stream._error);
        else setTimeout(check, 0);
      };
      check();
    });
  }
  ReadableStreamDefaultReader.prototype.read = function () { return this._stream._read(); };
  ReadableStreamDefaultReader.prototype.cancel = function (reason) { return this._stream.cancel(reason); };
  ReadableStreamDefaultReader.prototype.releaseLock = function () { this._stream._locked = false; };
  Object.defineProperty(ReadableStreamDefaultReader.prototype, Symbol.toStringTag, { value: 'ReadableStreamDefaultReader', configurable: true });

  function WritableStream(sink, strategy) {
    if (!(this instanceof WritableStream)) throw new TypeError("Failed to construct 'WritableStream': Please use the 'new' operator.");
    this._sink = sink || {};
    this._state = 'writable';
    this._locked = false;
    this._chain = Promise.resolve();
    var self = this;
    this._controller = {
      error: function (e) { self._state = 'errored'; self._error = e; }
    };
    Object.defineProperty(this._controller, 'desiredSize', {
      get: function () { return self._state === 'writable' ? 1 : null; }
    });
    if (typeof this._sink.start === 'function') {
      try { Promise.resolve(this._sink.start(this._controller)).catch(function (e) { self._controller.error(e); }); }
      catch (e) { self._controller.error(e); }
    }
  }
  WritableStream.prototype.getWriter = function () {
    if (this._locked) throw new TypeError('The stream is locked to a writer');
    return new WritableStreamDefaultWriter(this);
  };
  WritableStream.prototype.abort = function (reason) {
    this._state = 'errored';
    this._error = reason;
    if (typeof this._sink.abort === 'function') {
      try { return Promise.resolve(this._sink.abort(reason)); } catch (e) { return Promise.reject(e); }
    }
    return Promise.resolve();
  };
  Object.defineProperty(WritableStream.prototype, 'locked', {
    get: function () { return !!this._locked; }, configurable: true
  });
  Object.defineProperty(WritableStream.prototype, Symbol.toStringTag, { value: 'WritableStream', configurable: true });

  function WritableStreamDefaultWriter(stream) {
    this._stream = stream;
    stream._locked = true;
    this._chain = Promise.resolve();
    this.closed = Promise.resolve();
    this.ready = Promise.resolve();
  }
  WritableStreamDefaultWriter.prototype.write = function (chunk) {
    var stream = this._stream;
    if (stream._state !== 'writable') return Promise.reject(stream._error || new TypeError('The stream is not writable'));
    this._chain = this._chain.then(function () {
      if (typeof stream._sink.write === 'function') return stream._sink.write(chunk);
    });
    return this._chain;
  };
  WritableStreamDefaultWriter.prototype.close = function () {
    var stream = this._stream;
    if (stream._state !== 'writable') return Promise.reject(new TypeError('The stream is not writable'));
    stream._state = 'closing';
    this._chain = this._chain.then(function () {
      if (typeof stream._sink.close === 'function') return stream._sink.close();
    }).then(function () { stream._state = 'closed'; });
    return this._chain;
  };
  WritableStreamDefaultWriter.prototype.abort = function (reason) { return this._stream.abort(reason); };
  WritableStreamDefaultWriter.prototype.releaseLock = function () { this._stream._locked = false; };
  Object.defineProperty(WritableStreamDefaultWriter.prototype, Symbol.toStringTag, { value: 'WritableStreamDefaultWriter', configurable: true });

  function TransformStream(transformer, writableStrategy, readableStrategy) {
    if (!(this instanceof TransformStream)) throw new TypeError("Failed to construct 'TransformStream': Please use the 'new' operator.");
    transformer = transformer || {};
    var readController;
    var readable = new ReadableStream({
      start: function (c) {
        readController = c;
        if (typeof transformer.start === 'function') return transformer.start(c);
      }
    });
    function fail(e) { readController.error(e); throw e; }
    var writable = new WritableStream({
      write: function (chunk) {
        if (typeof transformer.transform !== 'function') { readController.enqueue(chunk); return; }
        try {
          return Promise.resolve(transformer.transform(chunk, readController)).catch(fail);
        } catch (e) { return fail(e); }
      },
      close: function () {
        try {
          return Promise.resolve(typeof transformer.flush === 'function' ? transformer.flush(readController) : undefined)
            .then(function () { readController.close(); });
        } catch (e) { return Promise.reject(e); }
      },
      abort: function (reason) { readController.error(reason); }
    });
    this.readable = readable;
    this.writable = writable;
  }
  Object.defineProperty(TransformStream.prototype, Symbol.toStringTag, { value: 'TransformStream', configurable: true });

  function TextDecoderStream(label, options) {
    if (!(this instanceof TextDecoderStream)) throw new TypeError("Failed to construct 'TextDecoderStream': Please use the 'new' operator.");
    var decoder = label === undefined ? new TextDecoder() : new TextDecoder(label, options || {});
    var ts = new TransformStream({
      transform: function (chunk, controller) {
        var text = decoder.decode(chunk, { stream: true });
        if (text) controller.enqueue(text);
      },
      flush: function (controller) {
        var text = decoder.decode();
        if (text) controller.enqueue(text);
      }
    });
    this.readable = ts.readable;
    this.writable = ts.writable;
    this.encoding = decoder.encoding;
    this.fatal = !!(options && options.fatal);
    this.ignoreBOM = !!(options && options.ignoreBOM);
  }
  Object.defineProperty(TextDecoderStream.prototype, Symbol.toStringTag, { value: 'TextDecoderStream', configurable: true });

  function TextEncoderStream() {
    if (!(this instanceof TextEncoderStream)) throw new TypeError("Failed to construct 'TextEncoderStream': Please use the 'new' operator.");
    var encoder = new TextEncoder();
    var ts = new TransformStream({
      transform: function (chunk, controller) { controller.enqueue(encoder.encode(chunk)); },
      flush: function (controller) { var bytes = encoder.encode(''); if (bytes.length) controller.enqueue(bytes); }
    });
    this.readable = ts.readable;
    this.writable = ts.writable;
    this.encoding = 'utf-8';
  }
  Object.defineProperty(TextEncoderStream.prototype, Symbol.toStringTag, { value: 'TextEncoderStream', configurable: true });

  function CountQueuingStrategy(init) { this.highWaterMark = init.highWaterMark; }
  CountQueuingStrategy.prototype.size = function () { return 1; };
  function ByteLengthQueuingStrategy(init) { this.highWaterMark = init.highWaterMark; }
  ByteLengthQueuingStrategy.prototype.size = function (chunk) { return chunk.byteLength; };

  def(G, 'ReadableStream', ReadableStream);
  def(G, 'ReadableStreamDefaultReader', ReadableStreamDefaultReader);
  // A one-chunk ReadableStream over an already-fetched byte array, used for
  // `Response.body` (the engine's fetch completes the request before it
  // resolves, so the stream only has to hand the body over and close).
  def(G, '__veyraByteStream', function (bytes) {
    return new ReadableStream({
      start: function (c) {
        if (bytes && bytes.byteLength) c.enqueue(bytes);
        c.close();
      }
    });
  });
  def(G, 'WritableStream', WritableStream);
  def(G, 'WritableStreamDefaultWriter', WritableStreamDefaultWriter);
  def(G, 'TransformStream', TransformStream);
  def(G, 'TextDecoderStream', TextDecoderStream);
  def(G, 'TextEncoderStream', TextEncoderStream);
  def(G, 'CountQueuingStrategy', CountQueuingStrategy);
  def(G, 'ByteLengthQueuingStrategy', ByteLengthQueuingStrategy);
})();

// ---- Constructor prototypes ----------------------------------------------
// Every constructor has a `prototype` object. Several native ones had none,
// so `MutationObserver.prototype.observe = …` (performance and analytics
// wrappers) threw, `'searchParams' in URL.prototype` (URL polyfills' feature
// test) threw, and `x instanceof URL` was false. Instances made by the
// engine now inherit from these; `Image`/`Audio` share their element
// interface's prototype, as in browsers.
(function () {
  'use strict';
  var G = globalThis;
  function give(name, proto) {
    var C = G[name];
    if (typeof C !== 'function') return;
    if (C.prototype && (typeof C.prototype === 'object' || typeof C.prototype === 'function')) return;
    var P = proto || {};
    try { Object.defineProperty(C, 'prototype', { value: P, writable: false, enumerable: false, configurable: false }); }
    catch (e) { return; }
    if (!proto) {
      Object.defineProperty(P, 'constructor', { value: C, writable: true, configurable: true, enumerable: false });
      try { Object.defineProperty(P, Symbol.toStringTag, { value: name, configurable: true }); } catch (e) {}
    }
  }
  give('Image', G.HTMLImageElement && HTMLImageElement.prototype);
  give('Audio', G.HTMLAudioElement && HTMLAudioElement.prototype);
  ['URL', 'Headers', 'Response', 'Request', 'Worker', 'MessagePort', 'MessageChannel', 'CSSStyleSheet',
   'AbortController', 'PerformanceObserver', 'MutationObserver', 'IntersectionObserver', 'ResizeObserver'
  ].forEach(function (n) { give(n); });
  // Members feature tests look for on the prototype.
  if (G.URL && URL.prototype && !('searchParams' in URL.prototype)) {
    ['href', 'origin', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'searchParams', 'hash']
      .forEach(function (k) {
        Object.defineProperty(URL.prototype, k, { get: function () { return undefined; }, configurable: true, enumerable: true });
      });
  }
  if (G.URL && URL.prototype) {
    if (!Object.prototype.hasOwnProperty.call(URL.prototype, 'toString')) {
      Object.defineProperty(URL.prototype, 'toString', { value: function () { return String(this.href); }, writable: true, configurable: true });
    }
    if (!Object.prototype.hasOwnProperty.call(URL.prototype, 'toJSON')) {
      Object.defineProperty(URL.prototype, 'toJSON', { value: function () { return String(this.href); }, writable: true, configurable: true });
    }
  }
  if (typeof PerformanceObserver === 'function' && !PerformanceObserver.supportedEntryTypes) {
    try { Object.defineProperty(PerformanceObserver, 'supportedEntryTypes', { value: Object.freeze(['mark', 'measure', 'navigation', 'resource', 'paint']), configurable: true }); } catch (e) {}
  }
})();

// ---- Interface objects ---------------------------------------------------
// The names pages test with `instanceof` or patch through `X.prototype`:
// DOM collections, and the interfaces of the window's singletons. Calling
// them throws "Illegal constructor", as in browsers.
(function () {
  'use strict';
  var G = globalThis;
  function iface(name, parent) {
    if (typeof G[name] === 'function') return G[name];
    var C = function () { throw new TypeError('Illegal constructor'); };
    try { Object.defineProperty(C, 'name', { value: name }); } catch (e) {}
    var P = Object.create(parent || Object.prototype);
    Object.defineProperty(P, 'constructor', { value: C, writable: true, configurable: true });
    try { Object.defineProperty(P, Symbol.toStringTag, { value: name, configurable: true }); } catch (e) {}
    C.prototype = P;
    Object.defineProperty(G, name, { value: C, writable: true, configurable: true, enumerable: false });
    return C;
  }
  // Static collections are arrays underneath; their interface adds the
  // DOM methods and the type.
  var NL = iface('NodeList', Array.prototype);
  NL.prototype.item = function (i) { i = Number(i) >>> 0; return i < this.length ? this[i] : null; };
  var HC = iface('HTMLCollection', Array.prototype);
  HC.prototype.item = NL.prototype.item;
  HC.prototype.namedItem = function (name) {
    name = String(name);
    if (!name) return null;
    for (var i = 0; i < this.length; i++) if (this[i].id === name) return this[i];
    for (var j = 0; j < this.length; j++) {
      var el = this[j];
      if (el.getAttribute && el.getAttribute('name') === name) return el;
    }
    return null;
  };
  iface('RadioNodeList', NL.prototype);
  iface('HTMLFormControlsCollection', HC.prototype);
  iface('HTMLOptionsCollection', HC.prototype);

  // Singletons get their interface's prototype under their own members.
  function adopt(name, obj) {
    var C = iface(name);
    if (!obj || typeof obj !== 'object') return;
    try {
      if (Object.getPrototypeOf(obj) === Object.prototype) Object.setPrototypeOf(obj, C.prototype);
    } catch (e) {}
  }
  adopt('Location', G.location);
  adopt('History', G.history);
  adopt('Navigator', G.navigator);
  adopt('Screen', G.screen);
  adopt('Crypto', G.crypto);
  adopt('Performance', G.performance);
  adopt('VisualViewport', G.visualViewport);
  adopt('CustomElementRegistry', G.customElements);
  adopt('Clipboard', G.navigator && navigator.clipboard);
  adopt('Permissions', G.navigator && navigator.permissions);
  adopt('Geolocation', G.navigator && navigator.geolocation);
  iface('SubtleCrypto');
  iface('PerformanceEntry');
  iface('PerformanceMark', G.PerformanceEntry.prototype);
  iface('PerformanceMeasure', G.PerformanceEntry.prototype);
  iface('DOMTokenList');
  iface('NamedNodeMap');
  iface('Attr', G.Node && Node.prototype);
  iface('ValidityState');
  iface('DataTransfer');
  iface('FileList');
  iface('TreeWalker');
  iface('NodeIterator');
  iface('StaticRange');
  iface('ScreenOrientation');
  if (G.SVGElement && G.SVGElement.prototype) {
    var SG = iface('SVGGraphicsElement', SVGElement.prototype);
    iface('SVGSVGElement', SG.prototype);
  }

  // Storage: the methods move to Storage.prototype, so consent managers
  // that wrap `Storage.prototype.setItem` intercept every write, and
  // `localStorage instanceof Storage` holds.
  var ST = iface('Storage');
  var backing = new WeakMap();
  ['getItem', 'setItem', 'removeItem', 'clear', 'key'].forEach(function (m) {
    ST.prototype[m] = function () {
      var b = backing.get(this);
      if (!b) throw new TypeError('Illegal invocation');
      return b[m].apply(this, arguments);
    };
  });
  Object.defineProperty(ST.prototype, 'length', {
    get: function () { var b = backing.get(this); return b ? b.length() : 0; }, configurable: true, enumerable: true
  });
  ['localStorage', 'sessionStorage'].forEach(function (name) {
    var s;
    try { s = G[name]; } catch (e) { return; }
    if (!s || typeof s !== 'object' || backing.has(s)) return;
    var own = {};
    ['getItem', 'setItem', 'removeItem', 'clear', 'key'].forEach(function (m) {
      if (typeof s[m] === 'function') own[m] = s[m];
    });
    if (!own.getItem) return;
    var lengthDesc = Object.getOwnPropertyDescriptor(s, 'length');
    own.length = function () {
      if (lengthDesc && lengthDesc.get) return lengthDesc.get.call(s);
      return typeof s.length === 'number' ? s.length : 0;
    };
    backing.set(s, own);
    try {
      ['getItem', 'setItem', 'removeItem', 'clear', 'key'].forEach(function (m) { delete s[m]; });
      Object.setPrototypeOf(s, ST.prototype);
      if (lengthDesc && lengthDesc.configurable) delete s.length;
    } catch (e) {}
  });

  if (typeof G.AggregateError !== 'function') {
    var AE = function AggregateError(errors, message) {
      if (!(this instanceof AE)) return new AE(errors, message);
      var e = new Error(message === undefined ? '' : message);
      Object.setPrototypeOf(e, AE.prototype);
      Object.defineProperty(e, 'errors', { value: Array.from(errors || []), writable: true, configurable: true });
      return e;
    };
    AE.prototype = Object.create(Error.prototype, {
      constructor: { value: AE, writable: true, configurable: true },
      name: { value: 'AggregateError', writable: true, configurable: true },
      message: { value: '', writable: true, configurable: true }
    });
    Object.defineProperty(G, 'AggregateError', { value: AE, writable: true, configurable: true });
  }
})();

// ---- Forms, tables and other element interfaces -----------------------------
// IDL members of the HTML spec the native wrappers lack, on the interface
// prototypes: control types, select/option state, form ownership and
// `elements`, labels, constraint validation, table and row APIs, relList.
(function () {
  'use strict';
  var G = globalThis;
  function P(name) { return G[name] && G[name].prototype; }
  function acc(proto, name, get, set) {
    if (!proto || Object.prototype.hasOwnProperty.call(proto, name)) return;
    Object.defineProperty(proto, name, { get: get, set: set, configurable: true, enumerable: true });
  }
  function method(proto, name, fn) {
    if (!proto || Object.prototype.hasOwnProperty.call(proto, name)) return;
    Object.defineProperty(proto, name, { value: fn, writable: true, configurable: true });
  }
  function reflect(proto, prop, attr) {
    acc(proto, prop, function () { var v = this.getAttribute(attr); return v === null ? '' : v; },
      function (v) { this.setAttribute(attr, String(v)); });
  }
  function collection(items, iface) {
    var C = G[iface] || G.HTMLCollection;
    var list = Array.prototype.slice.call(items);
    if (C && C.prototype) Object.setPrototypeOf(list, C.prototype);
    return list;
  }
  var INPUT_TYPES = ['hidden', 'text', 'search', 'tel', 'url', 'email', 'password', 'date', 'month', 'week', 'time',
    'datetime-local', 'number', 'range', 'color', 'checkbox', 'radio', 'file', 'submit', 'image', 'reset', 'button'];
  var LISTED = 'button,fieldset,input,object,output,select,textarea';
  var LABELABLE = { button: 1, input: 1, meter: 1, output: 1, progress: 1, select: 1, textarea: 1 };

  var IN = P('HTMLInputElement'), SE = P('HTMLSelectElement'), OP = P('HTMLOptionElement'), TA = P('HTMLTextAreaElement'),
    BU = P('HTMLButtonElement'), FO = P('HTMLFormElement'), LA = P('HTMLLabelElement'), FS = P('HTMLFieldSetElement'),
    OU = P('HTMLOutputElement'), OB = P('HTMLObjectElement');

  acc(IN, 'type', function () {
    var t = (this.getAttribute('type') || '').toLowerCase();
    return INPUT_TYPES.indexOf(t) >= 0 ? t : 'text';
  }, function (v) { this.setAttribute('type', String(v)); });

  // Form owner: the `form` attribute's form, else the nearest ancestor form.
  function formOwner() {
    var id = this.getAttribute && this.getAttribute('form');
    if (id !== null && id !== undefined) {
      var f = this.ownerDocument && this.ownerDocument.getElementById(id);
      return f && f.tagName === 'FORM' ? f : null;
    }
    var p = this.parentElement;
    while (p && p.tagName !== 'FORM') p = p.parentElement;
    return p || null;
  }
  [IN, SE, TA, BU, FS, OU, OB].forEach(function (p) { acc(p, 'form', formOwner); });
  acc(OP, 'form', function () { var s = this.closest && this.closest('select'); return s ? s.form : null; });
  acc(P('HTMLLegendElement'), 'form', function () { var f = this.parentElement; return f && f.tagName === 'FIELDSET' ? f.form : null; });

  function labelsOf() {
    var out = [], id = this.id;
    var doc = this.ownerDocument || document;
    var all = doc.getElementsByTagName('label');
    for (var i = 0; i < all.length; i++) if (all[i].control === this) out.push(all[i]);
    return collection(out, 'NodeList');
  }
  [IN, SE, TA, BU, OU, P('HTMLMeterElement'), P('HTMLProgressElement')].forEach(function (p) { acc(p, 'labels', labelsOf); });
  acc(LA, 'control', function () {
    var f = this.getAttribute('for');
    if (f !== null) {
      var el = (this.ownerDocument || document).getElementById(f);
      return el && LABELABLE[el.tagName.toLowerCase()] && !(el.tagName === 'INPUT' && el.type === 'hidden') ? el : null;
    }
    var found = this.querySelector('button,input:not([type=hidden]),meter,output,progress,select,textarea');
    return found || null;
  });
  acc(LA, 'form', function () { var c = this.control; return c ? c.form : null; });

  // <select> and <option>.
  function options(sel) {
    var out = [];
    for (var c = sel.firstElementChild; c; c = c.nextElementSibling) {
      if (c.tagName === 'OPTION') out.push(c);
      else if (c.tagName === 'OPTGROUP') for (var g = c.firstElementChild; g; g = g.nextElementSibling) if (g.tagName === 'OPTION') out.push(g);
    }
    return out;
  }
  function ownerSelect(opt) {
    var p = opt.parentElement;
    if (p && p.tagName === 'OPTGROUP') p = p.parentElement;
    return p && p.tagName === 'SELECT' ? p : null;
  }
  function selectedIndexOf(sel) {
    var opts = options(sel);
    for (var i = 0; i < opts.length; i++) if (opts[i].hasAttribute('selected')) return i;
    return sel.multiple || !opts.length ? -1 : 0;
  }
  acc(SE, 'options', function () {
    var list = collection(options(this), 'HTMLOptionsCollection');
    var sel = this;
    Object.defineProperty(list, 'selectedIndex', { get: function () { return sel.selectedIndex; }, set: function (v) { sel.selectedIndex = v; } });
    list.add = function (o, b) { sel.add(o, b); };
    list.remove = function (i) { var o = options(sel)[i]; if (o) o.remove(); };
    return list;
  });
  acc(SE, 'length', function () { return options(this).length; }, function (n) {
    var opts = options(this);
    for (var i = opts.length - 1; i >= n; i--) opts[i].remove();
    for (var j = opts.length; j < n; j++) this.appendChild(document.createElement('option'));
  });
  acc(SE, 'type', function () { return this.multiple ? 'select-multiple' : 'select-one'; });
  acc(SE, 'multiple', function () { return this.hasAttribute('multiple'); }, function (v) { if (v) this.setAttribute('multiple', ''); else this.removeAttribute('multiple'); });
  acc(SE, 'selectedIndex', function () { return selectedIndexOf(this); }, function (v) {
    var opts = options(this);
    v = Number(v);
    for (var i = 0; i < opts.length; i++) {
      if (i === v) opts[i].setAttribute('selected', ''); else opts[i].removeAttribute('selected');
    }
  });
  acc(SE, 'selectedOptions', function () {
    var sel = this, idx = selectedIndexOf(this);
    var opts = options(this).filter(function (o, i) { return sel.multiple ? o.hasAttribute('selected') : i === idx; });
    return collection(opts, 'HTMLCollection');
  });
  method(SE, 'item', function (i) { return options(this)[i] || null; });
  method(SE, 'namedItem', function (n) { return this.options.namedItem(n); });
  method(SE, 'add', function (el, before) {
    if (typeof before === 'number') before = options(this)[before] || null;
    if (before && before.parentNode) before.parentNode.insertBefore(el, before);
    else this.appendChild(el);
  });
  acc(OP, 'selected', function () {
    var sel = ownerSelect(this);
    if (!sel) return this.hasAttribute('selected');
    return sel.multiple ? this.hasAttribute('selected') : options(sel)[selectedIndexOf(sel)] === this;
  }, function (v) {
    var sel = ownerSelect(this);
    if (v && sel && !sel.multiple) options(sel).forEach(function (o) { o.removeAttribute('selected'); });
    if (v) this.setAttribute('selected', ''); else this.removeAttribute('selected');
  });
  acc(OP, 'defaultSelected', function () { return this.hasAttribute('selected'); }, function (v) { if (v) this.setAttribute('selected', ''); else this.removeAttribute('selected'); });
  acc(OP, 'text', function () { return String(this.textContent).replace(/[\t\n\f\r ]+/g, ' ').trim(); }, function (v) { this.textContent = v; });
  acc(OP, 'label', function () { var l = this.getAttribute('label'); return l !== null ? l : this.text; }, function (v) { this.setAttribute('label', v); });
  acc(OP, 'index', function () { var sel = ownerSelect(this); return sel ? options(sel).indexOf(this) : 0; });
  if (G.HTMLOptionElement && typeof G.Option !== 'function') {
    G.Option = function Option(text, value, defaultSelected, selected) {
      var o = document.createElement('option');
      if (text !== undefined) o.text = String(text);
      if (value !== undefined) o.value = String(value);
      if (defaultSelected) o.setAttribute('selected', '');
      return o;
    };
    G.Option.prototype = OP;
  }

  // <form>.
  acc(FO, 'elements', function () {
    var form = this, doc = this.ownerDocument || document;
    var els = Array.prototype.filter.call(doc.querySelectorAll(LISTED), function (el) {
      return el.form === form && !(el.tagName === 'INPUT' && el.type === 'image');
    });
    var list = collection(els, 'HTMLFormControlsCollection');
    els.forEach(function (el) {
      [el.id, el.getAttribute('name')].forEach(function (k) {
        if (k && !(k in list)) Object.defineProperty(list, k, { value: el, configurable: true });
      });
    });
    return list;
  });
  acc(FO, 'length', function () { return this.elements.length; });
  acc(FS, 'elements', function () {
    return collection(this.querySelectorAll(LISTED), 'HTMLCollection');
  });
  acc(FS, 'type', function () { return 'fieldset'; });
  acc(OU, 'type', function () { return 'output'; });
  reflect(OU, 'name', 'name');
  acc(OU, 'htmlFor', function () { return this.getAttribute('for') || ''; });
  acc(OU, 'value', function () { return this.textContent; }, function (v) { this.textContent = v; });
  acc(TA, 'textLength', function () { return String(this.value).length; });
  acc(TA, 'type', function () { return 'textarea'; });
  reflect(P('HTMLScriptElement'), 'type', 'type');
  reflect(P('HTMLStyleElement'), 'type', 'type');
  reflect(P('HTMLLinkElement'), 'sizes', 'sizes');
  reflect(P('HTMLDetailsElement'), 'name', 'name');
  reflect(P('HTMLHtmlElement'), 'version', 'version');
  ['text', 'link', 'vLink', 'aLink', 'bgColor', 'background'].forEach(function (k) {
    reflect(P('HTMLBodyElement'), k, k.toLowerCase());
  });
  acc(P('HTMLProgressElement'), 'position', function () {
    return this.hasAttribute('value') ? Math.min(1, Number(this.getAttribute('value')) / (Number(this.getAttribute('max')) || 1)) : -1;
  });
  var dialogReturn = new WeakMap();
  acc(P('HTMLDialogElement'), 'returnValue', function () { return dialogReturn.get(this) || ''; }, function (v) { dialogReturn.set(this, String(v)); });

  // Token lists for rel and sandbox: what `relList.supports('modulepreload')`
  // feature tests (Vite's preload polyfill) ask.
  var REL = ['alternate', 'dns-prefetch', 'icon', 'manifest', 'modulepreload', 'next', 'pingback', 'preconnect',
    'prefetch', 'preload', 'search', 'stylesheet', 'canonical', 'author', 'license', 'prev', 'nofollow', 'noopener',
    'noreferrer', 'opener', 'help', 'bookmark', 'external', 'tag', 'expect', 'compression-dictionary'];
  var SANDBOX = ['allow-downloads', 'allow-forms', 'allow-modals', 'allow-orientation-lock', 'allow-pointer-lock',
    'allow-popups', 'allow-popups-to-escape-sandbox', 'allow-presentation', 'allow-same-origin', 'allow-scripts',
    'allow-top-navigation', 'allow-top-navigation-by-user-activation', 'allow-storage-access-by-user-activation'];
  function tokenList(el, attr, supported) {
    function get() { return String(el.getAttribute(attr) || '').split(/[\t\n\f\r ]+/).filter(Boolean); }
    function put(t) { el.setAttribute(attr, t.join(' ')); }
    var list = {
      get length() { return get().length; },
      get value() { return el.getAttribute(attr) || ''; },
      set value(v) { el.setAttribute(attr, v); },
      item: function (i) { var t = get(); return i < t.length ? t[i] : null; },
      contains: function (t) { return get().indexOf(String(t)) >= 0; },
      add: function () { var t = get(); for (var i = 0; i < arguments.length; i++) if (t.indexOf(arguments[i]) < 0) t.push(String(arguments[i])); put(t); },
      remove: function () { var a = arguments; put(get().filter(function (x) { return Array.prototype.indexOf.call(a, x) < 0; })); },
      toggle: function (t, force) { var has = this.contains(t); if (has && force !== true) { this.remove(t); return false; } if (!has && force !== false) { this.add(t); return true; } return has; },
      replace: function (a, b) { var t = get(), i = t.indexOf(a); if (i < 0) return false; t[i] = b; put(t); return true; },
      supports: function (t) { return supported.indexOf(String(t).toLowerCase()) >= 0; },
      forEach: function (f, self) { get().forEach(f, self); },
      toString: function () { return this.value; }
    };
    list[Symbol.iterator] = function () { return get()[Symbol.iterator](); };
    if (G.DOMTokenList) Object.setPrototypeOf(list, Object.assign(Object.create(G.DOMTokenList.prototype), {}));
    return list;
  }
  [P('HTMLLinkElement'), P('HTMLAnchorElement'), P('HTMLAreaElement'), P('HTMLFormElement')].forEach(function (p) {
    acc(p, 'relList', function () { return tokenList(this, 'rel', REL); });
  });
  acc(P('HTMLIFrameElement'), 'sandbox', function () { return tokenList(this, 'sandbox', SANDBOX); });

  // Images report their rendered size, else the attribute or natural size.
  var IMG = P('HTMLImageElement');
  ['width', 'height'].forEach(function (k) {
    acc(IMG, k, function () {
      var r = this.isConnected ? this.getBoundingClientRect() : null;
      if (r && r[k] > 0) return Math.round(r[k]);
      var a = parseInt(this.getAttribute(k), 10);
      if (a >= 0) return a;
      return k === 'width' ? this.naturalWidth || 0 : this.naturalHeight || 0;
    }, function (v) { this.setAttribute(k, String(v >>> 0)); });
  });

  // Media elements: no playback, so no buffered or played time ranges.
  function TimeRanges() {}
  TimeRanges.prototype = { length: 0, start: function () { throw domErr('IndexSizeError'); }, end: function () { throw domErr('IndexSizeError'); } };
  function domErr(n) { try { return new DOMException('Index out of range', n); } catch (e) { return new Error(n); } }
  var ME = P('HTMLMediaElement'), VI = P('HTMLVideoElement');
  [ME, VI].forEach(function (p) {
    acc(p, 'buffered', function () { return new TimeRanges(); });
    acc(p, 'played', function () { return new TimeRanges(); });
    acc(p, 'seekable', function () { return new TimeRanges(); });
    acc(p, 'textTracks', function () {
      var l = []; l.addEventListener = l.removeEventListener = function () {}; l.getTrackById = function () { return null; };
      return l;
    });
  });
  acc(VI, 'videoWidth', function () { return 0; });
  acc(VI, 'videoHeight', function () { return 0; });
  acc(VI, 'poster', function () { var v = this.getAttribute('poster'); return v ? new URL(v, document.baseURI).href : ''; }, function (v) { this.setAttribute('poster', v); });
  acc(VI, 'playsInline', function () { return this.hasAttribute('playsinline'); }, function (v) { if (v) this.setAttribute('playsinline', ''); else this.removeAttribute('playsinline'); });

  // Tables.
  var TB = P('HTMLTableElement'), TS = P('HTMLTableSectionElement'), TR = P('HTMLTableRowElement'), TC = P('HTMLTableCellElement');
  function kids(el, tag) {
    var out = [];
    for (var c = el.firstElementChild; c; c = c.nextElementSibling) if (c.tagName === tag) out.push(c);
    return out;
  }
  function tableRows(t) {
    var head = kids(t, 'THEAD'), foot = kids(t, 'TFOOT'), rows = [];
    head.slice(0, 1).forEach(function (s) { rows = rows.concat(kids(s, 'TR')); });
    for (var c = t.firstElementChild; c; c = c.nextElementSibling) {
      if (c.tagName === 'TR') rows.push(c);
      else if (c.tagName === 'TBODY') rows = rows.concat(kids(c, 'TR'));
    }
    foot.slice(0, 1).forEach(function (s) { rows = rows.concat(kids(s, 'TR')); });
    return rows;
  }
  acc(TB, 'rows', function () { return collection(tableRows(this), 'HTMLCollection'); });
  acc(TB, 'tBodies', function () { return collection(kids(this, 'TBODY'), 'HTMLCollection'); });
  acc(TB, 'tHead', function () { return kids(this, 'THEAD')[0] || null; });
  acc(TB, 'tFoot', function () { return kids(this, 'TFOOT')[0] || null; });
  acc(TB, 'caption', function () { return kids(this, 'CAPTION')[0] || null; });
  method(TB, 'createTBody', function () { var b = document.createElement('tbody'); var last = kids(this, 'TBODY').pop(); this.insertBefore(b, last ? last.nextSibling : null); return b; });
  method(TB, 'createTHead', function () { var h = this.tHead; if (h) return h; h = document.createElement('thead'); this.insertBefore(h, this.firstElementChild); return h; });
  method(TB, 'createTFoot', function () { var f = this.tFoot; if (f) return f; f = document.createElement('tfoot'); this.appendChild(f); return f; });
  method(TB, 'createCaption', function () { var c = this.caption; if (c) return c; c = document.createElement('caption'); this.insertBefore(c, this.firstChild); return c; });
  method(TB, 'deleteCaption', function () { var c = this.caption; if (c) c.remove(); });
  method(TB, 'deleteTHead', function () { var c = this.tHead; if (c) c.remove(); });
  method(TB, 'deleteTFoot', function () { var c = this.tFoot; if (c) c.remove(); });
  function insertRowInto(container, rows, index, appendTo) {
    var tr = document.createElement('tr');
    if (index === undefined || index === -1 || index === rows.length) appendTo.appendChild(tr);
    else if (index < -1 || index > rows.length) throw domErr('IndexSizeError');
    else rows[index].parentNode.insertBefore(tr, rows[index]);
    return tr;
  }
  method(TB, 'insertRow', function (i) {
    var rows = tableRows(this);
    var body = kids(this, 'TBODY').pop();
    if (!body && !rows.length) { body = document.createElement('tbody'); this.appendChild(body); }
    return insertRowInto(this, rows, i, body || rows[rows.length - 1].parentNode);
  });
  method(TB, 'deleteRow', function (i) { var rows = tableRows(this); var r = rows[i === -1 ? rows.length - 1 : i]; if (r) r.remove(); });
  acc(TS, 'rows', function () { return collection(kids(this, 'TR'), 'HTMLCollection'); });
  method(TS, 'insertRow', function (i) { return insertRowInto(this, kids(this, 'TR'), i, this); });
  method(TS, 'deleteRow', function (i) { var rows = kids(this, 'TR'); var r = rows[i === -1 ? rows.length - 1 : i]; if (r) r.remove(); });
  function cells(tr) { return Array.prototype.filter.call(tr.children, function (c) { return c.tagName === 'TD' || c.tagName === 'TH'; }); }
  acc(TR, 'cells', function () { return collection(cells(this), 'HTMLCollection'); });
  acc(TR, 'rowIndex', function () {
    var t = this.closest && this.closest('table');
    return t ? tableRows(t).indexOf(this) : -1;
  });
  acc(TR, 'sectionRowIndex', function () { var p = this.parentElement; return p ? kids(p, 'TR').indexOf(this) : -1; });
  method(TR, 'insertCell', function (i) {
    var td = document.createElement('td'), c = cells(this);
    if (i === undefined || i === -1 || i === c.length) this.appendChild(td);
    else if (i < -1 || i > c.length) throw domErr('IndexSizeError');
    else this.insertBefore(td, c[i]);
    return td;
  });
  method(TR, 'deleteCell', function (i) { var c = cells(this); var x = c[i === -1 ? c.length - 1 : i]; if (x) x.remove(); });
  acc(TC, 'cellIndex', function () { var p = this.parentElement; return p && p.tagName === 'TR' ? cells(p).indexOf(this) : -1; });

  // Constraint validation.
  var custom = new WeakMap();
  var EMAIL = /^[a-zA-Z0-9.!#$%&'*+\/=?^_`{|}~-]+@[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)*$/;
  function barred(el) {
    if (el.disabled || el.hasAttribute('readonly') && el.tagName !== 'SELECT') return true;
    if (el.tagName === 'INPUT' && /^(hidden|reset|button|submit|image)$/.test(el.type)) return el.type !== 'submit' && el.type !== 'image' ? true : true;
    if (el.tagName === 'BUTTON' && el.type !== 'submit') return true;
    return !!(el.closest && el.closest('datalist'));
  }
  function validity(el) {
    var v = { valueMissing: false, typeMismatch: false, patternMismatch: false, tooLong: false, tooShort: false,
      rangeUnderflow: false, rangeOverflow: false, stepMismatch: false, badInput: false, customError: !!custom.get(el), valid: true };
    if (!barred(el)) {
      var value = el.tagName === 'SELECT' ? el.value : String(el.value == null ? '' : el.value);
      var type = el.tagName === 'INPUT' ? el.type : '';
      if (el.hasAttribute('required')) {
        if (type === 'checkbox') v.valueMissing = !el.checked;
        else if (type === 'radio') {
          var name = el.name, group = name && el.form ? el.form.querySelectorAll('input[type=radio]') : [el];
          v.valueMissing = !Array.prototype.some.call(group, function (r) { return (r === el || r.name === name) && r.checked; });
        } else v.valueMissing = value === '';
      }
      if (value !== '' && el.tagName !== 'SELECT') {
        if (type === 'email') v.typeMismatch = !(el.multiple ? value.split(',') : [value]).every(function (x) { return EMAIL.test(x.trim()); });
        if (type === 'url') { try { new URL(value); } catch (e) { v.typeMismatch = true; } }
        var pattern = el.getAttribute('pattern');
        if (pattern !== null && /^(text|search|tel|url|email|password)$/.test(type)) {
          try { v.patternMismatch = !new RegExp('^(?:' + pattern + ')$', 'v').test(value); }
          catch (e) { try { v.patternMismatch = !new RegExp('^(?:' + pattern + ')$').test(value); } catch (e2) {} }
        }
        var max = parseInt(el.getAttribute('maxlength'), 10), min = parseInt(el.getAttribute('minlength'), 10);
        if (max >= 0 && value.length > max) v.tooLong = true;
        if (min >= 0 && value.length < min) v.tooShort = true;
        if (type === 'number' || type === 'range') {
          var n = Number(value);
          if (isNaN(n)) v.badInput = true;
          else {
            if (el.hasAttribute('min') && n < Number(el.getAttribute('min'))) v.rangeUnderflow = true;
            if (el.hasAttribute('max') && n > Number(el.getAttribute('max'))) v.rangeOverflow = true;
          }
        }
      }
    }
    for (var k in v) if (k !== 'valid' && v[k]) v.valid = false;
    if (G.ValidityState) Object.setPrototypeOf(v, ValidityState.prototype);
    return v;
  }
  function message(el, v) {
    if (custom.get(el)) return custom.get(el);
    if (v.valueMissing) return el.type === 'checkbox' ? 'Please check this box if you want to proceed.' : el.tagName === 'SELECT' ? 'Please select an item in the list.' : 'Please fill out this field.';
    if (v.typeMismatch) return el.type === 'email' ? "Please include an '@' in the email address." : 'Please enter a URL.';
    if (v.patternMismatch) return 'Please match the requested format.';
    if (v.tooLong || v.tooShort) return 'Please lengthen or shorten this text.';
    if (v.rangeUnderflow) return 'Value must be greater than or equal to ' + el.getAttribute('min') + '.';
    if (v.rangeOverflow) return 'Value must be less than or equal to ' + el.getAttribute('max') + '.';
    if (v.badInput) return 'Please enter a number.';
    return '';
  }
  function check(el) {
    if (validity(el).valid) return true;
    var ev;
    try { ev = new Event('invalid', { cancelable: true }); } catch (e) { ev = document.createEvent('Event'); ev.initEvent('invalid', false, true); }
    el.dispatchEvent(ev);
    return false;
  }
  [IN, SE, TA, BU, OU, FS, OB].forEach(function (p) {
    acc(p, 'validity', function () { return validity(this); });
    acc(p, 'willValidate', function () { return !barred(this) && this.tagName !== 'FIELDSET' && this.tagName !== 'OUTPUT' && this.tagName !== 'OBJECT'; });
    acc(p, 'validationMessage', function () { return barred(this) ? '' : message(this, validity(this)); });
    method(p, 'checkValidity', function () { return check(this); });
    method(p, 'reportValidity', function () { return check(this); });
    method(p, 'setCustomValidity', function (m) { custom.set(this, String(m)); });
  });
  method(FO, 'checkValidity', function () {
    var ok = true;
    Array.prototype.forEach.call(this.elements, function (el) { if (el.checkValidity && !el.checkValidity()) ok = false; });
    return ok;
  });
  method(FO, 'reportValidity', function () { return this.checkValidity(); });
  method(FO, 'requestSubmit', function (submitter) {
    if (!this.hasAttribute('novalidate') && !(submitter && submitter.hasAttribute && submitter.hasAttribute('formnovalidate')) && !this.checkValidity()) return;
    var ev;
    try { ev = new Event('submit', { bubbles: true, cancelable: true }); } catch (e) { ev = document.createEvent('Event'); ev.initEvent('submit', true, true); }
    try { Object.defineProperty(ev, 'submitter', { value: submitter || null }); } catch (e) {}
    if (this.dispatchEvent(ev) && typeof this.submit === 'function') this.submit();
  });
  acc(IN, 'valueAsNumber', function () {
    var t = this.type, v = this.value;
    if (t === 'number' || t === 'range') return v === '' ? NaN : Number(v);
    if (t === 'date' || t === 'datetime-local' || t === 'month' || t === 'week' || t === 'time') { var d = Date.parse(t === 'time' ? '1970-01-01T' + v + 'Z' : v); return isNaN(d) ? NaN : d; }
    return NaN;
  }, function (n) { this.value = isNaN(n) ? '' : String(n); });
  var indeterminate = new WeakMap();
  acc(IN, 'indeterminate', function () { return !!indeterminate.get(this); }, function (v) { indeterminate.set(this, !!v); });
  acc(IN, 'files', function () {
    if (this.type !== 'file') return null;
    var l = []; l.item = function (i) { return this[i] || null; };
    if (G.FileList) Object.setPrototypeOf(l, Object.assign(Object.create(FileList.prototype), { item: l.item, length: 0 }));
    return l;
  });
  acc(BU, 'labels', labelsOf);
})();

// ---- DOMStringMap ---------------------------------------------------------
// `element.dataset` is live: reads, writes, `delete`, `in` and Object.keys
// all go to the element's data-* attributes.
(function () {
  'use strict';
  var G = globalThis;
  if (typeof Proxy !== 'function') return;
  var DSM = G.DOMStringMap;
  if (typeof DSM !== 'function') {
    DSM = function DOMStringMap() { throw new TypeError('Illegal constructor'); };
    Object.defineProperty(G, 'DOMStringMap', { value: DSM, writable: true, configurable: true });
  }
  function attrName(key) {
    return 'data-' + key.replace(/[A-Z]/g, function (c) { return '-' + c.toLowerCase(); });
  }
  function propName(attr) {
    return attr.slice(5).replace(/-([a-z])/g, function (_, c) { return c.toUpperCase(); });
  }
  function keys(el) {
    var out = [], attrs = el.attributes;
    for (var i = 0; i < attrs.length; i++) {
      var n = attrs[i].name;
      if (n.slice(0, 5) === 'data-' && !/-[A-Z]/.test(n)) out.push(propName(n));
    }
    return out;
  }
  var cache = new WeakMap();
  Object.defineProperty(G, '__veyraDataset', {
    value: function (el) {
      var map = cache.get(el);
      if (map) return map;
      var base = Object.create(DSM.prototype);
      map = new Proxy(base, {
        get: function (t, k) {
          if (typeof k === 'string' && el.hasAttribute(attrName(k))) return el.getAttribute(attrName(k));
          return t[k];
        },
        set: function (t, k, v) {
          if (typeof k !== 'string') { t[k] = v; return true; }
          if (/-[a-z]/.test(k)) throw new DOMException("'" + k + "' is not a valid property name.", 'SyntaxError');
          el.setAttribute(attrName(k), String(v));
          return true;
        },
        has: function (t, k) { return typeof k === 'string' && el.hasAttribute(attrName(k)) || k in t; },
        deleteProperty: function (t, k) { if (typeof k === 'string') el.removeAttribute(attrName(k)); return true; },
        ownKeys: function () { return keys(el); },
        getOwnPropertyDescriptor: function (t, k) {
          if (typeof k !== 'string' || !el.hasAttribute(attrName(k))) return undefined;
          return { value: el.getAttribute(attrName(k)), writable: true, enumerable: true, configurable: true };
        }
      });
      cache.set(el, map);
      return map;
    }
  });
})();

// ---- RegExp protocol methods -----------------------------------------------
// `re[Symbol.match]` etc. exist on every RegExp: IsRegExp checks
// (`regex[Symbol.match] !== undefined`) and code calling the protocol
// directly rely on them.
//
// The shim calls the String method of the same name, and the String method
// hands the call to `pattern[Symbol.*]`. When a library replaces
// `String.prototype.replace` or `split` after this file runs (core-js does on
// bbc.com and theguardian.com), that hand-off used to route straight back into
// the shim and the page died on a 400-frame recursion. The two sides now know
// each other through a WeakMap and a WeakSet: hidden from `Object.keys`,
// `for...in`, `getOwnPropertyNames`, `toString` and `JSON.stringify`, and
// garbage collected with the functions themselves.
(function () {
  'use strict';
  var SP = String.prototype, RP = RegExp.prototype;
  var wrapperNatives = new WeakMap(); // our String wrapper -> the native it wraps
  var protocolShims = new WeakSet();  // our RegExp Symbol.* shims
  if (!globalThis.__VEYRA_STUB_REWRAP) {
    ['match', 'matchAll', 'replace', 'search', 'split'].forEach(function (name) {
      var key = Symbol[name];
      if (!key || typeof RP[key] === 'function') return;
      var nativeString = SP[name];
      var shim = { [name] (string, extra) {
        // Only our own wrapper is safe to call back: it hands a real RegExp to
        // the native method. A library's replacement would re-enter this shim,
        // so anything that is not ours goes to the native captured here.
        var m = wrapperNatives.get(SP[name]) || nativeString;
        if (typeof m !== 'function') m = nativeString;
        return m.call(String(string), this, extra);
      } }[name];
      // Chromium's shim is `[Symbol.match]` with one parameter; a computed
      // method has no name of its own, so give it both, as an own property.
      Object.defineProperty(shim, 'name', { value: '[Symbol.' + name + ']', configurable: true });
      Object.defineProperty(shim, 'length', { value: name === 'replace' ? 2 : 1, configurable: true });
      protocolShims.add(shim);
      Object.defineProperty(RP, key, {
        value: shim, writable: true, configurable: true, enumerable: false
      });
    });
  }
  if (!globalThis.__VEYRA_STUB_STRWRAP) {
    // String methods hand off to the pattern's own Symbol.* method when it has
    // one (custom matchers, polyfilled RegExp subclasses); plain RegExps keep
    // the native fast path.
    [['match', 'match'], ['matchAll', 'matchAll'], ['replace', 'replace'], ['replaceAll', 'replace'],
     ['search', 'search'], ['split', 'split']].forEach(function (pair) {
      var name = pair[0], key = Symbol[pair[1]], native = SP[name];
      if (!key || typeof native !== 'function') return;
      var wrapped = { [name] (pattern, extra) {
        if (pattern !== null && pattern !== undefined && (typeof pattern === 'object' || typeof pattern === 'function')) {
          var fn = pattern[key];
          // A protocol shim of ours is the native path, and a shim left behind
          // after a library replaced `RegExp.prototype[key]` must not be called
          // back into this wrapper: that pair is an endless loop.
          if (typeof fn === 'function' && fn !== RP[key] && !protocolShims.has(fn)) {
            return arguments.length > 1 ? fn.call(pattern, this, extra) : fn.call(pattern, this);
          }
        }
        return arguments.length > 1 ? native.call(this, pattern, extra) : native.call(this, pattern);
      } }[name];
      // Same for the String wrapper: its name is the method's name and its
      // length is the native's (match/search 1, replace/replaceAll/split 2).
      Object.defineProperty(wrapped, 'name', { value: name, configurable: true });
      Object.defineProperty(wrapped, 'length', { value: native.length, configurable: true });
      wrapperNatives.set(wrapped, native);
      Object.defineProperty(SP, name, { value: wrapped, writable: true, configurable: true, enumerable: false });
    });
  }
})();

// console.group / table / time / count / assert / trace / dir: pages and
// libraries call these unguarded, so a missing one throws mid-script.
(function () {
  'use strict';
  var c = globalThis.console;
  if (!c) return;
  var log = typeof c.log === 'function' ? c.log : function () {};
  var timers = Object.create(null), counts = Object.create(null);
  var label = function (l) { return l === undefined ? 'default' : String(l); };
  var add = function (name, fn) {
    if (typeof c[name] !== 'function') Object.defineProperty(c, name, { value: fn, writable: true, configurable: true, enumerable: true });
  };
  add('group', function () { if (arguments.length) log.apply(c, arguments); });
  add('groupCollapsed', function () { if (arguments.length) log.apply(c, arguments); });
  add('groupEnd', function () {});
  add('table', function (data) { log.call(c, data); });
  add('dir', function (v) { log.call(c, v); });
  add('dirxml', function (v) { log.call(c, v); });
  add('trace', function () { log.apply(c, ['Trace:'].concat([].slice.call(arguments))); });
  add('assert', function (cond) { if (!cond) (c.error || log).apply(c, ['Assertion failed:'].concat([].slice.call(arguments, 1))); });
  add('count', function (l) { l = label(l); counts[l] = (counts[l] || 0) + 1; log.call(c, l + ': ' + counts[l]); });
  add('countReset', function (l) { counts[label(l)] = 0; });
  add('time', function (l) { timers[label(l)] = performance.now(); });
  add('timeLog', function (l) { l = label(l); if (l in timers) log.call(c, l + ': ' + (performance.now() - timers[l]) + ' ms'); });
  add('timeEnd', function (l) { l = label(l); if (l in timers) { log.call(c, l + ': ' + (performance.now() - timers[l]) + ' ms'); delete timers[l]; } });
  add('timeStamp', function () {});
  add('profile', function () {});
  add('profileEnd', function () {});
})();

// structuredClone per the HTML structured clone algorithm: Map, Set, RegExp,
// Date, boxed primitives, ArrayBuffer and typed arrays, Error, and cycles /
// shared references. Functions, symbols, promises and DOM nodes throw a
// DataCloneError.
(function () {
  'use strict';
  function fail(what) {
    var msg = what + ' could not be cloned.';
    if (typeof DOMException === 'function') {
      try { return new DOMException(msg, 'DataCloneError'); } catch (e) {}
    }
    var err = new TypeError(msg);
    err.name = 'DataCloneError';
    return err;
  }
  ['EvalError', 'URIError', 'AggregateError'].forEach(function (n) {
    if (typeof globalThis[n] === 'function') return;
    var C = { [n]: class extends Error {} }[n];
    if (n === 'AggregateError') {
      C = { [n]: class extends Error { constructor(errors, message) { super(message); this.errors = Array.from(errors || []); } } }[n];
    }
    Object.defineProperty(C.prototype, 'name', { value: n, writable: true, configurable: true, enumerable: false });
    Object.defineProperty(globalThis, n, { value: C, writable: true, configurable: true, enumerable: false });
  });
  var ERRORS = {};
  ['Error', 'EvalError', 'RangeError', 'ReferenceError', 'SyntaxError', 'TypeError', 'URIError'].forEach(function (n) {
    if (typeof globalThis[n] === 'function') ERRORS[n] = globalThis[n];
  });
  function clone(v, memo) {
    var t = typeof v;
    if (t === 'function') throw fail('function');
    if (t === 'symbol') throw fail('Symbol()');
    if (v === null || t !== 'object') return v;
    if (memo.has(v)) return memo.get(v);
    var out, i, k;
    if (Array.isArray(v)) {
      out = new Array(v.length);
      memo.set(v, out);
      for (i = 0; i < v.length; i++) if (i in v) out[i] = clone(v[i], memo);
      return out;
    }
    if (v instanceof Date) out = new Date(v.getTime());
    else if (v instanceof RegExp) out = new RegExp(v.source, v.flags);
    else if (v instanceof Boolean || v instanceof Number || v instanceof String) out = Object(v.valueOf());
    else if (typeof ArrayBuffer === 'function' && v instanceof ArrayBuffer) out = v.slice(0);
    else if (typeof ArrayBuffer === 'function' && ArrayBuffer.isView && ArrayBuffer.isView(v)) {
      var buf = clone(v.buffer, memo);
      out = v instanceof DataView ? new DataView(buf, v.byteOffset, v.byteLength)
        : new v.constructor(buf, v.byteOffset, v.length);
    } else if (v instanceof Map) {
      out = new Map();
      memo.set(v, out);
      v.forEach(function (val, key) { out.set(clone(key, memo), clone(val, memo)); });
      return out;
    } else if (v instanceof Set) {
      out = new Set();
      memo.set(v, out);
      v.forEach(function (val) { out.add(clone(val, memo)); });
      return out;
    } else if (v instanceof Error) {
      var Ctor = ERRORS[v.name] || Error;
      out = new Ctor(v.message);
      if ('cause' in v) out.cause = clone(v.cause, memo);
      if (typeof v.stack === 'string') out.stack = v.stack;
    } else if (typeof Blob === 'function' && v instanceof Blob) {
      var bytes = v._bytes || new Uint8Array(0);
      if (typeof File === 'function' && v instanceof File) {
        out = new File([bytes], v.name, { type: v.type, lastModified: v.lastModified });
      } else {
        out = new Blob([bytes], { type: v.type });
      }
    } else if (v && v._isImageBitmap && typeof G.__veyraImageBitmapData === 'function') {
      var parsed = G.__veyraImageBitmapData(v);
      if (!parsed) throw fail('ImageBitmap');
      out = G.__veyraImageBitmapCreate(parsed.width, parsed.height, parsed.bytes);
    } else if ((typeof Promise === 'function' && v instanceof Promise) ||
             (typeof WeakMap === 'function' && v instanceof WeakMap) ||
             (typeof WeakSet === 'function' && v instanceof WeakSet) ||
             (typeof Node === 'function' && v instanceof Node) ||
             (typeof Window === 'function' && v instanceof Window) || v === globalThis) {
      throw fail(Object.prototype.toString.call(v).slice(8, -1));
    } else {
      out = {};
      memo.set(v, out);
      var keys = Object.keys(v);
      for (i = 0; i < keys.length; i++) { k = keys[i]; out[k] = clone(v[k], memo); }
      return out;
    }
    memo.set(v, out);
    return out;
  }
  var impl = { structuredClone: function (value) {
    if (arguments.length === 0) throw new TypeError("Failed to execute 'structuredClone': 1 argument required, but only 0 present.");
    return clone(value, new Map());
  } }.structuredClone;
  // Assign the binding too: native globals live in the global environment,
  // which identifier lookups consult before window properties.
  structuredClone = impl;
  Object.defineProperty(globalThis, 'structuredClone', { value: impl, writable: true, configurable: true, enumerable: true });
})();

// ---- IndexedDB ------------------------------------------------------------
// Databases are held in this page's heap and mirrored to the browser profile
// through the host storage bindings, so they survive a reload. A host without
// a profile directory (short-lived probes) still gets the in-memory behaviour.
// Requests run from a timer, never synchronously during the call that made
// them.
(function () {
  var G = globalThis;
  var databases = Object.create(null);

  function idbOrigin() {
    return typeof location !== 'undefined' && location.origin ? location.origin : 'null';
  }
  function idbDbKey(name) { return idbOrigin() + '|' + name; }
  function idbSaveRec(rec) {
    if (!rec || !rec._key || typeof G.__veyraIdbSave !== 'function') return;
    try {
      G.__veyraIdbSave(rec._key, JSON.stringify(rec, function (k, v) {
        if (v instanceof Date) return { __idbDate: v.getTime() };
        if (v === undefined) return { __idbUndefined: true };
        return v;
      }));
    } catch (e) {}
  }
  function idbLoadRec(key) {
    if (typeof G.__veyraIdbLoad !== 'function') return null;
    var text = G.__veyraIdbLoad(key);
    if (!text) return null;
    try {
      var rec = JSON.parse(text, function (k, v) {
        if (v && typeof v === 'object') {
          if (v.__idbDate !== undefined) return new Date(v.__idbDate);
          if (v.__idbUndefined) return undefined;
        }
        return v;
      });
      rec._key = key;
      for (var name in rec.stores) {
        rec.stores[name]._key = key;
        if (!rec.stores[name].indexes) rec.stores[name].indexes = {};
      }
      return rec;
    } catch (e) { return null; }
  }

  function idbError(name, message) {
    var e;
    try { e = new DOMException(message, name); }
    catch (_) { e = new Error(message); e.name = name; }
    return e;
  }
  function idbFail(name, message) { throw idbError(name, message); }

  function idbRequest() {
    var r = { result: undefined, error: null, readyState: 'pending', source: null, transaction: null };
    r._listeners = [];
    r.addEventListener = function (type, fn) {
      if (typeof fn === 'function' || (fn && typeof fn.handleEvent === 'function')) {
        r._listeners.push({ type: String(type), fn: fn });
      }
    };
    r.removeEventListener = function (type, fn) {
      r._listeners = r._listeners.filter(function (l) { return !(l.type === type && l.fn === fn); });
    };
    return r;
  }
  function idbEmit(target, type, extra) {
    var event = extra || {};
    event.type = type;
    event.target = target;
    event.currentTarget = target;
    var handler = target['on' + type];
    if (typeof handler === 'function') {
      try { handler.call(target, event); }
      catch (e) { setTimeout(function () { throw e; }); }
    }
    (target._listeners || []).slice().forEach(function (l) {
      if (l.type !== type) return;
      try {
        if (typeof l.fn === 'function') l.fn.call(target, event);
        else l.fn.handleEvent(event);
      } catch (e) { setTimeout(function () { throw e; }); }
    });
  }

  function idbType(key) {
    if (typeof key === 'number') return 1;
    if (key instanceof Date) return 2;
    if (typeof key === 'string') return 3;
    if (Array.isArray(key)) return 4;
    return 0;
  }
  function idbCloneKey(key) {
    var t = idbType(key);
    if (t === 1 && isFinite(key)) return key;
    if (t === 2 && !isNaN(key.getTime())) return new Date(key.getTime());
    if (t === 3) return String(key);
    if (t === 4) return key.map(idbCloneKey);
    idbFail('DataError', 'The key is not a valid IndexedDB key.');
  }
  function idbCmpKeys(a, b) {
    var ta = idbType(a), tb = idbType(b);
    if (ta !== tb) return ta < tb ? -1 : 1;
    if (ta === 1) return a < b ? -1 : a > b ? 1 : 0;
    if (ta === 2) return idbCmpKeys(a.getTime(), b.getTime());
    if (ta === 3) return a < b ? -1 : a > b ? 1 : 0;
    var n = Math.min(a.length, b.length);
    for (var i = 0; i < n; i++) {
      var c = idbCmpKeys(a[i], b[i]);
      if (c) return c;
    }
    return a.length < b.length ? -1 : a.length > b.length ? 1 : 0;
  }
  function idbKeyAt(value, path) {
    if (!path) return value;
    var parts = String(path).split('.'), cur = value;
    for (var i = 0; i < parts.length; i++) {
      if (cur === null || cur === undefined || typeof cur !== 'object') return undefined;
      cur = cur[parts[i]];
    }
    return cur;
  }
  function idbSetKeyAt(value, path, key) {
    var parts = String(path).split('.'), cur = value;
    for (var i = 0; i < parts.length - 1; i++) {
      if (!cur[parts[i]] || typeof cur[parts[i]] !== 'object') cur[parts[i]] = {};
      cur = cur[parts[i]];
    }
    cur[parts[parts.length - 1]] = key;
  }

  function IDBKeyRange(lower, upper, lowerOpen, upperOpen) {
    this.lower = lower;
    this.upper = upper;
    this.lowerOpen = !!lowerOpen;
    this.upperOpen = !!upperOpen;
  }
  IDBKeyRange.prototype.includes = function (key) {
    key = idbCloneKey(key);
    if (this.lower !== undefined) {
      var lo = idbCmpKeys(key, this.lower);
      if (lo < 0 || (lo === 0 && this.lowerOpen)) return false;
    }
    if (this.upper !== undefined) {
      var hi = idbCmpKeys(key, this.upper);
      if (hi > 0 || (hi === 0 && this.upperOpen)) return false;
    }
    return true;
  };
  IDBKeyRange.only = function (value) {
    var key = idbCloneKey(value);
    var r = new IDBKeyRange(key, key, false, false);
    r._only = key;
    return r;
  };
  IDBKeyRange.lowerBound = function (lower, open) {
    return new IDBKeyRange(idbCloneKey(lower), undefined, !!open, true);
  };
  IDBKeyRange.upperBound = function (upper, open) {
    return new IDBKeyRange(undefined, idbCloneKey(upper), true, !!open);
  };
  IDBKeyRange.bound = function (lower, upper, lowerOpen, upperOpen) {
    lower = idbCloneKey(lower);
    upper = idbCloneKey(upper);
    var c = idbCmpKeys(lower, upper);
    if (c > 0 || (c === 0 && (lowerOpen || upperOpen))) {
      idbFail('DataError', 'The lower key is greater than the upper key.');
    }
    return new IDBKeyRange(lower, upper, lowerOpen, upperOpen);
  };
  function idbInRange(key, query) {
    if (query === undefined || query === null) return true;
    if (query instanceof IDBKeyRange) return query.includes(key);
    return idbCmpKeys(idbCloneKey(key), idbCloneKey(query)) === 0;
  }

  function idbNames(list) {
    var names = list.slice();
    return {
      length: names.length,
      contains: function (n) { return names.indexOf(String(n)) >= 0; },
      item: function (i) { return names[i] === undefined ? null : names[i]; },
    };
  }

  function idbMakeStore(tx, db, name) {
    var rec = db._rec.stores[name];
    if (!rec) idbFail('NotFoundError', 'No object store named ' + name + '.');
    var store = {
      name: name,
      keyPath: rec.keyPath,
      autoIncrement: rec.autoIncrement,
      transaction: tx,
      indexNames: idbNames(Object.keys(rec.indexes)),
    };
    function mutate(method, args) {
      if (tx.mode === 'readonly') idbFail('ReadOnlyError', 'The transaction is readonly.');
      return idbQueue(tx, store, function () {
        return idbStoreWrite(rec, method, args);
      });
    }
    store.add = function (value, key) { return mutate('add', [value, key]); };
    store.put = function (value, key) { return mutate('put', [value, key]); };
    store.get = function (key) {
      return idbQueue(tx, store, function () {
        if (!idbInRange(idbCloneKey(key), key)) return undefined;
        for (var i = 0; i < rec.records.length; i++) {
          if (idbCmpKeys(rec.records[i].key, idbCloneKey(key)) === 0) {
            return structuredClone(rec.records[i].value);
          }
        }
        return undefined;
      });
    };
    store.getAll = function (query, count) {
      return idbQueue(tx, store, function () {
        var rows = rec.records.filter(function (r) { return idbInRange(r.key, query); }).slice();
        rows.sort(function (a, b) { return idbCmpKeys(a.key, b.key); });
        if (count !== undefined) rows = rows.slice(0, Math.max(0, Number(count) || 0));
        return rows.map(function (r) { return structuredClone(r.value); });
      });
    };
    store.delete = function (key) {
      return mutate('delete', [key]);
    };
    store.clear = function () { return mutate('clear', []); };
    store.count = function (query) {
      return idbQueue(tx, store, function () {
        return rec.records.filter(function (r) { return idbInRange(r.key, query); }).length;
      });
    };
    store.createIndex = function (name, keyPath, options) {
      if (rec.indexes[name]) idbFail('ConstraintError', 'An index named ' + name + ' already exists.');
      rec.indexes[name] = {
        name: name,
        keyPath: keyPath,
        unique: !!(options && options.unique),
        multiEntry: !!(options && options.multiEntry),
      };
      store.indexNames = idbNames(Object.keys(rec.indexes));
      idbSaveRec(databases[rec._key]);
      return idbMakeIndex(tx, rec, name);
    };
    store.index = function (name) {
      if (!rec.indexes[name]) idbFail('NotFoundError', 'No index named ' + name + '.');
      return idbMakeIndex(tx, rec, name);
    };
    store.deleteIndex = function (name) {
      delete rec.indexes[name];
      store.indexNames = idbNames(Object.keys(rec.indexes));
      idbSaveRec(databases[rec._key]);
    };
    store.openCursor = function (query, direction) {
      return idbQueue(tx, store, function () {
        var rows = idbStoreRows(rec).map(function (r) {
          return { key: r.key, primaryKey: r.key, value: r.value };
        });
        return idbMakeCursor(tx, store, rows, query, direction, false);
      });
    };
    store.openKeyCursor = function (query, direction) {
      return idbQueue(tx, store, function () {
        var rows = idbStoreRows(rec).map(function (r) {
          return { key: r.key, primaryKey: r.key };
        });
        return idbMakeCursor(tx, store, rows, query, direction, true);
      });
    };
    store._rec = rec;
    return store;
  }

  function idbMakeIndex(tx, storeRec, name) {
    var rec = storeRec.indexes[name];
    function matching(query) {
      return storeRec.records.filter(function (row) {
        var key = idbKeyAt(row.value, rec.keyPath);
        return key !== undefined && idbInRange(key, query);
      }).sort(function (a, b) {
        var c = idbCmpKeys(idbKeyAt(a.value, rec.keyPath), idbKeyAt(b.value, rec.keyPath));
        return c || idbCmpKeys(a.key, b.key);
      });
    }
    var index = {
      name: name,
      keyPath: rec.keyPath,
      unique: rec.unique,
      multiEntry: rec.multiEntry,
      objectStore: null,
      _storeRec: storeRec,
      _rec: rec,
    };
    index.get = function (query) {
      return idbQueue(tx, index, function () {
        var rows = matching(query);
        return rows.length ? structuredClone(rows[0].value) : undefined;
      });
    };
    index.getAll = function (query, count) {
      return idbQueue(tx, index, function () {
        var rows = matching(query);
        if (count !== undefined) rows = rows.slice(0, Math.max(0, Number(count) || 0));
        return rows.map(function (r) { return structuredClone(r.value); });
      });
    };
    index.count = function (query) {
      return idbQueue(tx, index, function () { return matching(query).length; });
    };
    function cursorRows(query) {
      return matching(query).map(function (row) {
        return {
          key: idbKeyAt(row.value, rec.keyPath),
          primaryKey: row.key,
          value: row.value,
        };
      });
    }
    index.openCursor = function (query, direction) {
      return idbQueue(tx, index, function () {
        return idbMakeCursor(tx, index, cursorRows(query), undefined, direction, false);
      });
    };
    index.openKeyCursor = function (query, direction) {
      return idbQueue(tx, index, function () {
        return idbMakeCursor(tx, index, cursorRows(query), undefined, direction, true);
      });
    };
    return index;
  }

  function idbCursorSet(c) {
    var row = c._rows[c._pos];
    c.key = row ? idbCloneKey(row.key) : undefined;
    c.primaryKey = row ? idbCloneKey(row.primaryKey) : undefined;
    c.value = row && !c._keysOnly ? structuredClone(row.value) : undefined;
  }

  function idbCursorDone(tx) {
    tx._cursor = null;
    if (tx._ops.length > tx._index) idbRun(tx);
    else idbFinish(tx);
  }

  function idbCursorEmit(c) {
    if (c._done) return;
    var req = c._req;
    if (c._pos >= c._rows.length) {
      c._done = true;
      c.key = c.primaryKey = c.value = undefined;
      req.result = null;
      req.readyState = 'done';
      idbEmit(req, 'success', { result: null });
      idbCursorDone(c._tx);
      return;
    }
    idbCursorSet(c);
    req.result = c;
    req.readyState = 'done';
    idbEmit(req, 'success', { result: c });
  }

  function idbCursorStep(c, nextPos) {
    if (c._done || c._scheduled) return;
    c._scheduled = true;
    setTimeout(function () {
      c._scheduled = false;
      if (c._done) return;
      c._pos = nextPos;
      idbCursorEmit(c);
    }, 0);
  }

  function idbMakeCursor(tx, source, rows, query, direction, keysOnly) {
    direction = direction || 'next';
    var filtered = rows.filter(function (r) { return idbInRange(r.key, query); });
    if (/prev/.test(direction)) filtered.reverse();
    if (/unique/.test(direction)) {
      var seen = null;
      filtered = filtered.filter(function (r) {
        if (seen !== null && idbCmpKeys(seen, r.key) === 0) return false;
        seen = r.key;
        return true;
      });
    }
    if (!filtered.length) return null;
    var c = {
      __idbCursor: true,
      _tx: tx,
      _source: source,
      _rows: filtered,
      _pos: 0,
      _keysOnly: keysOnly,
      _done: false,
      _scheduled: false,
      direction: direction,
    };
    idbCursorSet(c);
    c.continue = function (key) {
      if (c._done) return;
      var next = c._pos + 1;
      if (key !== undefined) {
        var target = idbCloneKey(key);
        next = c._rows.length;
        for (var i = c._pos + 1; i < c._rows.length; i++) {
          var cmp = idbCmpKeys(c._rows[i].key, target);
          if (/prev/.test(direction) ? cmp <= 0 : cmp >= 0) { next = i; break; }
        }
      }
      idbCursorStep(c, next);
    };
    c.advance = function (count) {
      var n = Math.max(0, Math.floor(Number(count) || 0));
      if (n < 1) idbFail('TypeError', 'The count must be greater than zero.');
      idbCursorStep(c, c._pos + n);
    };
    c.update = function (value) {
      var row = c._rows[c._pos];
      if (!row || c._keysOnly) return undefined;
      var rec = source._storeRec || source._rec;
      if (!rec) return undefined;
      for (var i = 0; i < rec.records.length; i++) {
        if (idbCmpKeys(rec.records[i].key, row.primaryKey) === 0) {
          rec.records[i].value = structuredClone(value);
          idbSaveRec(databases[rec._key]);
          break;
        }
      }
      return undefined;
    };
    c.delete = function () {
      var row = c._rows[c._pos];
      var rec = source._storeRec || source._rec;
      if (!row || !rec) return undefined;
      rec.records = rec.records.filter(function (r) {
        return idbCmpKeys(r.key, row.primaryKey) !== 0;
      });
      idbSaveRec(databases[rec._key]);
      return undefined;
    };
    return c;
  }

  function idbStoreRows(rec) {
    return rec.records.slice().sort(function (a, b) { return idbCmpKeys(a.key, b.key); });
  }

  function idbStoreWrite(rec, method, args) {
    var db = databases[rec._key];
    if (method === 'clear') {
      rec.records.length = 0;
      idbSaveRec(db);
      return undefined;
    }
    var key;
    if (method === 'delete') {
      key = idbCloneKey(args[0]);
      rec.records = rec.records.filter(function (r) { return idbCmpKeys(r.key, key) !== 0; });
      idbSaveRec(db);
      return undefined;
    }
    var value = args[0];
    if (rec.keyPath) {
      key = idbKeyAt(value, rec.keyPath);
      if (key === undefined && rec.autoIncrement) {
        key = rec.nextKey++;
        idbSetKeyAt(value, rec.keyPath, key);
      }
    } else {
      key = args[1];
      if (key === undefined && rec.autoIncrement) key = rec.nextKey++;
    }
    if (key === undefined) idbFail('DataError', 'A key is required for this object store.');
    key = idbCloneKey(key);
    if (rec.autoIncrement && typeof key === 'number' && key >= rec.nextKey) rec.nextKey = Math.floor(key) + 1;
    var at = -1;
    for (var i = 0; i < rec.records.length; i++) {
      if (idbCmpKeys(rec.records[i].key, key) === 0) { at = i; break; }
    }
    if (method === 'add' && at >= 0) {
      idbFail('ConstraintError', 'A record with this key already exists.');
    }
    var copy = structuredClone(value);
    if (at >= 0) rec.records[at].value = copy;
    else rec.records.push({ key: key, value: copy });
    idbSaveRec(db);
    return structuredClone(key);
  }

  function idbQueue(tx, source, run) {
    if (tx._done) idbFail('TransactionInactiveError', 'The transaction has finished.');
    var req = idbRequest();
    req.source = source;
    req.transaction = tx;
    tx._ops.push({ req: req, run: run });
    if (!tx._scheduled) {
      tx._scheduled = true;
      setTimeout(function () { idbRun(tx); }, 0);
    }
    return req;
  }

  function idbFinish(tx) {
    if (tx._done) return;
    tx._done = true;
    idbEmit(tx, 'complete');
  }

  function idbRun(tx) {
    if (tx._done) return;
    while (tx._index < tx._ops.length) {
      var op = tx._ops[tx._index++];
      try {
        var result = op.run();
        op.req.result = result;
        op.req.readyState = 'done';
        if (result && result.__idbCursor) {
          tx._cursor = result;
          result._req = op.req;
        }
        idbEmit(op.req, 'success', { result: op.req.result });
      } catch (e) {
        op.req.error = e;
        op.req.readyState = 'done';
        idbEmit(op.req, 'error', { error: e });
        if (!tx._done) {
          tx._done = true;
          tx.error = idbError('AbortError', 'The transaction was aborted.');
          idbEmit(tx, 'error', { error: tx.error });
          idbEmit(tx, 'abort');
        }
        return;
      }
      if (tx._done || tx._cursor) return;
    }
    idbFinish(tx);
  }

  function idbMakeTx(db, names, mode, upgrade) {
    var tx = {
      db: db,
      mode: mode,
      error: null,
      _ops: [],
      _index: 0,
      _scheduled: false,
      _done: false,
    };
    tx._listeners = [];
    tx.addEventListener = function (type, fn) { tx._listeners.push({ type: String(type), fn: fn }); };
    tx.removeEventListener = function (type, fn) {
      tx._listeners = tx._listeners.filter(function (l) { return !(l.type === type && l.fn === fn); });
    };
    tx.objectStore = function (name) { return idbMakeStore(tx, db, String(name)); };
    tx.abort = function () {
      if (tx._done) return;
      tx._done = true;
      tx.error = idbError('AbortError', 'The transaction was aborted.');
      idbEmit(tx, 'abort');
    };
    return tx;
  }

  function idbMakeDb(rec) {
    var db = {
      name: rec.name,
      version: rec.version,
      _rec: rec,
      _closed: false,
      _upgrading: false,
      _upgradeTx: null,
    };
    db._listeners = [];
    db.addEventListener = function (type, fn) { db._listeners.push({ type: String(type), fn: fn }); };
    db.removeEventListener = function (type, fn) {
      db._listeners = db._listeners.filter(function (l) { return !(l.type === type && l.fn === fn); });
    };
    db.objectStoreNames = idbNames(Object.keys(rec.stores));
    db.createObjectStore = function (name, options) {
      if (!db._upgrading) idbFail('InvalidStateError', 'A version change transaction is required.');
      if (rec.stores[name]) idbFail('ConstraintError', 'An object store named ' + name + ' already exists.');
      rec.stores[name] = {
        name: String(name),
        keyPath: options && options.keyPath !== undefined ? options.keyPath : null,
        autoIncrement: !!(options && options.autoIncrement),
        nextKey: 1,
        records: [],
        indexes: {},
        _key: rec._key,
      };
      db.objectStoreNames = idbNames(Object.keys(rec.stores));
      idbSaveRec(rec);
      return idbMakeStore(db._upgradeTx, db, name);
    };
    db.deleteObjectStore = function (name) {
      if (!db._upgrading) idbFail('InvalidStateError', 'A version change transaction is required.');
      delete rec.stores[name];
      db.objectStoreNames = idbNames(Object.keys(rec.stores));
      idbSaveRec(rec);
    };
    db.transaction = function (names, mode) {
      if (db._closed) idbFail('InvalidStateError', 'The database connection is closed.');
      names = typeof names === 'string' ? [names] : (names || []);
      if (!names.length) idbFail('InvalidAccessError', 'A transaction needs at least one object store.');
      for (var i = 0; i < names.length; i++) {
        if (!rec.stores[names[i]]) idbFail('NotFoundError', 'No object store named ' + names[i] + '.');
      }
      mode = mode || 'readonly';
      if (mode !== 'readonly' && mode !== 'readwrite' && mode !== 'versionchange') {
        idbFail('TypeError', 'Invalid transaction mode.');
      }
      return idbMakeTx(db, names, mode, false);
    };
    db.close = function () { db._closed = true; };
    return db;
  }

  var factory = {
    open: function (name, version) {
      name = String(name);
      var req = idbRequest();
      var key = idbDbKey(name);
      setTimeout(function () {
        var rec = databases[key];
        if (!rec) {
          rec = idbLoadRec(key);
          if (rec) databases[key] = rec;
        }
        if (version !== undefined && (typeof version !== 'number' || version < 1)) {
          req.error = idbError('TypeError', 'The version must be a positive integer.');
          req.readyState = 'done';
          idbEmit(req, 'error', { error: req.error });
          return;
        }
        if (rec && version !== undefined && version < rec.version) {
          req.error = idbError('VersionError', 'The requested version is lower than the existing version.');
          req.readyState = 'done';
          idbEmit(req, 'error', { error: req.error });
          return;
        }
        if (rec && (version === undefined || version === rec.version)) {
          req.result = idbMakeDb(rec);
          req.readyState = 'done';
          idbEmit(req, 'success', { result: req.result });
          return;
        }
        var old = rec ? rec.version : 0;
        var target = version === undefined ? 1 : Math.floor(version);
        if (!rec) {
          rec = { name: name, version: target, stores: {}, _key: key };
          databases[key] = rec;
        } else {
          rec.version = target;
          rec._key = key;
        }
        var db = idbMakeDb(rec);
        var tx = idbMakeTx(db, Object.keys(rec.stores), 'versionchange', true);
        db._upgrading = true;
        db._upgradeTx = tx;
        req.result = db;
        req.transaction = tx;
        idbEmit(req, 'upgradeneeded', { oldVersion: old, newVersion: target });
        db._upgrading = false;
        setTimeout(function () {
          // Writes queued by the upgradeneeded handler run before completion.
          if (!tx._done) idbRun(tx);
          idbSaveRec(rec);
          req.readyState = 'done';
          idbEmit(req, 'success', { result: db });
        }, 0);
      }, 0);
      return req;
    },
    deleteDatabase: function (name) {
      name = String(name);
      var req = idbRequest();
      setTimeout(function () {
        var key = idbDbKey(name);
        delete databases[key];
        if (typeof G.__veyraIdbDelete === 'function') G.__veyraIdbDelete(key);
        req.result = undefined;
        req.readyState = 'done';
        idbEmit(req, 'success');
      }, 0);
      return req;
    },
    databases: function () {
      return Promise.resolve(Object.keys(databases).map(function (k) {
        return { name: databases[k].name, version: databases[k].version };
      }));
    },
    cmp: function (a, b) { return idbCmpKeys(idbCloneKey(a), idbCloneKey(b)); },
  };
  Object.defineProperty(G, 'IDBKeyRange', { value: IDBKeyRange, writable: true, configurable: true, enumerable: false });
  Object.defineProperty(G, 'indexedDB', { value: factory, writable: true, configurable: true, enumerable: true });
})();

// ---- Media Source Extensions ---------------------------------------------
// MediaSource and SourceBuffer are small JavaScript classes; demuxing,
// decoding and buffer bookkeeping live in Rust. Events fire on a later task
// through __veyraMsePump, which the engine calls after each event-loop turn.
(function () {
  'use strict';
  var G = globalThis;
  if (typeof G.__veyraMseCreate !== 'function') return;
  var objects = new Map();
  function Base() {}
  Base.prototype.addEventListener = function (type, cb) {
    if (typeof cb !== 'function' && !(cb && typeof cb.handleEvent === 'function')) return;
    var m = this._l || (this._l = {});
    var list = m[type] || (m[type] = []);
    if (list.indexOf(cb) < 0) list.push(cb);
  };
  Base.prototype.removeEventListener = function (type, cb) {
    var m = this._l;
    if (!m || !m[type]) return;
    var i = m[type].indexOf(cb);
    if (i >= 0) m[type].splice(i, 1);
  };
  Base.prototype.dispatchEvent = function (ev) {
    if (!ev || typeof ev.type !== 'string') return true;
    try { ev.target = this; ev.currentTarget = this; } catch (e) {}
    var m = this._l, list = m && m[ev.type] ? m[ev.type].slice() : [];
    var h = this['on' + ev.type];
    if (typeof h === 'function') list.push(h);
    for (var i = 0; i < list.length; i++) {
      var cb = list[i];
      try {
        if (typeof cb === 'function') cb.call(this, ev);
        else cb.handleEvent(ev);
      } catch (e) {}
    }
    return !ev.defaultPrevented;
  };
  function makeEvent(type) {
    var ev;
    try { ev = new Event(type); } catch (e) {
      ev = { type: type, defaultPrevented: false, preventDefault: function () { this.defaultPrevented = true; } };
    }
    try { ev.type = type; } catch (e2) {}
    return ev;
  }
  function rangesObject(flat) {
    var n = flat && flat.length ? flat.length >> 1 : 0;
    return {
      length: n,
      start: function (i) { if (i < 0 || i >= n) throw new RangeError('Index out of range'); return flat[i * 2]; },
      end: function (i) { if (i < 0 || i >= n) throw new RangeError('Index out of range'); return flat[i * 2 + 1]; }
    };
  }
  function SourceBuffer(id) {
    this._id = id;
    this._l = {};
  }
  SourceBuffer.prototype = Object.create(Base.prototype);
  SourceBuffer.prototype.constructor = SourceBuffer;
  Object.defineProperties(SourceBuffer.prototype, {
    updating: { get: function () { return !!G.__veyraSbUpdating(this._id); }, configurable: true },
    buffered: { get: function () { return rangesObject(G.__veyraSbBuffered(this._id)); }, configurable: true },
    mode: {
      get: function () { return G.__veyraSbGetMode(this._id); },
      set: function (v) { G.__veyraSbSetMode(this._id, String(v)); }, configurable: true
    },
    timestampOffset: {
      get: function () { return G.__veyraSbGetTimestampOffset(this._id); },
      set: function (v) { G.__veyraSbSetTimestampOffset(this._id, Number(v)); }, configurable: true
    },
    appendWindowStart: {
      get: function () { return G.__veyraSbGetAppendWindowStart(this._id); },
      set: function (v) { G.__veyraSbSetAppendWindowStart(this._id, Number(v)); }, configurable: true
    },
    appendWindowEnd: {
      get: function () { return G.__veyraSbGetAppendWindowEnd(this._id); },
      set: function (v) { G.__veyraSbSetAppendWindowEnd(this._id, Number(v)); }, configurable: true
    }
  });
  SourceBuffer.prototype.appendBuffer = function (data) {
    if (!data || typeof data.byteLength !== 'number') {
      throw new TypeError("Failed to execute 'appendBuffer' on 'SourceBuffer': parameter 1 is not of type 'BufferSource'.");
    }
    G.__veyraSbAppend(this._id, data);
  };
  SourceBuffer.prototype.abort = function () { G.__veyraSbAbort(this._id); };
  SourceBuffer.prototype.remove = function (start, end) { G.__veyraSbRemove(this._id, Number(start), Number(end)); };
  SourceBuffer.prototype.changeType = function (type) { G.__veyraSbChangeType(this._id, String(type)); };

  function MediaSource() {
    if (!(this instanceof MediaSource)) {
      throw new TypeError("Failed to construct 'MediaSource': Please use the 'new' operator.");
    }
    this._id = G.__veyraMseCreate();
    this._l = {};
    this._sbs = [];
    objects.set(this._id, this);
  }
  MediaSource.prototype = Object.create(Base.prototype);
  MediaSource.prototype.constructor = MediaSource;
  MediaSource.isTypeSupported = function (type) { return !!G.__veyraMseSupported(String(type)); };
  Object.defineProperties(MediaSource.prototype, {
    readyState: { get: function () { return G.__veyraMseState(this._id); }, configurable: true },
    duration: {
      get: function () { return G.__veyraMseGetDuration(this._id); },
      set: function (v) { G.__veyraMseSetDuration(this._id, Number(v)); },
      configurable: true
    },
    sourceBuffers: { get: function () { return this._sbs.slice(); }, configurable: true },
    activeSourceBuffers: {
      get: function () { return this.readyState === 'closed' ? [] : this._sbs.slice(); },
      configurable: true
    }
  });
  MediaSource.prototype.addSourceBuffer = function (type) {
    var id = G.__veyraMseAddSourceBuffer(this._id, String(type));
    var sb = new SourceBuffer(id);
    objects.set(id, sb);
    this._sbs.push(sb);
    return sb;
  };
  MediaSource.prototype.endOfStream = function (error) {
    G.__veyraMseEndOfStream(this._id, error === undefined ? '' : String(error));
  };
  MediaSource.prototype.clearLiveSeekableRange = function () {};
  MediaSource.prototype.setLiveSeekableRange = function () {};
  MediaSource.prototype._attachUrl = function (url) { G.__veyraMseUrl(this._id, String(url)); };

  if (typeof URL.createObjectURL === 'function') {
    var baseCreate = URL.createObjectURL;
    URL.createObjectURL = function (obj) {
      var url = baseCreate.call(URL, obj);
      if (obj instanceof MediaSource && typeof obj._attachUrl === 'function') obj._attachUrl(url);
      return url;
    };
  }
  G.MediaSource = MediaSource;
  G.SourceBuffer = SourceBuffer;
  G.ManagedMediaSource = MediaSource;
  G.WebKitMediaSource = MediaSource;

  G.__veyraMsePump = function (events) {
    var list = events && typeof events.length === 'number' ? events : (typeof G.__veyraMseTakeEvents === 'function' ? G.__veyraMseTakeEvents() : []);
    for (var i = 0; i < list.length; i++) {
      var parts = String(list[i]).split('|');
      var obj = objects.get(Number(parts[0]));
      if (!obj) continue;
      obj.dispatchEvent(makeEvent(parts[1]));
    }
    return list.length;
  };
})();

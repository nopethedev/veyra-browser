// File System Access API and Origin Private File System page API.
// The native side in file_system.rs performs real disk reads, atomic writes
// and directory listing. Handles keep an absolute path; picker methods use the
// scripted test hook documented in COMPATIBILITY.md.
(function () {
  'use strict';
  var G = globalThis;
  var encoder = new TextEncoder();
  var decoder = new TextDecoder();

  function domError(name, message) {
    try { return new DOMException(message, name); }
    catch (e) { var err = new Error(message); err.name = name; return err; }
  }
  function typeError(message) { return domError('TypeError', message); }
  function abortError() {
    return domError('AbortError', 'The user aborted a request.');
  }
  function fsCall(name, args) {
    if (typeof G[name] !== 'function') {
      throw domError('SecurityError', 'The File System API is unavailable.');
    }
    var raw = G[name].apply(G, args || []);
    var res = null;
    try { res = JSON.parse(String(raw)); } catch (e) {}
    if (!res || res.ok === false) {
      throw domError((res && res.name) || 'InvalidStateError',
        (res && res.message) || 'File System operation failed.');
    }
    return res;
  }
  function fsPromise(fn) {
    return new Promise(function (resolve, reject) {
      try { resolve(fn()); } catch (e) { reject(e); }
    });
  }

  function bytesToBase64(bytes) {
    var binary = '';
    var chunk = 0x8000;
    for (var i = 0; i < bytes.length; i += chunk) {
      var end = Math.min(bytes.length, i + chunk);
      var part = '';
      for (var j = i; j < end; j++) part += String.fromCharCode(bytes[j]);
      binary += part;
    }
    return btoa(binary);
  }
  function base64ToBytes(text) {
    var binary = atob(String(text || ''));
    var out = new Uint8Array(binary.length);
    for (var i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i);
    return out;
  }

  function normalizePath(input) {
    var p = String(input);
    if (p.indexOf('file://') === 0) {
      try {
        var u = new URL(p);
        p = decodeURIComponent(u.pathname);
      } catch (e) {}
    }
    p = p.replace(/\\/g, '/');
    var absolute = p.charAt(0) === '/';
    var parts = p.split('/');
    var stack = [];
    for (var i = 0; i < parts.length; i++) {
      var part = parts[i];
      if (!part || part === '.') continue;
      if (part === '..') {
        if (stack.length && stack[stack.length - 1] !== '..') stack.pop();
        else if (!absolute) stack.push('..');
      } else {
        stack.push(part);
      }
    }
    var joined = stack.join('/');
    if (absolute) return '/' + joined;
    return joined || '.';
  }
  function joinPath(dir, name) {
    dir = normalizePath(dir);
    return dir === '/' ? '/' + name : dir + '/' + name;
  }
  function pathName(p) {
    p = normalizePath(p);
    if (p === '/') return '';
    var idx = p.lastIndexOf('/');
    return idx >= 0 ? p.slice(idx + 1) : p;
  }
  function dirName(p) {
    p = normalizePath(p);
    var idx = p.lastIndexOf('/');
    if (idx <= 0) return '/';
    return p.slice(0, idx);
  }
  function validateName(name) {
    name = String(name);
    if (name === '' || name === '.' || name === '..' ||
        name.indexOf('/') >= 0 || name.indexOf('\\') >= 0 || name.indexOf('\0') >= 0) {
      throw typeError("The name must not be empty, contain path separators, or be '.' or '..'.");
    }
    return name;
  }

  function toBytes(data) {
    if (typeof data === 'string') return Promise.resolve(encoder.encode(data));
    if (data instanceof G.Blob) {
      if (data._bytes) return Promise.resolve(new Uint8Array(data._bytes));
      if (typeof data.arrayBuffer === 'function') {
        return Promise.resolve(data.arrayBuffer()).then(function (ab) { return new Uint8Array(ab); });
      }
      return Promise.reject(typeError('Unsupported Blob data.'));
    }
    if (data instanceof ArrayBuffer) return Promise.resolve(new Uint8Array(data.slice(0)));
    if (typeof ArrayBuffer !== 'undefined' && ArrayBuffer.isView && ArrayBuffer.isView(data)) {
      return Promise.resolve(new Uint8Array(data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength)));
    }
    return Promise.reject(typeError('The data must be a string, Blob, ArrayBuffer or typed array.'));
  }

  function defineTag(proto, tag) {
    try { Object.defineProperty(proto, Symbol.toStringTag, { value: tag, configurable: true }); } catch (e) {}
  }

  // ---- Handles ------------------------------------------------------------

  function FileSystemHandle() { throw typeError('Illegal constructor'); }
  Object.defineProperty(FileSystemHandle.prototype, 'name', {
    get: function () { return this._name; }, enumerable: true, configurable: true
  });
  Object.defineProperty(FileSystemHandle.prototype, 'kind', {
    get: function () { return this._kind; }, enumerable: true, configurable: true
  });
  FileSystemHandle.prototype.queryPermission = function () { return Promise.resolve('granted'); };
  FileSystemHandle.prototype.requestPermission = function () { return Promise.resolve('granted'); };
  FileSystemHandle.prototype.isSameEntry = function (other) {
    return Promise.resolve(!!(other && typeof other === 'object' &&
      other._kind === this._kind && other._path === this._path));
  };
  defineTag(FileSystemHandle.prototype, 'FileSystemHandle');

  function initHandle(obj, kind, path, name) {
    Object.defineProperty(obj, '_kind', { value: kind, writable: false, enumerable: false, configurable: false });
    Object.defineProperty(obj, '_path', { value: normalizePath(path), writable: false, enumerable: false, configurable: false });
    Object.defineProperty(obj, '_name', { value: String(name), writable: false, enumerable: false, configurable: false });
    return obj;
  }

  function FileSystemFileHandle() { throw typeError('Illegal constructor'); }
  FileSystemFileHandle.prototype = Object.create(FileSystemHandle.prototype);
  Object.defineProperty(FileSystemFileHandle.prototype, 'constructor', {
    value: FileSystemFileHandle, writable: true, configurable: true
  });
  defineTag(FileSystemFileHandle.prototype, 'FileSystemFileHandle');
  FileSystemFileHandle.prototype.getFile = function () {
    var self = this;
    return fsPromise(function () {
      var res = fsCall('__veyraFsRead', [self._path]);
      var bytes = base64ToBytes(res.base64);
      return new File([bytes], self._name, { type: '', lastModified: res.lastModified || 0 });
    });
  };
  FileSystemFileHandle.prototype.createWritable = function (options) {
    var self = this;
    options = options && typeof options === 'object' ? options : {};
    var keep = !!options.keepExistingData;
    return new Promise(function (resolve, reject) {
      var existing = new Uint8Array(0);
      try {
        var st = null;
        try { st = fsCall('__veyraFsStat', [self._path]); }
        catch (e) {
          if (e && e.name === 'NotFoundError' && self._allowCreate) st = null;
          else { reject(e); return; }
        }
        if (st && st.kind !== 'file') {
          reject(domError('TypeMismatchError', "The handle does not refer to a file."));
          return;
        }
        if (st && keep) {
          var res = fsCall('__veyraFsRead', [self._path]);
          existing = base64ToBytes(res.base64);
        }
        var stream = Object.create(FileSystemWritableFileStream.prototype);
        Object.defineProperty(stream, '_path', { value: self._path, writable: false, enumerable: false, configurable: false });
        Object.defineProperty(stream, '_state', { value: 'open', writable: true, enumerable: false, configurable: false });
        Object.defineProperty(stream, '_data', { value: existing, writable: true, enumerable: false, configurable: false });
        Object.defineProperty(stream, '_pos', { value: 0, writable: true, enumerable: false, configurable: false });
        Object.defineProperty(stream, '_pending', { value: Promise.resolve(), writable: true, enumerable: false, configurable: false });
        resolve(stream);
      } catch (e) { reject(e); }
    });
  };

  function FileSystemDirectoryHandle() { throw typeError('Illegal constructor'); }
  FileSystemDirectoryHandle.prototype = Object.create(FileSystemHandle.prototype);
  Object.defineProperty(FileSystemDirectoryHandle.prototype, 'constructor', {
    value: FileSystemDirectoryHandle, writable: true, configurable: true
  });
  defineTag(FileSystemDirectoryHandle.prototype, 'FileSystemDirectoryHandle');

  FileSystemDirectoryHandle.prototype.getFileHandle = function (name, options) {
    var self = this;
    var create = !!(options && options.create);
    return fsPromise(function () {
      var valid = validateName(name);
      var child = joinPath(self._path, valid);
      var st = null;
      try {
        st = fsCall('__veyraFsStat', [child]);
      } catch (e) {
        if (!(e && e.name === 'NotFoundError')) throw e;
      }
      if (st) {
        if (st.kind !== 'file') throw domError('TypeMismatchError', "The entry is a directory, not a file.");
        return makeFileHandle(child, valid, false);
      }
      if (!create) throw domError('NotFoundError', "The file '" + valid + "' was not found.");
      fsCall('__veyraFsWrite', [child, '']);
      return makeFileHandle(child, valid, false);
    });
  };

  FileSystemDirectoryHandle.prototype.getDirectoryHandle = function (name, options) {
    var self = this;
    var create = !!(options && options.create);
    return fsPromise(function () {
      var valid = validateName(name);
      var child = joinPath(self._path, valid);
      var st = null;
      try {
        st = fsCall('__veyraFsStat', [child]);
      } catch (e) {
        if (!(e && e.name === 'NotFoundError')) throw e;
      }
      if (st) {
        if (st.kind !== 'directory') throw domError('TypeMismatchError', "The entry is a file, not a directory.");
        return makeDirHandle(child, valid);
      }
      if (!create) throw domError('NotFoundError', "The directory '" + valid + "' was not found.");
      fsCall('__veyraFsMkdir', [child]);
      return makeDirHandle(child, valid);
    });
  };

  FileSystemDirectoryHandle.prototype.removeEntry = function (name, options) {
    var self = this;
    var recursive = !!(options && options.recursive);
    return fsPromise(function () {
      var valid = validateName(name);
      var child = joinPath(self._path, valid);
      fsCall('__veyraFsRemove', [child, recursive]);
      return undefined;
    });
  };

  FileSystemDirectoryHandle.prototype.resolve = function (possibleDescendant) {
    var self = this;
    return new Promise(function (resolve, reject) {
      try {
        if (!possibleDescendant || typeof possibleDescendant !== 'object' || typeof possibleDescendant._path !== 'string') {
          reject(typeError("Failed to execute 'resolve' on 'FileSystemDirectoryHandle': parameter 1 is not a FileSystemHandle."));
          return;
        }
        var base = normalizePath(self._path);
        var target = normalizePath(possibleDescendant._path);
        if (base === target) { resolve([]); return; }
        var prefix = base === '/' ? '/' : base + '/';
        if (target.indexOf(prefix) !== 0) { resolve(null); return; }
        var rest = target.slice(prefix.length);
        resolve(rest ? rest.split('/') : []);
      } catch (e) { reject(e); }
    });
  };

  function listEntries(dir) {
    var res = fsCall('__veyraFsList', [dir]);
    return res.entries || [];
  }
  function entryHandle(parentPath, entry) {
    var child = joinPath(parentPath, entry.name);
    if (entry.kind === 'directory') return makeDirHandle(child, entry.name);
    return makeFileHandle(child, entry.name, false);
  }
  function iteratorResult(value, done) {
    var result = { value: value, done: done };
    // The interpreter's `for await` reads value/done directly, while async
    // iterator callers may call next().then(...); make the result both.
    result.then = function (onFulfilled, onRejected) {
      return Promise.resolve({ value: value, done: done }).then(onFulfilled, onRejected);
    };
    return result;
  }
  function makeAsyncIterator(self, mode) {
    var entries = null;
    var index = 0;
    var it = {};
    function load() {
      if (entries === null) entries = listEntries(self._path);
      return entries;
    }
    it.next = function () {
      var list = load();
      if (index >= list.length) return iteratorResult(undefined, true);
      var entry = list[index++];
      if (mode === 'keys') return iteratorResult(entry.name, false);
      var handle = entryHandle(self._path, entry);
      if (mode === 'values') return iteratorResult(handle, false);
      return iteratorResult([entry.name, handle], false);
    };
    it.return = function () {
      entries = [];
      return iteratorResult(undefined, true);
    };
    if (typeof Symbol !== 'undefined' && Symbol.asyncIterator) {
      it[Symbol.asyncIterator] = function () { return it; };
      it[Symbol.iterator] = function () { return it; };
    }
    return it;
  }
  FileSystemDirectoryHandle.prototype.keys = function () { return makeAsyncIterator(this, 'keys'); };
  FileSystemDirectoryHandle.prototype.values = function () { return makeAsyncIterator(this, 'values'); };
  FileSystemDirectoryHandle.prototype.entries = function () { return makeAsyncIterator(this, 'entries'); };
  if (typeof Symbol !== 'undefined' && Symbol.asyncIterator) {
    FileSystemDirectoryHandle.prototype[Symbol.asyncIterator] = function () { return this.entries(); };
    FileSystemDirectoryHandle.prototype[Symbol.iterator] = function () { return this.entries(); };
  }

  function makeFileHandle(path, name, allowCreate) {
    var h = initHandle(Object.create(FileSystemFileHandle.prototype), 'file', path, name);
    if (allowCreate) {
      Object.defineProperty(h, '_allowCreate', { value: true, enumerable: false, configurable: false });
    }
    return h;
  }
  function makeDirHandle(path, name) {
    return initHandle(Object.create(FileSystemDirectoryHandle.prototype), 'directory', path, name);
  }

  // ---- Writable stream ----------------------------------------------------

  function FileSystemWritableFileStream() { throw typeError('Illegal constructor'); }
  if (typeof G.WritableStream === 'function') {
    FileSystemWritableFileStream.prototype = Object.create(G.WritableStream.prototype);
  } else {
    FileSystemWritableFileStream.prototype = Object.create(Object.prototype);
  }
  Object.defineProperty(FileSystemWritableFileStream.prototype, 'constructor', {
    value: FileSystemWritableFileStream, writable: true, configurable: true
  });
  defineTag(FileSystemWritableFileStream.prototype, 'FileSystemWritableFileStream');

  function ensureOpen(self) {
    if (self._state !== 'open') throw typeError('The writable stream is closed.');
  }
  function writeBytesAt(self, bytes, position) {
    var pos = position;
    var data = self._data;
    if (pos === undefined || pos === null) pos = self._pos;
    pos = Number(pos);
    if (!isFinite(pos) || pos < 0) throw typeError('The write position must be a non-negative number.');
    pos = Math.floor(pos);
    var end = pos + bytes.length;
    var out = data;
    if (end > data.length) {
      out = new Uint8Array(end);
      out.set(data, 0);
    }
    out.set(bytes, pos);
    self._data = out;
    self._pos = end;
  }
  function applyTruncate(self, size) {
    size = Number(size);
    if (!isFinite(size) || size < 0) throw typeError('The truncate size must be a non-negative number.');
    size = Math.floor(size);
    if (size === self._data.length) return;
    if (size < self._data.length) {
      self._data = self._data.slice(0, size);
    } else {
      var out = new Uint8Array(size);
      out.set(self._data, 0);
      self._data = out;
    }
  }

  function syncBytesOf(data) {
    if (typeof data === 'string') return encoder.encode(data);
    if (data instanceof G.Blob) {
      if (data._bytes) return new Uint8Array(data._bytes);
      return null;
    }
    if (data instanceof ArrayBuffer) return new Uint8Array(data.slice(0));
    if (typeof ArrayBuffer !== 'undefined' && ArrayBuffer.isView && ArrayBuffer.isView(data)) {
      return new Uint8Array(data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength));
    }
    return undefined;
  }
  FileSystemWritableFileStream.prototype.write = function (data) {
    var self = this;
    var position;
    var payload = data;
    try {
      ensureOpen(self);
      if (data && typeof data === 'object' &&
          !(data instanceof ArrayBuffer) &&
          !(typeof ArrayBuffer !== 'undefined' && ArrayBuffer.isView && ArrayBuffer.isView(data)) &&
          !(data instanceof G.Blob) &&
          typeof data.type === 'string') {
        if (data.type === 'seek') {
          self._pos = Math.max(0, Math.floor(Number(data.position) || 0));
          return Promise.resolve(undefined);
        }
        if (data.type === 'truncate') {
          applyTruncate(self, data.size);
          return Promise.resolve(undefined);
        }
        if (data.type !== 'write') return Promise.reject(typeError('Unknown write parameter type.'));
        position = data.position;
        payload = data.data;
      }
      var bytes = syncBytesOf(payload);
      if (bytes === undefined) {
        return Promise.reject(typeError('The data must be a string, Blob, ArrayBuffer or typed array.'));
      }
      if (bytes !== null) {
        writeBytesAt(self, bytes, position);
        return Promise.resolve(undefined);
      }
      if (payload instanceof G.Blob) {
        var p = Promise.resolve(self._pending).then(function () {
          ensureOpen(self);
          return Promise.resolve(payload.arrayBuffer()).then(function (ab) {
            ensureOpen(self);
            writeBytesAt(self, new Uint8Array(ab), position);
          });
        });
        self._pending = p.catch(function () {});
        return p;
      }
      return Promise.reject(typeError('The data must be a string, Blob, ArrayBuffer or typed array.'));
    } catch (e) { return Promise.reject(e); }
  };
  FileSystemWritableFileStream.prototype.seek = function (position) {
    var self = this;
    return fsPromise(function () {
      ensureOpen(self);
      position = Number(position);
      if (!isFinite(position) || position < 0) throw typeError('The seek position must be a non-negative number.');
      self._pos = Math.floor(position);
      return undefined;
    });
  };
  FileSystemWritableFileStream.prototype.truncate = function (size) {
    var self = this;
    return fsPromise(function () {
      ensureOpen(self);
      applyTruncate(self, size);
      return undefined;
    });
  };
  FileSystemWritableFileStream.prototype.close = function () {
    var self = this;
    return Promise.resolve(self._pending).then(function () {
      return new Promise(function (resolve, reject) {
        try {
          ensureOpen(self);
          var encoded = bytesToBase64(self._data);
          fsCall('__veyraFsWrite', [self._path, encoded]);
          self._state = 'closed';
          self._data = new Uint8Array(0);
          resolve(undefined);
        } catch (e) {
          self._state = 'errored';
          reject(e);
        }
      });
    });
  };
  FileSystemWritableFileStream.prototype.abort = function () {
    var self = this;
    return new Promise(function (resolve, reject) {
      if (self._state === 'closed') { reject(typeError('The writable stream is closed.')); return; }
      self._state = 'aborted';
      self._data = new Uint8Array(0);
      resolve(undefined);
    });
  };
  FileSystemWritableFileStream.prototype.getWriter = function () {
    var self = this;
    return {
      write: function (data) { return self.write(data); },
      seek: function (pos) { return self.seek(pos); },
      truncate: function (size) { return self.truncate(size); },
      close: function () { return self.close(); },
      abort: function (reason) { return self.abort(reason); },
      releaseLock: function () {}
    };
  };
  Object.defineProperty(FileSystemWritableFileStream.prototype, 'locked', {
    get: function () { return false; }, configurable: true
  });

  // ---- Origin Private File System ----------------------------------------

  G.navigator = G.navigator || {};
  if (!G.navigator.storage || typeof G.navigator.storage !== 'object') {
    try { G.navigator.storage = {}; } catch (e) {}
  }
  G.navigator.storage.getDirectory = function () {
    return fsPromise(function () {
      var root = String(G.__veyraFsRoot ? G.__veyraFsRoot() : '');
      if (!root) throw domError('SecurityError', 'The origin private file system is unavailable.');
      return makeDirHandle(normalizePath(root), '');
    });
  };

  // ---- Scripted picker hook and page picker methods ----------------------

  function resolvePickerConfig(kind, options) {
    var h = G.__veyraFilePicker;
    if (h === undefined) h = G.__veyraFilePickerConfig;
    if (h === undefined) h = G.__veyraFilePickerHook;
    if (h === undefined || h === null) return { cancel: true };
    if (typeof h === 'function') {
      return { value: h({ kind: kind, options: options }, options) };
    }
    if (typeof h !== 'object') {
      return { value: h };
    }
    if (h.cancel === true) return { cancel: true };
    var cancelKey = kind === 'open' ? 'cancelOpen' : kind === 'save' ? 'cancelSave' : 'cancelDirectory';
    if (h[cancelKey]) return { cancel: true };
    var keys = kind === 'open'
      ? ['open', 'openFile', 'openFiles', 'paths']
      : kind === 'save'
        ? ['save', 'saveFile']
        : ['directory', 'dir'];
    var found = false;
    var value;
    for (var i = 0; i < keys.length; i++) {
      if (Object.prototype.hasOwnProperty.call(h, keys[i])) {
        found = true;
        value = h[keys[i]];
        break;
      }
    }
    if (!found) {
      if (kind === 'open') {
        if (G.__veyraOpenFilePickerPaths !== undefined) value = G.__veyraOpenFilePickerPaths;
        else if (G.__veyraOpenFilePickerPath !== undefined) value = G.__veyraOpenFilePickerPath;
      } else if (kind === 'save') {
        if (G.__veyraSaveFilePickerPath !== undefined) value = G.__veyraSaveFilePickerPath;
      } else if (G.__veyraDirectoryPickerPath !== undefined) {
        value = G.__veyraDirectoryPickerPath;
      }
    }
    if (typeof value === 'function') value = value(options);
    return { value: value };
  }

  function pickerAwait(kind, options, onValue) {
    return new Promise(function (resolve, reject) {
      try {
        var cfg = resolvePickerConfig(kind, options);
        if (cfg.cancel) { reject(abortError()); return; }
        Promise.resolve(cfg.value).then(function (value) {
          try {
            if (value === undefined || value === null) { reject(abortError()); return; }
            if (typeof value === 'object' && !Array.isArray(value) && value.cancel === true) {
              reject(abortError());
              return;
            }
            if (typeof value === 'object' && !Array.isArray(value) && !(value instanceof String)) {
              if (value.paths !== undefined) value = value.paths;
              else if (value.path !== undefined) value = value.path;
            }
            onValue(value, resolve, reject);
          } catch (e) { reject(e); }
        }, reject);
      } catch (e) { reject(e); }
    });
  }

  function validatePickerOptions(options) {
    if (options === undefined || options === null) return {};
    if (typeof options !== 'object') throw typeError('The picker options must be an object.');
    if (options.types !== undefined && !Array.isArray(options.types)) {
      throw typeError('The picker types option must be an array.');
    }
    return options;
  }

  G.showOpenFilePicker = function (options) {
    return new Promise(function (resolve, reject) {
      var opts;
      try { opts = validatePickerOptions(options); } catch (e) { reject(e); return; }
      pickerAwait('open', opts, function (value, ok, fail) {
        try {
          var list = Array.isArray(value) ? value : [value];
          list = list.filter(function (v) { return v !== null && v !== undefined && v !== ''; });
          if (!list.length) { fail(abortError()); return; }
          var handles = [];
          for (var i = 0; i < list.length; i++) {
            var p = normalizePath(list[i]);
            var st = fsCall('__veyraFsStat', [p]);
            if (st.kind !== 'file') { fail(domError('TypeMismatchError', "'" + p + "' is not a file.")); return; }
            handles.push(makeFileHandle(p, pathName(p), false));
          }
          if (!opts.multiple) handles = handles.slice(0, 1);
          ok(handles);
        } catch (e) { fail(e); }
      }).then(resolve, reject);
    });
  };

  G.showSaveFilePicker = function (options) {
    return new Promise(function (resolve, reject) {
      var opts;
      try { opts = validatePickerOptions(options); } catch (e) { reject(e); return; }
      pickerAwait('save', opts, function (value, ok, fail) {
        try {
          if (Array.isArray(value)) value = value[0];
          if (value === undefined || value === null || value === '') { fail(abortError()); return; }
          var p = normalizePath(value);
          try {
            var st = fsCall('__veyraFsStat', [p]);
            if (st.kind !== 'file') { fail(domError('TypeMismatchError', "'" + p + "' is a directory.")); return; }
          } catch (e) {
            if (!(e && e.name === 'NotFoundError')) throw e;
          }
          ok(makeFileHandle(p, pathName(p), true));
        } catch (e) { fail(e); }
      }).then(resolve, reject);
    });
  };

  G.showDirectoryPicker = function (options) {
    return new Promise(function (resolve, reject) {
      var opts;
      try { opts = validatePickerOptions(options); } catch (e) { reject(e); return; }
      pickerAwait('directory', opts, function (value, ok, fail) {
        try {
          if (Array.isArray(value)) value = value[0];
          if (value === undefined || value === null || value === '') { fail(abortError()); return; }
          var p = normalizePath(value);
          var st = fsCall('__veyraFsStat', [p]);
          if (st.kind !== 'directory') { fail(domError('TypeMismatchError', "'" + p + "' is not a directory.")); return; }
          ok(makeDirHandle(p, pathName(p)));
        } catch (e) { fail(e); }
      }).then(resolve, reject);
    });
  };

  // ---- Global constructors ------------------------------------------------

  var globals = [
    ['FileSystemHandle', FileSystemHandle],
    ['FileSystemFileHandle', FileSystemFileHandle],
    ['FileSystemDirectoryHandle', FileSystemDirectoryHandle],
    ['FileSystemWritableFileStream', FileSystemWritableFileStream]
  ];
  for (var i = 0; i < globals.length; i++) {
    try {
      Object.defineProperty(G, globals[i][0], {
        value: globals[i][1], writable: true, enumerable: false, configurable: true
      });
    } catch (e) { try { G[globals[i][0]] = globals[i][1]; } catch (e2) {} }
  }
})();

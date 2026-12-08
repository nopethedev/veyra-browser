//! The `browser.*` promise namespace used by Firefox-targeted extensions.
//!
//! Chrome's namespace is callback-based. Rather than hand-writing a promise
//! wrapper for every native, this shim wraps the installed `chrome.*` object:
//! a call without a trailing callback gets a Promise, and a call with one is
//! forwarded untouched. APIs listed here but absent from the underlying
//! namespace reject with a message naming the API instead of resolving
//! `undefined`.

pub const BROWSER_SHIM: &str = r#"
(function () {
  var chrome = globalThis.chrome;
  if (!chrome) return;
  var groups = {
    tabs: ['query', 'get', 'getCurrent', 'create', 'update', 'remove', 'reload',
           'duplicate', 'sendMessage', 'captureVisibleTab', 'executeScript', 'insertCSS'],
    alarms: ['create', 'get', 'getAll', 'clear', 'clearAll'],
    permissions: ['contains', 'getAll', 'request', 'remove'],
    scripting: ['executeScript', 'insertCSS', 'removeCSS', 'registerContentScripts',
                'getRegisteredContentScripts', 'unregisterContentScripts'],
    action: ['setBadgeText', 'getBadgeText', 'setBadgeBackgroundColor',
             'getBadgeBackgroundColor', 'setTitle', 'getTitle', 'setPopup', 'getPopup',
             'setIcon', 'openPopup'],
    runtime: ['sendMessage', 'connect', 'openOptionsPage', 'reload', 'requestUpdateCheck']
  };
  var storageMethods = ['get', 'set', 'remove', 'clear', 'getBytesInUse'];

  function missing(label) {
    return function () {
      return Promise.reject(new Error(label + ' is not implemented by Veyra'));
    };
  }

  function wrap(name, fn, holder) {
    return function () {
      var args = Array.prototype.slice.call(arguments);
      if (args.length && typeof args[args.length - 1] === 'function') {
        return fn.apply(holder, args);
      }
      return new Promise(function (resolve, reject) {
        var settled = false;
        args.push(function (value) {
          if (settled) return;
          settled = true;
          var err = chrome.runtime && chrome.runtime.lastError;
          if (err) reject(new Error(err.message || String(err)));
          else resolve(value);
        });
        try {
          fn.apply(holder, args);
        } catch (e) {
          settled = true;
          reject(e);
        }
      });
    };
  }

  function copyObject(source) {
    var out = {};
    var keys = Object.keys(source);
    for (var i = 0; i < keys.length; i++) out[keys[i]] = source[keys[i]];
    return out;
  }

  function buildNamespace(ns, methods, source) {
    var out = copyObject(source);
    for (var i = 0; i < methods.length; i++) {
      var m = methods[i];
      var label = 'browser.' + ns + '.' + m;
      if (typeof source[m] === 'function') out[m] = wrap(label, source[m], source);
      else out[m] = missing(label);
    }
    return out;
  }

  var browser = copyObject(chrome);
  for (var ns in groups) {
    if (!chrome[ns]) continue;
    browser[ns] = buildNamespace(ns, groups[ns], chrome[ns]);
  }
  if (chrome.storage) {
    var storage = copyObject(chrome.storage);
    var stores = ['local', 'sync', 'managed'];
    for (var s = 0; s < stores.length; s++) {
      var store = chrome.storage[stores[s]];
      if (store) storage[stores[s]] = buildNamespace('storage.' + stores[s], storageMethods, store);
    }
    browser.storage = storage;
  }

  // Firefox namespaces this engine has no implementation for. Accessing a
  // method on one rejects with a clear error instead of yielding undefined.
  var unimplemented = ['bookmarks', 'history', 'downloads', 'contextMenus',
    'webNavigation', 'notifications', 'i18n', 'commands', 'cookies', 'management',
    'idle', 'windows', 'webRequest', 'declarativeNetRequest', 'devtools', 'omnibox',
    'search', 'sessions', 'topSites', 'browsingData', 'privacy', 'proxy', 'theme',
    'identity', 'menus'];
  for (var u = 0; u < unimplemented.length; u++) {
    (function (name) {
      if (browser[name]) return;
      browser[name] = new Proxy({}, {
        get: function (_target, prop) {
          if (prop === 'then') return undefined;
          return missing('browser.' + name + '.' + String(prop));
        }
      });
    })(unimplemented[u]);
  }
  globalThis.browser = browser;
})();
"#;

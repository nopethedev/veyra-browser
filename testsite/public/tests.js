// Automated API checks. The harness itself is plain ES5 so that it runs even in a
// browser with missing features; every test body is compiled separately with
// new Function, so a syntax the engine can't parse fails one row, not the page.
(function () {
  'use strict';

  // [category, name, body]. A body returns true / a truthy value to pass, a string
  // starting with "FAIL" (or false) to fail, or a Promise of either.
  var T = [];
  function t(cat, name, body) { T.push([cat, name, body]); }

  // ---------- Language ----------
  t('Language', 'let / const block scope', "let a = 1; { let a = 2; } const b = 3; return a === 1 && b === 3;");
  t('Language', 'Arrow functions + lexical this', "var o = { v: 5, f() { return [1].map(() => this.v)[0]; } }; return o.f() === 5;");
  t('Language', 'Classes, extends, super, static', "class A { constructor(x){ this.x = x; } get d(){ return this.x * 2; } static s(){ return 's'; } } class B extends A { constructor(){ super(4); } get d(){ return super.d + 1; } } return new B().d === 9 && B.s() === 's';");
  t('Language', 'Private fields and methods (#x)', "class C { #x = 1; #inc(){ return ++this.#x; } run(){ return this.#inc(); } static has(o){ return #x in o; } } return new C().run() === 2 && C.has(new C());");
  t('Language', 'Class static blocks', "class C { static v; static { C.v = 42; } } return C.v === 42;");
  t('Language', 'Template literals + tagged templates', "var tag = (s, ...v) => s.raw[0] + v[0]; return `a${1+1}b` === 'a2b' && tag`x\\n${5}` === 'x\\\\n5';");
  t('Language', 'Destructuring, defaults, rest, spread', "var { a, b: [c, ...d] = [], e = 9, ...rest } = { a: 1, b: [2, 3, 4], f: 6 }; return a === 1 && c === 2 && d.length === 2 && e === 9 && rest.f === 6 && Math.max(...[1, 5, 3]) === 5;");
  t('Language', 'Optional chaining and ??', "var o = { a: null }; return o.a?.b === undefined && o.x?.() === undefined && (o.a ?? 'd') === 'd' && (0 ?? 1) === 0;");
  t('Language', 'Logical assignment (??= ||= &&=)', "var a = null, b = 0, c = 1; a ??= 1; b ||= 2; c &&= 3; return a === 1 && b === 2 && c === 3;");
  t('Language', 'Generators', "function* g(){ var x = yield 1; yield x * 2; } var it = g(); it.next(); return it.next(5).value === 10 && [...g()].length === 2;");
  t('Language', 'async / await', "async function f(){ var v = await Promise.resolve(2); return v * 3; } return f().then(v => v === 6);");
  t('Language', 'for await...of over async generator', "async function* g(){ yield 1; yield 2; } return (async () => { var s = 0; for await (var v of g()) s += v; return s === 3; })();");
  t('Language', 'Custom Symbol.iterator', "var o = { *[Symbol.iterator](){ yield 'a'; yield 'b'; } }; return Array.from(o).join('') === 'ab';");
  t('Language', 'Getters / setters / computed keys', "var k = 'dyn'; var o = { _v: 1, get v(){ return this._v; }, set v(x){ this._v = x * 10; }, [k + 1]: true }; o.v = 2; return o.v === 20 && o.dyn1;");
  t('Language', 'Labels, break, continue', "var n = 0; outer: for (var i = 0; i < 3; i++) { for (var j = 0; j < 3; j++) { if (j === 1) continue outer; if (i === 2) break outer; n++; } } return n === 2;");
  t('Language', 'BigInt', "return (2n ** 64n).toString() === '18446744073709551616' && typeof 1n === 'bigint';");
  t('Language', 'Exponent operator and numeric separators', "return 2 ** 10 === 1_024;");
  t('Language', 'Optional catch binding', "try { throw 1; } catch { return true; }");
  t('Language', 'Spread in object literals', "var a = { x: 1 }; var b = { ...a, y: 2 }; return b.x === 1 && b.y === 2;");
  t('Language', 'Proxy and Reflect', "var p = new Proxy({}, { get: (t, k) => k === 'hi' ? 'proxied' : Reflect.get(t, k) }); return p.hi === 'proxied' && Reflect.ownKeys({ a: 1 })[0] === 'a';");
  t('Language', 'WeakMap / WeakSet / WeakRef', "var k = {}; var w = new WeakMap([[k, 1]]); var r = typeof WeakRef === 'function' ? new WeakRef(k).deref() === k : 'FAIL: no WeakRef'; return w.get(k) === 1 && new WeakSet([k]).has(k) && r;");
  t('Language', 'Tail of the spec: eval, with, arguments', "var x = eval('1 + 1'); function f(){ return arguments.length; } return x === 2 && f(1, 2, 3) === 3;");

  // ---------- RegExp ----------
  t('RegExp', 'Named groups', "var m = /(?<y>\\d{4})-(?<m>\\d{2})/.exec('2026-12'); return m.groups.y === '2026' && m.groups.m === '12';");
  t('RegExp', 'Lookbehind', "return 'price: $42'.match(/(?<=\\$)\\d+/)[0] === '42';");
  t('RegExp', 'Flags: s, y, u', "var y = /a/y; y.lastIndex = 1; return /a.b/s.test('a\\nb') && y.test('ba') && /\\u{1F680}/u.test('🚀');");
  t('RegExp', 'matchAll + replaceAll', "return [...'a1b2c3'.matchAll(/\\d/g)].length === 3 && 'a-b-c'.replaceAll('-', '+') === 'a+b+c';");
  t('RegExp', 'Replace with $<name> and function', "return '2026-12'.replace(/(?<y>\\d+)-(?<m>\\d+)/, '$<m>/$<y>') === '12/2026' && 'abc'.replace(/b/, m => m.toUpperCase()) === 'aBc';");

  // ---------- Builtins ----------
  t('Builtins', 'Array: at, flat, flatMap, includes', "return [1, 2, 3].at(-1) === 3 && [1, [2, [3]]].flat(2).length === 3 && [1, 2].flatMap(x => [x, x]).length === 4 && [NaN].includes(NaN);");
  t('Builtins', 'Array: findLast, findLastIndex', "return [1, 2, 3, 4].findLast(x => x % 2) === 3 && [1, 2, 3].findLastIndex(x => x < 3) === 1;");
  t('Builtins', 'Array: toSorted, toReversed, with, toSpliced', "var a = [3, 1, 2]; return a.toSorted().join() === '1,2,3' && a.toReversed()[0] === 2 && a.with(0, 9)[0] === 9 && a.toSpliced(0, 1).length === 2 && a[0] === 3;");
  t('Builtins', 'Array.from with map, Array.of', "return Array.from({ length: 3 }, (_, i) => i * 2).join() === '0,2,4' && Array.of(7).length === 1;");
  t('Builtins', 'Stable sort with comparator', "var a = [{k:1,v:'a'},{k:0,v:'b'},{k:1,v:'c'}].sort((x, y) => x.k - y.k); return a.map(x => x.v).join('') === 'bac';");
  t('Builtins', 'Object: entries, fromEntries, hasOwn', "var o = Object.fromEntries(Object.entries({ a: 1, b: 2 }).map(([k, v]) => [k, v * 2])); return o.b === 4 && Object.hasOwn(o, 'a');");
  t('Builtins', 'Object.groupBy / Map.groupBy', "var g = Object.groupBy([1, 2, 3], x => x % 2 ? 'odd' : 'even'); return g.odd.length === 2 && Map.groupBy([1, 2], x => x > 1).get(true)[0] === 2;");
  t('Builtins', 'Object.freeze / defineProperty', "var o = Object.freeze({ a: 1 }); try { o.a = 2; } catch (e) {} var p = {}; Object.defineProperty(p, 'x', { get(){ return 7; }, enumerable: false }); return o.a === 1 && p.x === 7 && Object.keys(p).length === 0;");
  t('Builtins', 'String: padStart, at, trimEnd, repeat', "return '5'.padStart(3, '0') === '005' && 'abc'.at(-1) === 'c' && ' x '.trimEnd() === ' x' && 'ab'.repeat(2) === 'abab';");
  t('Builtins', 'String: normalize, localeCompare, codePointAt', "return 'e\\u0301'.normalize('NFC') === '\\u00e9' && 'a'.localeCompare('b') < 0 && '🚀'.codePointAt(0) === 0x1F680;");
  t('Builtins', 'String: isWellFormed / toWellFormed', "return 'ab'.isWellFormed() && !'\\uD800'.isWellFormed() && '\\uD800'.toWellFormed() === '\\uFFFD';");
  t('Builtins', 'Number and Math', "return Number.isInteger(5) && (1.005).toFixed(1) === '1.0' && Math.trunc(-4.7) === -4 && Math.sign(-3) === -1 && Math.hypot(3, 4) === 5 && Number.EPSILON > 0;");
  t('Builtins', 'JSON stringify / parse with reviver', "var s = JSON.stringify({ a: [1, { b: 'x' }], d: undefined }, null, 1); var o = JSON.parse('{\"n\":1}', (k, v) => typeof v === 'number' ? v + 1 : v); return s.indexOf('\\n') > 0 && s.indexOf('d') < 0 && o.n === 2;");
  t('Builtins', 'Date: ISO parse and UTC methods', "var d = new Date('2026-12-05T10:20:30Z'); return d.getUTCFullYear() === 2026 && d.getUTCHours() === 10 && d.toISOString() === '2026-12-05T10:20:30.000Z' && new Date('2026-12-05T10:20:30+04:30').getTime() === Date.UTC(2026, 11, 5, 5, 50, 30) && new Date('2026-12-05T10:20:30-05:00').getTime() === Date.UTC(2026, 11, 5, 15, 20, 30) && new Date('2026-12-05T10:20:30.123+0430').getUTCMilliseconds() === 123;");
  t('Builtins', 'Map and Set iteration order', "var m = new Map([['b', 1], ['a', 2]]); var s = new Set([3, 1, 3]); return [...m.keys()].join('') === 'ba' && s.size === 2 && [...s][0] === 3;");
  t('Builtins', 'Set methods: union, intersection, difference', "var a = new Set([1, 2]), b = new Set([2, 3]); return a.union(b).size === 3 && a.intersection(b).size === 1 && a.difference(b).has(1) && a.isSubsetOf(new Set([1, 2, 3]));");
  t('Builtins', 'Promise: all, allSettled, any, race', "return Promise.all([Promise.allSettled([Promise.reject(1)]), Promise.any([Promise.reject(1), Promise.resolve(2)]), Promise.race([new Promise(r => setTimeout(r, 50, 'slow')), Promise.resolve('fast')])]).then(([s, a, r]) => s[0].status === 'rejected' && a === 2 && r === 'fast');");
  t('Builtins', 'Promise.withResolvers', "var { promise, resolve } = Promise.withResolvers(); resolve(9); return promise.then(v => v === 9);");
  t('Builtins', 'Typed arrays and DataView', "var b = new ArrayBuffer(8); var v = new DataView(b); v.setUint16(0, 0x1234); var u = new Uint8Array(b); var f = new Float64Array([1.5]); return u[0] === 0x12 && u[1] === 0x34 && f[0] === 1.5 && new Uint8Array([1, 2, 3]).subarray(1)[0] === 2;");
  t('Builtins', 'structuredClone', "var src = { d: new Date(0), m: new Map([[1, { x: 1 }]]), a: [1, 2] }; var c = structuredClone(src); return c !== src && c.d.getTime() === 0 && c.m.get(1).x === 1 && c.m.get(1) !== src.m.get(1);");
  t('Builtins', 'Intl.NumberFormat / DateTimeFormat', "return new Intl.NumberFormat('en-US').format(1234567.5) === '1,234,567.5' && typeof new Intl.DateTimeFormat('en-US').format(new Date()) === 'string';");
  t('Builtins', 'Error cause and stack', "var e = new Error('outer', { cause: 'inner' }); return e.cause === 'inner' && e instanceof Error && typeof e.message === 'string';");
  t('Builtins', 'Symbol registry and well-knowns', "return Symbol.for('k') === Symbol.for('k') && typeof Symbol.asyncIterator === 'symbol' && Object.prototype.toString.call(new Map()) === '[object Map]';");
  t('Builtins', 'globalThis', "return typeof globalThis === 'object' && globalThis === window;");

  // ---------- Encoding / URL ----------
  t('Encoding', 'TextEncoder / TextDecoder (UTF-8)', "var b = new TextEncoder().encode('é🚀'); return b.length === 6 && new TextDecoder().decode(b) === 'é🚀';");
  t('Encoding', 'atob / btoa', "return btoa('hello') === 'aGVsbG8=' && atob('aGVsbG8=') === 'hello';");
  t('Encoding', 'encodeURIComponent / decodeURI', "return encodeURIComponent('a b&c/é') === 'a%20b%26c%2F%C3%A9' && decodeURIComponent('%F0%9F%9A%80') === '🚀';");
  t('Encoding', 'URL parsing and resolution', "var u = new URL('../x/y?q=1#h', 'https://a.example/b/c/d'); return u.href === 'https://a.example/b/x/y?q=1#h' && u.hostname === 'a.example' && u.hash === '#h';");
  t('Encoding', 'URLSearchParams', "var p = new URLSearchParams('a=1&b=two&a=3'); p.append('c', 'x y'); return p.getAll('a').length === 2 && p.get('b') === 'two' && p.toString().indexOf('c=x+y') > 0 && [...p].length === 4;");
  t('Encoding', 'crypto.getRandomValues / randomUUID', "var a = crypto.getRandomValues(new Uint8Array(16)); var u = crypto.randomUUID(); return a.length === 16 && /^[0-9a-f-]{36}$/.test(u);");
  t('Encoding', 'Blob, File, FileReader-free text()', "var b = new Blob(['ab', 'c'], { type: 'text/plain' }); return b.size === 3 && b.text().then(s => s === 'abc');");

  // ---------- DOM ----------
  t('DOM', 'createElement, append, textContent', "var d = document.createElement('div'); d.append('a', document.createElement('span')); d.lastChild.textContent = 'b'; return d.textContent === 'ab' && d.childNodes.length === 2;");
  t('DOM', 'querySelector with complex selectors', "var host = document.createElement('div'); host.innerHTML = '<ul><li>1</li><li class=x>2</li><li>3</li></ul>'; return host.querySelector('li:nth-child(2).x').textContent === '2' && host.querySelectorAll('li:not(.x)').length === 2 && host.querySelector('ul > li:last-child').textContent === '3' && host.querySelectorAll(':is(.x, li:first-child)').length === 2;");
  t('DOM', ':has() selector', "var h = document.createElement('div'); h.innerHTML = '<p><b>x</b></p><p>y</p>'; return h.querySelectorAll('p:has(b)').length === 1;");
  t('DOM', 'classList and dataset', "var d = document.createElement('div'); d.classList.add('a', 'b'); d.classList.toggle('a'); d.classList.replace('b', 'c'); d.dataset.fooBar = 'z'; return d.className === 'c' && d.getAttribute('data-foo-bar') === 'z' && d.classList.contains('c');");
  t('DOM', 'innerHTML / outerHTML round trip', "var d = document.createElement('div'); d.innerHTML = '<p id=\"x\">a &amp; b</p><!--c--><br>'; return d.innerHTML === '<p id=\"x\">a &amp; b</p><!--c--><br>' && d.firstChild.outerHTML === '<p id=\"x\">a &amp; b</p>';");
  t('DOM', 'insertAdjacentHTML / Element', "var d = document.createElement('div'); d.innerHTML = '<i></i>'; d.firstChild.insertAdjacentHTML('beforebegin', '<b></b>'); d.insertAdjacentElement('beforeend', document.createElement('u')); return d.innerHTML === '<b></b><i></i><u></u>';");
  t('DOM', 'closest / matches', "var d = document.createElement('section'); d.innerHTML = '<div class=a><span></span></div>'; var s = d.querySelector('span'); return s.closest('.a') === d.firstChild && s.matches('div > span') && s.closest('nope') === null;");
  t('DOM', 'before / after / replaceWith / remove', "var p = document.createElement('div'); var a = document.createElement('a'); p.append(a); a.before('1'); a.after('2'); a.replaceWith(document.createElement('b')); p.firstChild.remove(); return p.innerHTML === '<b></b>2';");
  t('DOM', 'cloneNode deep + attributes', "var d = document.createElement('div'); d.setAttribute('title', 't'); d.innerHTML = '<span>x</span>'; var c = d.cloneNode(true); return c.title === 't' && c.firstChild.textContent === 'x' && c.firstChild !== d.firstChild;");
  t('DOM', 'toggleAttribute / hasAttribute / attributes', "var d = document.createElement('input'); d.toggleAttribute('disabled'); var h = document.createElement('div'); h.hidden = true; var a = h.getAttribute('hidden') === '' && h.hidden; h.hidden = false; return d.disabled === true && d.hasAttribute('disabled') && d.attributes.length === 1 && !d.toggleAttribute('disabled') && a && h.getAttribute('hidden') === null && !h.hidden && ('hidden' in HTMLElement.prototype);");
  t('DOM', '<template> content and DocumentFragment', "var tp = document.createElement('template'); tp.innerHTML = '<li>a</li><li>b</li>'; var f = document.createDocumentFragment(); f.append(tp.content.cloneNode(true)); var tp2 = document.createElement('template'); tp2.innerHTML = '<li hidden=\"[[x]]\">a</li>'; var b = tp2.content.cloneNode(true).firstChild; return tp.content.childNodes.length === 2 && f.childNodes.length === 2 && b.getAttribute('hidden') === '[[x]]' && b.hidden === true;");
  t('DOM', 'TreeWalker', "var d = document.createElement('div'); d.innerHTML = '<p>a<b>b</b></p>c'; var w = document.createTreeWalker(d, NodeFilter.SHOW_TEXT); var s = ''; while (w.nextNode()) s += w.currentNode.data; return s === 'abc';");
  t('DOM', 'Range and Selection exist', "var r = document.createRange(); return typeof r.selectNodeContents === 'function' && typeof window.getSelection === 'function';");
  t('DOM', 'isConnected / contains / compareDocumentPosition', "var d = document.createElement('div'); var was = d.isConnected; document.body.append(d); var now = d.isConnected; d.remove(); return was === false && now === true && document.documentElement.contains(document.body) && (document.head.compareDocumentPosition(document.body) & 4) === 4;");
  t('DOM', 'document properties', "return document.readyState !== 'uninitialized' && document.title === 'Veyra API test page' && document.characterSet.toUpperCase() === 'UTF-8' && document.compatMode === 'CSS1Compat' && document.doctype.name === 'html';");
  t('DOM', 'getElementsByClassName is live', "var d = document.createElement('div'); var live = d.getElementsByClassName('z'); d.innerHTML = '<i class=z></i>'; var ok = live.length === 1; d.innerHTML = '<i class=z></i><b class=z></b>'; var c = d.getElementsByClassName('z'); return ok && live.length === 2 && c[0].tagName === 'I' && c[1].tagName === 'B' && c[0] === c.item(0) && c[9] === undefined;");
  t('DOM', 'MutationObserver', "return new Promise(res => { var d = document.createElement('div'); var mo = new MutationObserver(list => { mo.disconnect(); res(list.length >= 1 && list[0].type === 'childList'); }); mo.observe(d, { childList: true }); d.append('x'); });");
  t('DOM', 'Custom elements', "class XHello extends HTMLElement { connectedCallback(){ this.textContent = 'hi'; } } if (!customElements.get('x-hello-test')) customElements.define('x-hello-test', XHello); var e = document.createElement('x-hello-test'); var fr = document.createDocumentFragment(); fr.appendChild(e); document.body.append(fr); var ok = e.textContent === 'hi' && e instanceof XHello; e.remove(); var tp = document.createElement('template'); tp.innerHTML = '<x-pre-test text=\"kept\"></x-pre-test>'; var pre = tp.content.firstChild; pre.text = 'kept'; class XPre extends HTMLElement { constructor(){ super(); } } if (!customElements.get('x-pre-test')) customElements.define('x-pre-test', XPre); document.body.append(pre); var ok2 = pre.text === 'kept' && pre instanceof XPre; pre.remove(); return ok && ok2;");
  t('DOM', 'Shadow DOM + slots', "var h = document.createElement('div'); h.innerHTML = '<span slot=s>light</span>'; var r = h.attachShadow({ mode: 'open' }); r.innerHTML = '<b><slot name=s></slot></b>'; document.body.append(h); var ok = h.shadowRoot === r && r.querySelector('slot').assignedNodes().length === 1; h.remove(); return ok;");
  t('DOM', 'Form element APIs', "var f = document.getElementById('form-post'); return f.elements.length > 10 && f.elements.name.required && f.querySelector('#p-num').valueAsNumber === 7 && f.querySelector('#p-tel').checkValidity() && !document.getElementById('p-name').checkValidity();");
  t('DOM', 'FormData from a form', "var fd = new FormData(document.getElementById('form-post')); return fd.getAll('features').length === 2 && fd.get('plan') === 'free' && !fd.has('disabled_field') && fd.get('hidden_field') === 'hidden value';");
  t('DOM', 'select / option APIs', "var s = document.getElementById('p-multi'); return s.options.length === 3 && s.selectedOptions.length === 2 && document.getElementById('g-lang').value === 'en';");

  // ---------- Events ----------
  t('Events', 'CustomEvent with detail', "var d = document.createElement('div'); var got; d.addEventListener('ping', e => got = e.detail.n); d.dispatchEvent(new CustomEvent('ping', { detail: { n: 3 } })); return got === 3;");
  t('Events', 'Capture → target → bubble order', "var o = document.createElement('div'), i = document.createElement('span'); o.append(i); document.body.append(o); var log = []; o.addEventListener('click', () => log.push('oc'), true); o.addEventListener('click', () => log.push('ob')); i.addEventListener('click', () => log.push('t')); i.click(); o.remove(); return log.join() === 'oc,t,ob';");
  t('Events', 'stopPropagation / stopImmediatePropagation', "var o = document.createElement('div'), i = document.createElement('span'); o.append(i); var n = 0; o.addEventListener('x', () => n += 10); i.addEventListener('x', e => { e.stopImmediatePropagation(); n++; }); i.addEventListener('x', () => n += 100); i.dispatchEvent(new Event('x', { bubbles: true })); return n === 1;");
  t('Events', 'once and passive options', "var d = document.createElement('div'); var n = 0; d.addEventListener('x', () => n++, { once: true, passive: true }); d.dispatchEvent(new Event('x')); d.dispatchEvent(new Event('x')); return n === 1;");
  t('Events', 'preventDefault and defaultPrevented', "var d = document.createElement('div'); d.addEventListener('x', e => e.preventDefault()); var e = new Event('x', { cancelable: true }); var r = d.dispatchEvent(e); return r === false && e.defaultPrevented;");
  t('Events', 'AbortController removes listeners', "var d = document.createElement('div'); var ac = new AbortController(); var n = 0; d.addEventListener('x', () => n++, { signal: ac.signal }); ac.abort(); d.dispatchEvent(new Event('x')); return n === 0 && ac.signal.aborted;");
  t('Events', 'new EventTarget()', "var et = new EventTarget(); var n = 0; et.addEventListener('y', () => n++); et.dispatchEvent(new Event('y')); return n === 1;");
  t('Events', 'Keyboard / Mouse / Input event constructors', "var k = new KeyboardEvent('keydown', { key: 'a', ctrlKey: true }); var m = new MouseEvent('click', { clientX: 5, button: 0 }); var i = new InputEvent('input', { data: 'z' }); return k.key === 'a' && k.ctrlKey && m.clientX === 5 && i.data === 'z';");
  t('Events', 'Form submit event can be cancelled', "var f = document.createElement('form'); var n = 0; f.addEventListener('submit', e => { n++; e.preventDefault(); }); document.body.append(f); f.requestSubmit ? f.requestSubmit() : f.dispatchEvent(new Event('submit', { cancelable: true })); f.remove(); return n === 1;");
  t('Events', 'DOMContentLoaded already fired or pending', "return document.readyState === 'loading' || document.readyState === 'interactive' || document.readyState === 'complete';");

  // ---------- Timers ----------
  t('Timers', 'Microtasks run before timeouts', "return new Promise(res => { var log = []; setTimeout(() => { log.push('t'); res(log.join() === 'm,q,t'); }, 0); Promise.resolve().then(() => log.push('m')); queueMicrotask(() => log.push('q')); });");
  t('Timers', 'setTimeout ordering by delay', "return new Promise(res => { var log = []; setTimeout(() => log.push(2), 20); setTimeout(() => log.push(1), 5); setTimeout(() => res(log.join() === '1,2'), 60); });");
  t('Timers', 'setInterval + clearInterval', "return new Promise(res => { var n = 0; var id = setInterval(() => { if (++n === 3) { clearInterval(id); setTimeout(() => res(n === 3), 40); } }, 5); });");
  t('Timers', 'requestAnimationFrame timestamp', "return new Promise(res => requestAnimationFrame(ts => res(typeof ts === 'number' && ts >= 0)));");
  t('Timers', 'requestIdleCallback', "return new Promise(res => requestIdleCallback(d => res(typeof d.timeRemaining === 'function')));");
  t('Timers', 'performance.now is monotonic', "var a = performance.now(); for (var i = 0; i < 1e4; i++); var b = performance.now(); return b >= a && typeof performance.timeOrigin === 'number';");

  // ---------- Storage ----------
  t('Storage', 'localStorage', "localStorage.setItem('veyra-test', JSON.stringify({ a: 1 })); var ok = JSON.parse(localStorage.getItem('veyra-test')).a === 1 && localStorage.getItem('nope-key') === null; localStorage.removeItem('veyra-test'); return ok && localStorage.getItem('veyra-test') === null;");
  t('Storage', 'sessionStorage', "sessionStorage.k = 'v'; var ok = sessionStorage.getItem('k') === 'v'; sessionStorage.clear(); return ok && sessionStorage.length === 0;");
  t('Storage', 'document.cookie', "document.cookie = 'js_cookie=hello; path=/'; return document.cookie.indexOf('js_cookie=hello') >= 0;");
  t('Storage', 'indexedDB exists', "return typeof indexedDB === 'object' && typeof indexedDB.open === 'function';");
  t('Storage', 'indexedDB store, index and cursor', "return new Promise(function (resolve) { var name = 'ts-idb-' + Date.now(); var open = indexedDB.open(name, 1); open.onupgradeneeded = function (e) { var s = e.target.result.createObjectStore('s', { keyPath: 'id' }); s.createIndex('by_v', 'v'); }; open.onerror = function () { resolve(false); }; open.onsuccess = function (e) { var db = e.target.result; var tx = db.transaction('s', 'readwrite'); var s = tx.objectStore('s'); s.put({ id: 2, v: 'b' }); s.put({ id: 1, v: 'a' }); s.put({ id: 3, v: 'c' }); tx.onerror = function () { resolve(false); }; tx.oncomplete = function () { var tx2 = db.transaction('s'); var s2 = tx2.objectStore('s'); var all = s2.getAll(); var keys = []; var cur = s2.openCursor(); cur.onsuccess = function () { var c = cur.result; if (!c) { var by = s2.index('by_v').getAll(); by.onsuccess = function () { var ok = all.result.length === 3 && keys.join() === '1,2,3' && by.result.map(function (r) { return r.v; }).join() === 'a,b,c'; db.close(); indexedDB.deleteDatabase(name); resolve(ok); }; return; } keys.push(c.key); c.continue(); }; }; }; });");
  t('Storage', 'indexedDB close and reopen keeps records', "return new Promise(function (resolve) { var name = 'ts-persist-' + Date.now(); var open = indexedDB.open(name, 1); open.onupgradeneeded = function (e) { e.target.result.createObjectStore('s'); }; open.onerror = function () { resolve(false); }; open.onsuccess = function (e) { var db = e.target.result; var tx = db.transaction('s', 'readwrite'); tx.objectStore('s').put('kept', 'k'); tx.oncomplete = function () { db.close(); var again = indexedDB.open(name); again.onerror = function () { resolve(false); }; again.onsuccess = function (e2) { var db2 = e2.target.result; var get = db2.transaction('s').objectStore('s').get('k'); get.onsuccess = function () { var ok = get.result === 'kept'; db2.close(); indexedDB.deleteDatabase(name); resolve(ok); }; }; }; }; });");

  // ---------- Network ----------
  t('Network', 'fetch GET JSON', "return fetch('/api/json?x=1').then(r => r.ok && r.status === 200 && r.headers.get('content-type').indexOf('json') >= 0 ? r.json() : 'FAIL status ' + r.status).then(j => j.query && j.query.x === '1');");
  t('Network', 'fetch POST JSON body', "return fetch('/api/json', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ hi: 'there' }) }).then(r => r.json()).then(j => j.received.value.hi === 'there');");
  t('Network', 'fetch sends custom headers', "return fetch('/api/headers', { headers: { 'X-Veyra-Test': 'yes' } }).then(r => r.json()).then(h => h['x-veyra-test'] === 'yes');");
  // CORS runs against a second loopback host name so these are real
  // cross-origin requests, not a same-origin path dressed up as one.
  t('Network', 'CORS: allowed cross-origin fetch', "var xo = (location.hostname === 'localhost' ? 'http://127.0.0.1:' : 'http://localhost:') + location.port; return fetch(xo + '/api/cors/allowed').then(r => r.text().then(t => r.status === 200 && r.type === 'cors' && t.indexOf('cross-ok') === 0 && r.headers.get('x-cors-secret') === 'visible'));");
  t('Network', 'CORS: blocked without ACAO is TypeError', "var xo = (location.hostname === 'localhost' ? 'http://127.0.0.1:' : 'http://localhost:') + location.port; return fetch(xo + '/api/cors/blocked').then(() => 'FAIL body was readable', e => e.name === 'TypeError');");
  t('Network', 'CORS: preflight allows POST + custom header', "var xo = (location.hostname === 'localhost' ? 'http://127.0.0.1:' : 'http://localhost:') + location.port; return fetch(xo + '/api/cors/preflight', { method: 'POST', headers: { 'X-Cors-Test': '1' }, body: 'x' }).then(r => r.text()).then(t => t === 'preflight-ok');");
  t('Network', 'CORS: blocked preflight stops the request', "var xo = (location.hostname === 'localhost' ? 'http://127.0.0.1:' : 'http://localhost:') + location.port; return fetch(xo + '/api/cors/preflight-blocked', { method: 'POST', headers: { 'X-Cors-Test': '1' }, body: 'x' }).then(() => 'FAIL request was sent', e => e.name === 'TypeError');");
  t('Network', 'CORS: redirect follows and is checked', "var xo = (location.hostname === 'localhost' ? 'http://127.0.0.1:' : 'http://localhost:') + location.port; return fetch(xo + '/api/cors/redirect').then(r => r.text()).then(t => t.indexOf('cross-ok') === 0);");
  t('Network', 'CORS: cross-origin redirect keeps page Origin', "var xo = (location.hostname === 'localhost' ? 'http://127.0.0.1:' : 'http://localhost:') + location.port; return fetch(xo + '/api/cors/redirect-cross').then(r => r.text()).then(t => t === 'cross-ok ' + location.origin);");
  t('Network', 'CORS: no-cors response is opaque', "var xo = (location.hostname === 'localhost' ? 'http://127.0.0.1:' : 'http://localhost:') + location.port; return fetch(xo + '/api/cors/allowed', { mode: 'no-cors' }).then(r => r.type === 'opaque' && r.status === 0 && r.headers.get('x-cors-secret') === null);");
  t('Network', 'CORS: same-origin mode rejects a cross-origin URL', "var xo = (location.hostname === 'localhost' ? 'http://127.0.0.1:' : 'http://localhost:') + location.port; return fetch(xo + '/api/cors/allowed', { mode: 'same-origin' }).then(() => 'FAIL request was sent', e => e.name === 'TypeError');");
  t('Network', 'CORS: credentials require ACAC', "var xo = (location.hostname === 'localhost' ? 'http://127.0.0.1:' : 'http://localhost:') + location.port; return fetch(xo + '/api/cors/credentials-blocked', { credentials: 'include' }).then(() => 'FAIL body was readable', e => e.name === 'TypeError');");
  t('Network', 'fetch follows redirects', "return fetch('/api/redirect/3').then(r => r.redirected && r.url.indexOf('redirected=1') > 0 ? true : 'FAIL redirected=' + r.redirected + ' url=' + r.url);");
  t('Network', 'fetch gzip + deflate bodies', "return Promise.all([fetch('/api/gzip').then(r => r.json()), fetch('/api/deflate').then(r => r.json())]).then(([g, d]) => g.encoding === 'gzip' && d.encoding === 'deflate');");
  t('Network', 'fetch chunked body', "return fetch('/api/chunked').then(r => r.text()).then(t => t === 'chunk0;chunk1;chunk2;chunk3;chunk4;end' || 'FAIL ' + t);");
  t('Network', 'fetch 404 resolves with ok=false', "return fetch('/api/status/404').then(r => !r.ok && r.status === 404);");
  t('Network', 'fetch FormData (multipart)', "var fd = new FormData(); fd.append('a', '1'); fd.append('f', new Blob(['xyz']), 'f.txt'); return fetch('/api/json', { method: 'POST', body: fd }).then(r => r.json()).then(j => j.received.kind === 'multipart' && j.received.parts.length === 2);");
  t('Network', 'fetch URLSearchParams body', "return fetch('/api/json', { method: 'POST', body: new URLSearchParams({ q: 'a b' }) }).then(r => r.json()).then(j => j.received.kind === 'urlencoded' && j.received.fields[0][1] === 'a b');");
  t('Network', 'Headers object', "var h = new Headers({ 'X-A': '1' }); h.append('x-a', '2'); return h.get('x-a') === '1, 2' && h.has('X-A') && [...h].length === 1;");
  t('Network', 'Response / Request constructors', "var r = new Response('{\"a\":1}', { status: 201, headers: { 'Content-Type': 'application/json' } }); var q = new Request('/x', { method: 'POST' }); var p = new Request('/api/json', { method: 'POST', body: '{\"n\":1}', headers: { 'Content-Type': 'application/json' } }); p.method = 'GET'; p.url = 'http://example.invalid/'; var b = new Request('/api/json', { method: 'GET' }); var c = new Request(b, { method: 'POST' }); return r.status === 201 && q.method === 'POST' && c.method === 'POST' && b.method === 'GET' && Promise.all([r.json(), fetch(p).then(x => x.json())]).then(a => a[0].a === 1 && a[1].received && a[1].received.value && a[1].received.value.n === 1);");
  t('Network', 'fetch abort with AbortController', "var ac = new AbortController(); var p = fetch('/api/slow?ms=2000', { signal: ac.signal }).then(() => 'FAIL not aborted', e => e.name === 'AbortError'); ac.abort(); return p;");
  t('Network', 'XMLHttpRequest GET', "return new Promise(res => { var x = new XMLHttpRequest(); x.open('GET', '/api/json?xhr=1'); x.onload = () => res(x.status === 200 && JSON.parse(x.responseText).query.xhr === '1'); x.onerror = () => res('FAIL onerror'); x.send(); });");
  t('Network', 'XMLHttpRequest POST + responseType json', "return new Promise(res => { var x = new XMLHttpRequest(); x.open('POST', '/api/json'); x.setRequestHeader('Content-Type', 'application/json'); x.responseType = 'json'; x.onload = () => res(x.response && x.response.received.value.n === 1); x.onerror = () => res('FAIL onerror'); x.send('{\"n\":1}'); });");
  t('Network', 'Server Set-Cookie reaches document.cookie', "return fetch('/api/set-cookie').then(() => document.cookie.indexOf('server_cookie=') >= 0 && document.cookie.indexOf('http_only') < 0);");
  t('Network', 'Cookies are sent back to the server', "document.cookie = 'roundtrip=1; path=/'; return fetch('/api/cookies').then(r => r.json()).then(c => c.roundtrip === '1');");
  t('Network', 'URL.createObjectURL(Blob)', "var u = URL.createObjectURL(new Blob(['x'])); return u.indexOf('blob:') === 0;");
  t('Network', 'WebSocket / EventSource exist', "return typeof WebSocket === 'function' && typeof EventSource === 'function';");
  t('Network', 'navigator.sendBeacon', "return navigator.sendBeacon('/api/json', 'beacon') === true;");

  // ---------- Layout / CSSOM ----------
  t('CSSOM', 'getComputedStyle values', "var cs = getComputedStyle(document.querySelector('.flex-demo')); return cs.display === 'flex' && cs.justifyContent === 'space-between';");
  t('CSSOM', 'Computed custom property', "return getComputedStyle(document.documentElement).getPropertyValue('--accent').trim() === '#5b4dff';");
  t('CSSOM', 'Computed color in rgb()', "var d = document.createElement('div'); d.style.color = '#ff0000'; document.body.append(d); var c = getComputedStyle(d).color; d.remove(); return c === 'rgb(255, 0, 0)' || 'FAIL ' + c;");
  t('CSSOM', 'element.style + setProperty', "var d = document.createElement('div'); d.style.setProperty('--x', '5px'); d.style.marginTop = '3px'; return d.style.getPropertyValue('--x') === '5px' && d.style.cssText.indexOf('margin-top: 3px') >= 0;");
  t('CSSOM', 'CSS.supports / CSS.escape', "return CSS.supports('display', 'grid') && CSS.supports('(display: flex)') && !CSS.supports('display', 'nonsense') && CSS.escape('a.b') === 'a\\\\.b';");
  t('CSSOM', 'document.styleSheets + insertRule', "var s = document.createElement('style'); document.head.append(s); s.sheet.insertRule('.zz-test { color: red; }', 0); var ok = s.sheet.cssRules.length === 1 && document.styleSheets.length >= 2; s.remove(); return ok;");
  t('CSSOM', 'matchMedia', "var m = matchMedia('(min-width: 1px)'); return m.matches && typeof m.addEventListener === 'function' && !matchMedia('(max-width: 1px)').matches;");
  t('CSSOM', 'Modern color spaces (hwb/lab/p3)', "function px(c){var cv=document.createElement('canvas');cv.width=cv.height=1;var x=cv.getContext('2d');x.fillStyle=c;x.fillRect(0,0,1,1);return Array.from(x.getImageData(0,0,1,1).data);} var cases=[['hwb(0 20% 40%)',[153,51,51]],['lab(50% 40 30)',[187,88,70]],['color(display-p3 0.5 0.4 0.3)',[132,101,73]]]; for (var i=0;i<cases.length;i++){var d=document.createElement('div');d.style.color=cases[i][0];document.body.append(d);var c=px(getComputedStyle(d).color);d.remove();var e=cases[i][1];if(Math.abs(c[0]-e[0])>3||Math.abs(c[1]-e[1])>3||Math.abs(c[2]-e[2])>3)return 'FAIL '+cases[i][0]+' -> '+c;} return true;");
  t('CSSOM', 'Relative color syntax + calc', "function px(c){var cv=document.createElement('canvas');cv.width=cv.height=1;var x=cv.getContext('2d');x.fillStyle=c;x.fillRect(0,0,1,1);return Array.from(x.getImageData(0,0,1,1).data);} var cases=[['rgb(from red calc(r - 255) calc(g + 255) b)',[0,255,0]],['hsl(from red calc(h + 120) s l)',[0,255,0]],['hwb(from red h 25% 25%)',[191,64,64]]]; for (var i=0;i<cases.length;i++){var d=document.createElement('div');d.style.color=cases[i][0];document.body.append(d);var c=px(getComputedStyle(d).color);d.remove();var e=cases[i][1];if(Math.abs(c[0]-e[0])>3||Math.abs(c[1]-e[1])>3||Math.abs(c[2]-e[2])>3)return 'FAIL '+cases[i][0]+' -> '+c;} return true;");
  t('CSSOM', 'CSS.supports modern colors + gradients', "return CSS.supports('color', 'hwb(120 20% 30%)') && CSS.supports('color', 'rgb(from red r g b)') && CSS.supports('color', 'oklch(from red l c h / 50%)') && CSS.supports('background-image', 'linear-gradient(in oklch, red, blue)') && CSS.supports('background-image', 'radial-gradient(in lab, red, blue)') && CSS.supports('background-image', 'conic-gradient(in hsl longer hue, red, blue)');");
  t('Layout', 'getBoundingClientRect', "var r = document.querySelector('.calc').getBoundingClientRect(); var p = document.querySelector('.calc').parentNode.getBoundingClientRect(); return r.width > 50 && Math.abs((p.width - 22 - 40) - r.width) < 2 || 'FAIL ' + r.width + ' vs ' + p.width;");
  t('Layout', 'offset / client / scroll sizes', "var b = document.querySelector('.box') || document.querySelector('.opacity'); return b.offsetWidth === 80 && b.clientHeight === 30 && document.documentElement.scrollHeight > window.innerHeight;");
  t('Layout', 'getClientRects for inline text', "var s = document.querySelector('.pseudo'); return s.getClientRects().length >= 1;");
  t('Layout', 'Flex item sizes (1:2:1)', "var k = document.querySelectorAll('.flex-demo div'); var a = k[0].getBoundingClientRect().width, b = k[1].getBoundingClientRect().width; return Math.abs(b - 2 * a) < 2 || 'FAIL ' + a + ' / ' + b;");
  t('Layout', 'Grid row span height', "var g = document.querySelector('.grid-demo div'); return Math.abs(g.getBoundingClientRect().height - 44) < 2 || 'FAIL ' + g.getBoundingClientRect().height;");
  t('Layout', 'Transform does not change offsetWidth', "return document.querySelector('.transform').offsetWidth === 50;");
  t('Layout', 'scrollTo / scrollY', "var y = window.scrollY; window.scrollTo(0, 50); var ok = typeof window.scrollY === 'number'; window.scrollTo(0, y); return ok;");
  t('Layout', 'IntersectionObserver fires', "return new Promise(res => { var io = new IntersectionObserver(es => { io.disconnect(); res(es.length > 0 && typeof es[0].isIntersecting === 'boolean'); }); io.observe(document.body); });");
  t('Layout', 'ResizeObserver fires', "return new Promise(res => { var ro = new ResizeObserver(es => { ro.disconnect(); res(es.length > 0 && es[0].contentRect.width > 0); }); ro.observe(document.body); });");

  // ---------- Window / Navigator ----------
  t('Window', 'history.pushState / replaceState', "var before = location.pathname + location.search; history.pushState({ s: 1 }, '', '?pushed=1'); var ok = location.search === '?pushed=1' && history.state.s === 1; history.replaceState(null, '', before); return ok && location.search === '';");
  t('Window', 'location fields', "return location.protocol.indexOf('http') === 0 && location.host.length > 0 && location.origin === location.protocol + '//' + location.host;");
  t('Window', 'navigator basics', "return typeof navigator.userAgent === 'string' && navigator.language.length >= 2 && typeof navigator.onLine === 'boolean' && navigator.cookieEnabled === true;");
  t('Window', 'innerWidth / devicePixelRatio / screen', "return innerWidth > 0 && innerHeight > 0 && devicePixelRatio >= 1 && screen.width > 0;");
  t('Window', 'console methods', "return ['log', 'warn', 'error', 'info', 'debug', 'table', 'group', 'groupEnd', 'time', 'timeEnd'].every(k => typeof console[k] === 'function');");
  t('Window', 'window.onerror catches thrown errors', "return new Promise(res => { var prev = window.onerror; window.onerror = function (msg) { window.onerror = prev; res(String(msg).indexOf('boom-test') >= 0); return true; }; setTimeout(() => { throw new Error('boom-test'); }, 0); setTimeout(() => res('FAIL not called'), 300); });");
  t('Window', 'unhandledrejection event', "return new Promise(res => { function h(e){ if (e.reason === 'rej-test') { e.preventDefault(); window.removeEventListener('unhandledrejection', h); res(true); } } window.addEventListener('unhandledrejection', h); Promise.reject('rej-test'); setTimeout(() => res('FAIL not fired'), 300); });");
  t('Window', 'postMessage to self', "return new Promise(res => { function h(e){ if (e.data && e.data.veyra) { removeEventListener('message', h); res(e.data.veyra === 1); } } addEventListener('message', h); postMessage({ veyra: 1 }, '*'); setTimeout(() => res('FAIL no message'), 300); });");
  t('Window', 'Clipboard API exists', "return !!(navigator.clipboard && typeof navigator.clipboard.writeText === 'function');");

  // ---------- Graphics / media (expected gaps) ----------
  t('Graphics', 'Canvas 2D context', "var c = document.createElement('canvas'); var x = c.getContext('2d'); if (!x) return 'FAIL getContext returned null'; x.fillStyle = 'red'; x.fillRect(0, 0, 1, 1); return x.getImageData(0, 0, 1, 1).data[0] === 255;");
  t('Graphics', 'WebGL context', "var c = document.createElement('canvas'); return !!(c.getContext('webgl2') || c.getContext('webgl')) || 'FAIL no WebGL';");
  t('Graphics', 'Image() load event + naturalWidth', "return new Promise(res => { var i = new Image(); i.onload = () => res(i.naturalWidth === 2 && i.complete); i.onerror = () => res('FAIL onerror'); i.src = '/img/pixel.png'; setTimeout(() => res('FAIL timeout'), 3000); });");
  t('Graphics', 'Broken image fires error', "return new Promise(res => { var i = new Image(); i.onerror = () => res(true); i.onload = () => res('FAIL loaded'); i.src = '/img/missing.png'; setTimeout(() => res('FAIL no event'), 3000); });");
  t('Graphics', 'Audio / video canPlayType', "return typeof document.createElement('video').canPlayType === 'function' && typeof Audio === 'function';");
  t('Graphics', 'Web Workers', "return typeof Worker === 'function' || 'FAIL no Worker';");

  // ---------------- harness ----------------
  var TIMEOUT = 4000;
  var tbody = document.querySelector('#results tbody');
  var statusEl = document.getElementById('status');
  var results = [];
  window.__veyraResults = { done: false, pass: 0, fail: 0, total: 0, failures: [] };

  function el(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined) e.appendChild(document.createTextNode(text));
    return e;
  }

  function render(cat, name, result, msg) {
    var tr = el('tr', result);
    tr.appendChild(el('th', '', name));
    tr.appendChild(el('td', 'res', result));
    tr.appendChild(el('td', 'msg', msg || ''));
    tbody.appendChild(tr);
  }

  function update() {
    var r = window.__veyraResults;
    document.getElementById('n-pass').textContent = r.pass;
    document.getElementById('n-fail').textContent = r.fail;
    document.getElementById('n-total').textContent = r.total + ' / ' + T.length;
    var pct = r.total ? Math.round(r.pass * 100 / r.total) : 0;
    document.getElementById('n-score').textContent = pct + '%';
    document.getElementById('score-bar').style.width = pct + '%';
  }

  function verdict(v) {
    if (v === true) return ['PASS', ''];
    if (typeof v === 'string' && v.indexOf('FAIL') === 0) return ['FAIL', v.replace(/^FAIL:?\s*/, '')];
    if (v) return ['PASS', ''];
    return ['FAIL', 'returned ' + String(v)];
  }

  function describe(e) {
    if (!e) return String(e);
    return (e.name ? e.name + ': ' : '') + (e.message !== undefined ? e.message : String(e));
  }

  function runOne(i, lastCat, done) {
    if (i >= T.length) return done();
    var cat = T[i][0], name = T[i][1], body = T[i][2];
    if (cat !== lastCat) {
      var head = el('tr', 'cat-head');
      var td = el('td', '', cat);
      td.setAttribute('colspan', '3');
      head.appendChild(td);
      tbody.appendChild(head);
    }
    var finished = false;
    function finish(result, msg) {
      if (finished) return;
      finished = true;
      var r = window.__veyraResults;
      r.total++;
      if (result === 'PASS') r.pass++;
      else { r.fail++; r.failures.push(cat + ' / ' + name + ': ' + result + (msg ? ' (' + msg + ')' : '')); }
      results.push([cat, name, result, msg]);
      render(cat, name, result, msg);
      update();
      // Yield between tests so timers and rendering keep moving.
      setTimeout(function () { runOne(i + 1, cat, done); }, 0);
    }
    var fn;
    try {
      fn = new Function(body);
    } catch (e) {
      return finish('ERROR', 'parse: ' + describe(e));
    }
    try {
      var v = fn.call(window);
      if (v && typeof v.then === 'function') {
        var timer = setTimeout(function () { finish('TIMEOUT', 'no result after ' + TIMEOUT + ' ms'); }, TIMEOUT);
        v.then(function (x) { clearTimeout(timer); var d = verdict(x); finish(d[0], d[1]); },
               function (e) { clearTimeout(timer); finish('ERROR', describe(e)); });
      } else {
        var d = verdict(v);
        finish(d[0], d[1]);
      }
    } catch (e) {
      finish('ERROR', describe(e));
    }
  }

  function runAll() {
    while (tbody.firstChild) tbody.removeChild(tbody.firstChild);
    results = [];
    window.__veyraResults = { done: false, pass: 0, fail: 0, total: 0, failures: [] };
    update();
    statusEl.textContent = 'Running ' + T.length + ' tests…';
    var t0 = Date.now();
    runOne(0, null, function () {
      var r = window.__veyraResults;
      r.done = true;
      statusEl.textContent = 'Finished ' + r.total + ' tests in ' + (Date.now() - t0) + ' ms: ' + r.pass + ' passed, ' + r.fail + ' failed.';
      document.title = 'Veyra API test page';
      if (window.console && console.log) console.log('VEYRA-RESULTS ' + JSON.stringify(r));
    });
  }

  function filter(onlyFailed) {
    var rows = tbody.getElementsByTagName('tr');
    for (var i = 0; i < rows.length; i++) {
      var c = rows[i].className;
      rows[i].style.display = onlyFailed && (c === 'PASS' || c === 'cat-head') ? 'none' : '';
    }
    document.getElementById('filter-label').textContent = onlyFailed ? 'failures' : 'all';
  }

  document.getElementById('ua').textContent = navigator.userAgent;
  document.getElementById('show-all').addEventListener('click', function () { filter(false); });
  document.getElementById('show-failed').addEventListener('click', function () { filter(true); });
  document.getElementById('rerun').addEventListener('click', runAll);
  window.__veyraRunTests = runAll;
  runAll();
})();

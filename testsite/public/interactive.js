// Hand-driven demos: clicks, typing, tabs, modal, timers, live form events.
(function () {
  'use strict';
  var $ = function (s) { return document.querySelector(s); };
  var count = 0;
  function setCount(n) { count = n; $('#count').textContent = String(n); }
  $('#inc').addEventListener('click', function () { setCount(count + 1); });
  $('#dec').addEventListener('click', function () { setCount(count - 1); });

  $('#mirror-in').addEventListener('input', function (e) {
    $('#mirror-out').textContent = e.target.value;
    $('#mirror-len').textContent = '(' + e.target.value.length + ' chars)';
  });

  var log = $('#log');
  function addLog(text) {
    var line = document.createElement('div');
    line.textContent = new Date().toISOString().slice(11, 23) + '  ' + text;
    log.insertBefore(line, log.firstChild);
    while (log.childNodes.length > 40) log.removeChild(log.lastChild);
  }
  document.addEventListener('keydown', function (e) { addLog('keydown key=' + JSON.stringify(e.key) + ' code=' + e.code + (e.ctrlKey ? ' +ctrl' : '') + (e.shiftKey ? ' +shift' : '') + (e.repeat ? ' (repeat)' : '')); });
  document.addEventListener('click', function (e) { addLog('click on <' + e.target.tagName.toLowerCase() + '> at ' + e.clientX + ',' + e.clientY); });
  document.addEventListener('focusin', function (e) { addLog('focus ' + e.target.tagName.toLowerCase() + (e.target.id ? '#' + e.target.id : '')); });
  window.addEventListener('scroll', function () { addLog('scroll y=' + Math.round(window.scrollY)); }, { passive: true });
  window.addEventListener('resize', function () { addLog('resize ' + innerWidth + 'x' + innerHeight); });
  window.addEventListener('hashchange', function () { addLog('hashchange ' + location.hash); });

  var tabs = document.querySelectorAll('.tabs button');
  Array.prototype.forEach.call(tabs, function (b) {
    b.addEventListener('click', function () {
      Array.prototype.forEach.call(tabs, function (x) { x.classList.toggle('on', x === b); });
      Array.prototype.forEach.call(document.querySelectorAll('.tab-panel'), function (p) { p.classList.toggle('on', p.id === b.dataset.tab); });
    });
  });

  $('#open-modal').addEventListener('click', function () { $('#modal').classList.add('open'); });
  $('#close-modal').addEventListener('click', function () { $('#modal').classList.remove('open'); });
  $('#modal').addEventListener('click', function (e) { if (e.target === e.currentTarget) e.currentTarget.classList.remove('open'); });
  document.addEventListener('keydown', function (e) { if (e.key === 'Escape') $('#modal').classList.remove('open'); });

  function tick() { $('#clock').textContent = new Date().toLocaleTimeString(); }
  tick();
  setInterval(tick, 1000);
  var frames = 0;
  (function frame() { frames++; if (frames % 10 === 0) $('#frames').textContent = String(frames); if (frames < 600) requestAnimationFrame(frame); })();

  var range = $('#p-range');
  range.addEventListener('input', function () { $('#p-range-out').textContent = range.value; });
  var live = $('#form-live');
  var post = $('#form-post');
  post.addEventListener('input', function (e) { live.textContent = 'input: ' + (e.target.name || e.target.id) + ' = ' + JSON.stringify(e.target.type === 'checkbox' ? e.target.checked : e.target.value); });
  post.addEventListener('change', function (e) { live.textContent = 'change: ' + (e.target.name || e.target.id) + ' = ' + JSON.stringify(e.target.type === 'checkbox' ? e.target.checked : e.target.value); });
  post.addEventListener('reset', function () { live.textContent = 'reset event fired'; });

  $('#form-js').addEventListener('submit', function (e) {
    e.preventDefault();
    var out = $('#form-js-out');
    out.textContent = 'sending…';
    fetch('/api/json', { method: 'POST', body: new FormData(e.target) })
      .then(function (r) { return r.json(); })
      .then(function (j) { out.textContent = JSON.stringify(j, null, 2); })
      .catch(function (err) { out.textContent = 'error: ' + err; });
  });
})();

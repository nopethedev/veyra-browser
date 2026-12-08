// Veyra API test site. No dependencies: node server.js
'use strict';
const http = require('http');
const zlib = require('zlib');
const fs = require('fs');
const path = require('path');

const PORT = Number(process.env.SERVER_PORT || process.env.PORT || 7013);
const PUB = path.join(__dirname, 'public');

const TYPES = {
  '.html': 'text/html; charset=utf-8', '.css': 'text/css; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8', '.svg': 'image/svg+xml', '.json': 'application/json',
};

// Tiny binary images, decoded from base64 so the project stays text-only.
const IMAGES = {
  // 2x2 PNG (red, green / blue, white)
  'pixel.png': ['image/png', 'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAFklEQVR4nGP4z8DAsICBkYHh////DAAbnwSeV1P3pgAAAABJRU5ErkJggg=='],
  // 10x10 gray up-arrow GIF (the Hacker News vote arrow)
  'arrow.gif': ['image/gif', 'R0lGODlhCgAKAIEAAP///5mZmQAAAAAAACH5BAEAAAAALAAAAAAKAAoAAAghAAEIHEiwoMGBAQIcTJjQIEOFBB82FCiRIYCKDw9qLBgQADs='],
};

function send(res, status, type, body, extra) {
  const headers = Object.assign({ 'Content-Type': type, 'Cache-Control': 'no-store' }, extra || {});
  res.writeHead(status, headers);
  res.end(body);
}

function json(res, obj, status, extra) {
  send(res, status || 200, 'application/json', JSON.stringify(obj, null, 2), extra);
}

function cookies(req) {
  const out = {};
  (req.headers.cookie || '').split(';').forEach(function (p) {
    const i = p.indexOf('=');
    if (i > 0) out[p.slice(0, i).trim()] = decodeURIComponent(p.slice(i + 1).trim());
  });
  return out;
}

function readBody(req) {
  return new Promise(function (resolve) {
    const chunks = [];
    req.on('data', function (c) { chunks.push(c); });
    req.on('end', function () { resolve(Buffer.concat(chunks)); });
  });
}

function parseMultipart(buf, ctype) {
  const m = /boundary=(?:"([^"]+)"|([^;]+))/i.exec(ctype || '');
  if (!m) return [];
  const boundary = '--' + (m[1] || m[2]);
  const text = buf.toString('latin1');
  return text.split(boundary).slice(1, -1).map(function (part) {
    const split = part.indexOf('\r\n\r\n');
    const head = part.slice(0, split);
    const body = part.slice(split + 4, part.length - 2);
    const name = (/name="([^"]*)"/i.exec(head) || [])[1];
    const filename = (/filename="([^"]*)"/i.exec(head) || [])[1];
    const type = (/content-type:\s*([^\r\n]+)/i.exec(head) || [])[1];
    return filename !== undefined
      ? { name: name, filename: filename, type: type, size: Buffer.byteLength(body, 'latin1') }
      : { name: name, value: Buffer.from(body, 'latin1').toString('utf8') };
  });
}

function parseBody(buf, ctype) {
  ctype = ctype || '';
  if (/multipart\/form-data/i.test(ctype)) return { kind: 'multipart', parts: parseMultipart(buf, ctype) };
  const text = buf.toString('utf8');
  if (/application\/x-www-form-urlencoded/i.test(ctype)) {
    const fields = [];
    new URLSearchParams(text).forEach(function (v, k) { fields.push([k, v]); });
    return { kind: 'urlencoded', fields: fields };
  }
  if (/json/i.test(ctype)) {
    try { return { kind: 'json', value: JSON.parse(text) }; } catch (e) { return { kind: 'json-invalid', raw: text }; }
  }
  return { kind: 'text', raw: text.slice(0, 4000) };
}

function esc(s) {
  return String(s).replace(/[&<>"]/g, function (c) { return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]; });
}

function echoPage(req, url, parsed) {
  const rows = function (pairs) {
    return pairs.map(function (p) { return '<tr><th>' + esc(p[0]) + '</th><td>' + esc(p[1]) + '</td></tr>'; }).join('');
  };
  const query = [];
  url.searchParams.forEach(function (v, k) { query.push([k, v]); });
  let bodyHtml = '<p class="muted">No body.</p>';
  if (parsed) {
    if (parsed.kind === 'urlencoded') bodyHtml = '<table>' + rows(parsed.fields) + '</table>';
    else if (parsed.kind === 'multipart') bodyHtml = '<table>' + rows(parsed.parts.map(function (p) {
      return [p.name, p.filename !== undefined ? 'file "' + p.filename + '" (' + (p.type || '?') + ', ' + p.size + ' bytes)' : p.value];
    })) + '</table>';
    else bodyHtml = '<pre>' + esc(JSON.stringify(parsed, null, 2)) + '</pre>';
  }
  return '<!doctype html><html><head><meta charset="utf-8"><title>Echo: ' + esc(req.method) + '</title>' +
    '<link rel="stylesheet" href="/style.css"></head><body><main class="wrap">' +
    '<h1>Form received <span class="pill">' + esc(req.method) + '</span></h1>' +
    '<p id="echo-summary">method=' + esc(req.method) + ' path=' + esc(url.pathname) +
    ' query=' + query.length + ' body=' + esc(parsed ? parsed.kind : 'none') + '</p>' +
    '<section class="card"><h2>Query string</h2>' + (query.length ? '<table>' + rows(query) + '</table>' : '<p class="muted">Empty.</p>') + '</section>' +
    '<section class="card"><h2>Body' + (parsed ? ' (' + esc(parsed.kind) + ')' : '') + '</h2>' + bodyHtml + '</section>' +
    '<section class="card"><h2>Request headers</h2><table>' + rows(Object.entries(req.headers)) + '</table></section>' +
    '<p><a href="/#forms">Back to the test page</a></p></main></body></html>';
}

const server = http.createServer(async function (req, res) {
  const url = new URL(req.url, 'http://localhost');
  const p = url.pathname;
  try {
    if (p === '/echo') {
      const buf = await readBody(req);
      const parsed = buf.length ? parseBody(buf, req.headers['content-type']) : null;
      return send(res, 200, 'text/html; charset=utf-8', echoPage(req, url, parsed));
    }
    if (p === '/api/json') {
      if (req.method === 'POST') {
        const buf = await readBody(req);
        return json(res, { method: 'POST', received: parseBody(buf, req.headers['content-type']) });
      }
      return json(res, { ok: true, method: req.method, query: Object.fromEntries(url.searchParams), time: Date.now() });
    }
    if (p === '/api/headers') return json(res, req.headers);
    // CORS cases. The page is served from `localhost`, so these absolute
    // `127.0.0.1` URLs are cross-origin even though the process is the same.
    if (p === '/api/cors/allowed') {
      const origin = req.headers.origin || '';
      return send(res, 200, 'text/plain', 'cross-ok ' + origin, {
        'Access-Control-Allow-Origin': origin,
        'Access-Control-Expose-Headers': 'X-Cors-Secret',
        'X-Cors-Secret': 'visible',
      });
    }
    if (p === '/api/cors/blocked') return send(res, 200, 'text/plain', 'must-not-be-readable');
    if (p === '/api/cors/preflight' || p === '/api/cors/preflight-blocked') {
      const origin = req.headers.origin || '';
      if (req.method === 'OPTIONS') {
        const blocked = p.endsWith('preflight-blocked');
        res.writeHead(204, {
          'Access-Control-Allow-Origin': origin,
          'Access-Control-Allow-Methods': blocked ? 'GET' : 'POST',
          'Access-Control-Allow-Headers': 'x-cors-test',
          'Access-Control-Allow-Credentials': 'true',
        });
        return res.end();
      }
      // If a blocked preflight is skipped, this 500 makes the test fail loudly.
      if (p.endsWith('preflight-blocked')) return send(res, 500, 'text/plain', 'preflight was skipped');
      return send(res, 200, 'text/plain', 'preflight-ok', {
        'Access-Control-Allow-Origin': origin,
        'Access-Control-Allow-Credentials': 'true',
      });
    }
    if (p === '/api/cors/redirect') {
      const origin = req.headers.origin || '';
      res.writeHead(302, { Location: '/api/cors/allowed', 'Access-Control-Allow-Origin': origin });
      return res.end();
    }
    if (p === '/api/cors/redirect-cross') {
      const origin = req.headers.origin || '';
      // Keep the final hop cross-origin from the page whichever loopback name
      // the suite runs under, so the Origin header is observable there too.
      const host = origin.indexOf('//localhost') === 0 ? '127.0.0.1' : 'localhost';
      res.writeHead(302, {
        Location: 'http://' + host + ':' + PORT + '/api/cors/allowed',
        'Access-Control-Allow-Origin': origin,
      });
      return res.end();
    }
    if (p === '/api/cors/credentials') {
      const origin = req.headers.origin || '';
      return send(res, 200, 'text/plain', 'credentials-ok', {
        'Access-Control-Allow-Origin': origin,
        'Access-Control-Allow-Credentials': 'true',
      });
    }
    if (p === '/api/cors/credentials-blocked') {
      const origin = req.headers.origin || '';
      return send(res, 200, 'text/plain', 'must-not-be-readable', {
        'Access-Control-Allow-Origin': origin,
      });
    }
    if (p === '/api/cookies') return json(res, cookies(req));
    if (p === '/api/set-cookie') {
      return json(res, { set: true }, 200, { 'Set-Cookie': ['server_cookie=veyra' + Date.now() % 1000 + '; Path=/', 'http_only=secret; Path=/; HttpOnly'] });
    }
    if (p.indexOf('/api/redirect/') === 0) {
      const n = parseInt(p.slice('/api/redirect/'.length), 10) || 0;
      const to = n > 1 ? '/api/redirect/' + (n - 1) : '/api/json?redirected=1';
      res.writeHead(n % 2 ? 302 : 301, { Location: to });
      return res.end();
    }
    if (p.indexOf('/api/status/') === 0) {
      const code = parseInt(p.slice('/api/status/'.length), 10) || 200;
      return json(res, { status: code }, code);
    }
    if (p === '/api/gzip' || p === '/api/deflate') {
      const body = JSON.stringify({ encoding: p.slice(5), text: 'compressed '.repeat(50).trim() });
      const gz = p === '/api/gzip';
      const out = gz ? zlib.gzipSync(body) : zlib.deflateSync(body);
      return send(res, 200, 'application/json', out, { 'Content-Encoding': gz ? 'gzip' : 'deflate' });
    }
    if (p === '/api/chunked') {
      res.writeHead(200, { 'Content-Type': 'text/plain; charset=utf-8', 'Cache-Control': 'no-store' });
      let i = 0;
      const t = setInterval(function () {
        res.write('chunk' + i + ';');
        if (++i === 5) { clearInterval(t); res.end('end'); }
      }, 20);
      return;
    }
    if (p === '/api/slow') {
      const ms = Math.min(parseInt(url.searchParams.get('ms') || '500', 10), 10000);
      return setTimeout(function () { json(res, { waited: ms }); }, ms);
    }
    if (p.indexOf('/img/') === 0 && IMAGES[p.slice(5)]) {
      const img = IMAGES[p.slice(5)];
      return send(res, 200, img[0], Buffer.from(img[1], 'base64'), { 'Cache-Control': 'max-age=3600' });
    }
    let file = p === '/' ? '/index.html' : p;
    file = path.normalize(path.join(PUB, file));
    if (file.indexOf(PUB) !== 0) return send(res, 403, 'text/plain', 'forbidden');
    fs.readFile(file, function (err, data) {
      if (err) return send(res, 404, 'text/html; charset=utf-8', '<!doctype html><h1>404</h1><p>' + esc(p) + ' not found. <a href="/">Home</a></p>');
      // `?mask=text` keeps every box in the same place but makes glyphs
      // invisible, so the screenshot harness can measure how much of a diff is
      // text rasterisation rather than layout.
      if (p === '/' && url.searchParams.get('mask') === 'text' && /html/.test(TYPES[path.extname(file)] || '')) {
        data = Buffer.from(data.toString('utf8').replace('</head>',
          '<style>*{color:transparent!important;-webkit-text-fill-color:transparent!important;text-shadow:none!important}</style></head>'));
      }
      send(res, 200, TYPES[path.extname(file)] || 'application/octet-stream', data);
    });
  } catch (e) {
    send(res, 500, 'text/plain', String(e && e.stack || e));
  }
});

server.listen(PORT, '0.0.0.0', function () { console.log('Veyra test site on port ' + PORT); });

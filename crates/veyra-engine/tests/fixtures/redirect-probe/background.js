// The three phases a clearurls-style extension needs: strip tracking
// parameters by redirecting the request, add a request header, and remove a
// response header.

chrome.webRequest.onBeforeRequest.addListener(function (details) {
  var query = details.url.indexOf('?');
  if (query !== -1 && details.url.slice(query).indexOf('utm_') !== -1) {
    return {redirectUrl: details.url.slice(0, query)};
  }
  return {};
}, {urls: ['<all_urls>']}, ['blocking']);

chrome.webRequest.onBeforeSendHeaders.addListener(function (details) {
  var out = [];
  for (var i = 0; i < details.requestHeaders.length; i++) {
    if (details.requestHeaders[i].name.toLowerCase() !== 'x-probe') {
      out.push(details.requestHeaders[i]);
    }
  }
  out.push({name: 'X-Probe', value: 'veyra'});
  return {requestHeaders: out};
}, {urls: ['<all_urls>']}, ['blocking']);

chrome.webRequest.onHeadersReceived.addListener(function (details) {
  var out = [];
  for (var i = 0; i < details.responseHeaders.length; i++) {
    if (details.responseHeaders[i].name.toLowerCase() !== 'x-remove-me') {
      out.push(details.responseHeaders[i]);
    }
  }
  return {responseHeaders: out};
}, {urls: ['<all_urls>']}, ['blocking']);

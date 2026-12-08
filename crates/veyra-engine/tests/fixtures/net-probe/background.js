// Blocking listeners are called synchronously from the request path.
chrome.webRequest.onBeforeRequest.addListener(function (details) {
  if (details.url.indexOf('/blocked.js') !== -1) {
    return {cancel: true};
  }
  return {};
}, {urls: ['<all_urls>']}, ['blocking']);

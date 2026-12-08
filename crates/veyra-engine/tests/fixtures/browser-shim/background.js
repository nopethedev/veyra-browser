chrome.runtime.onMessage.addListener(function (msg, sender, sendResponse) {
  if (msg.type !== 'promise') return;
  browser.tabs.query({}).then(function (tabs) {
    chrome.storage.local.set({promiseTabs: tabs.length});
  });
  browser.bookmarks.getTree().then(function () {
    chrome.storage.local.set({bookmarks: 'resolved'});
  }, function (err) {
    chrome.storage.local.set({bookmarks: err.message});
  });
  browser.tabs.query({active: true}, function (tabs) {
    chrome.storage.local.set({callbackTabs: tabs.length});
  });
  sendResponse({ok: true});
  return true;
});

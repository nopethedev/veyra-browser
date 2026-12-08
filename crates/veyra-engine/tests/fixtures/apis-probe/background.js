chrome.runtime.onMessage.addListener(function (msg, sender, sendResponse) {
  if (msg.type === 'tabs') {
    chrome.tabs.query({}, function (tabs) {
      sendResponse({
        count: tabs.length,
        active: tabs.filter(function (t) { return t.active; }).length,
        ids: tabs.map(function (t) { return t.id; })
      });
    });
    return true;
  }
  if (msg.type === 'perm') {
    chrome.permissions.contains({permissions: ['tabs']}, function (has) {
      chrome.permissions.getAll(function (all) {
        sendResponse({tabs: has, all: all.permissions.length});
      });
    });
    return true;
  }
  if (msg.type === 'request') {
    chrome.permissions.request({permissions: ['bookmarks']}, function (ok) {
      chrome.permissions.request({permissions: ['downloads']}, function (no) {
        sendResponse({optional: ok, undeclared: no});
      });
    });
    return true;
  }
  if (msg.type === 'alarm') {
    chrome.alarms.create('probe', {delayInMinutes: 0.001});
    chrome.alarms.getAll(function (list) {
      sendResponse({alarms: list.length, name: list.length ? list[0].name : ''});
    });
    return true;
  }
  if (msg.type === 'script') {
    chrome.scripting.executeScript({
      target: {tabId: msg.tabId},
      func: "document.documentElement.setAttribute('data-scripted', 'from-scripting');" +
        "var el = document.getElementById('page');" +
        "return el ? el.textContent : 'missing';",
    }, function (results) {
      chrome.storage.local.set({scripted: results && results[0] ? results[0].result : null});
    });
    sendResponse({queued: true});
    return true;
  }
  if (msg.type === 'css') {
    chrome.scripting.insertCSS({
      target: {tabId: msg.tabId},
      css: '#page { color: rgb(1, 2, 3); }'
    });
    sendResponse({queued: true});
    return true;
  }
  if (msg.type === 'create') {
    chrome.tabs.create({url: msg.url}, function (tab) {
      chrome.storage.local.set({created: tab.id, createdUrl: tab.url});
    });
    sendResponse({queued: true});
    return true;
  }
  return false;
});
chrome.alarms.onAlarm.addListener(function (a) {
  chrome.storage.local.set({fired: a.name});
});
chrome.tabs.onCreated.addListener(function (t) {
  chrome.storage.local.set({tabCreatedEvent: t.id});
});

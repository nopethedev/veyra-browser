// MV2 persistent background: it must not be suspended by the idle timer.
var __veyraMv2Persistent = true;
chrome.runtime.onMessage.addListener(function (message, sender, sendResponse) {
  if (!message || message.type !== "mv2-ping") {
    return;
  }
  setTimeout(function () {
    sendResponse({
      reply: "mv2-pong",
      kind: "mv2-persistent",
      manifestVersion: chrome.runtime.getManifest().manifest_version,
      id: chrome.runtime.id
    });
  }, 0);
});

chrome.runtime.onConnect.addListener(function (port) {
  port.onMessage.addListener(function (message) {
    if (message && message.type === "hello") {
      port.postMessage({ type: "welcome", portName: port.name });
    }
  });
});

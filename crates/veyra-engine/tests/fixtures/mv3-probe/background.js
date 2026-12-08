// Fixture background runtime. This file is evaluated by Veyra's cooperative
// MV3 event-loop emulation, not by a real Worker.
chrome.runtime.onMessage.addListener(function (message, sender, sendResponse) {
  if (!message || message.type !== "ping") {
    return;
  }
  sendResponse({
    reply: "pong",
    id: chrome.runtime.id,
    name: chrome.runtime.getManifest().name,
    asset: chrome.runtime.getURL("content.js"),
    senderUrl: sender.url,
    pageGlobal: typeof __veyraPageGlobal,
    background: "cooperative-emulation"
  });
});

// MV2 event page loaded through an external <script src>.
chrome.runtime.onMessage.addListener(function (message, sender, sendResponse) {
  if (message && message.type === "event-ping") {
    sendResponse({ reply: "event-pong", kind: "mv2-event-page" });
  }
});

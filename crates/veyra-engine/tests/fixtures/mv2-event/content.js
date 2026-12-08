(function () {
  document.documentElement.setAttribute("data-veyra-event-attached", "yes");
  chrome.runtime.sendMessage({ type: "event-ping" }, function (response) {
    document.documentElement.setAttribute("data-veyra-event-reply", response.reply);
    document.documentElement.setAttribute("data-veyra-event-kind", response.kind);
  });
})();

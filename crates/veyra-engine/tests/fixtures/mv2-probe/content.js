(function () {
  var badge = document.createElement("div");
  badge.id = "veyra-mv2-probe";
  badge.textContent = "content script: " + chrome.runtime.getManifest().name;
  document.documentElement.appendChild(badge);

  chrome.runtime.sendMessage({ type: "mv2-ping" }, function (response) {
    document.documentElement.setAttribute("data-veyra-mv2-reply", response.reply);
    document.documentElement.setAttribute("data-veyra-mv2-kind", response.kind);
    document.documentElement.setAttribute(
      "data-veyra-mv2-manifest-version",
      String(response.manifestVersion)
    );
  });

  var port = chrome.runtime.connect({ name: "probe-port" });
  port.onMessage.addListener(function (message) {
    document.documentElement.setAttribute(
      "data-veyra-port-message",
      message.type + ":" + message.portName
    );
    port.disconnect();
  });
  port.postMessage({ type: "hello" });
})();

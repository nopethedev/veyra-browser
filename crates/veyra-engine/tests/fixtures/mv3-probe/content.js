(function () {
  // The content world shares the DOM with the page but not its JS globals.
  var badge = document.createElement("div");
  badge.id = "veyra-extension-probe";
  badge.textContent = "content script: " + chrome.runtime.getManifest().name;
  document.documentElement.appendChild(badge);

  // This value must not be visible to page script.
  window.__veyraExtensionGlobal = "extension-only";
  document.documentElement.setAttribute(
    "data-veyra-ext-page-global",
    typeof window.__veyraPageGlobal
  );
  document.documentElement.setAttribute(
    "data-veyra-ext-background-page-global",
    "pending"
  );

  chrome.runtime.sendMessage({ type: "ping" }, function (response) {
    document.documentElement.setAttribute("data-veyra-ext-reply", response.reply);
    document.documentElement.setAttribute("data-veyra-ext-id", response.id);
    document.documentElement.setAttribute(
      "data-veyra-ext-manifest",
      response.name
    );
    document.documentElement.setAttribute("data-veyra-ext-url", response.asset);
    document.documentElement.setAttribute(
      "data-veyra-ext-background-page-global",
      response.pageGlobal
    );
    document.documentElement.setAttribute(
      "data-veyra-ext-background",
      response.background
    );
  });

  chrome.storage.local.get("visits", function (values) {
    var next = (values.visits || 0) + 1;
    chrome.storage.local.set({ visits: next }, function () {
      document.documentElement.setAttribute(
        "data-veyra-ext-visits",
        String(next)
      );
    });
  });
})();

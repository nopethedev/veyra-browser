// Store backgrounds register the port listener from an `async` onConnect
// callback after awaiting `chrome.storage` and a package fetch (JSON Viewer,
// Dark Reader). The listener must exist by the time the content script's
// first message arrives.

async function readOptions() {
  const stored = await chrome.storage.local.get('options');
  const options = (stored && stored.options) || {color: 'blue'};
  await chrome.storage.local.set({options});
  const all = await chrome.storage.local.get();
  const asset = await fetch(chrome.runtime.getURL('probe.txt'));
  const text = await asset.text();
  return {color: options.color, asset: text.trim(), keys: Object.keys(all).length};
}

chrome.runtime.onConnect.addListener(async (port) => {
  const options = await readOptions();
  port.onMessage.addListener((msg) => {
    port.postMessage({
      type: 'ready',
      color: options.color,
      asset: options.asset,
      keys: options.keys,
      echo: msg && msg.type,
    });
  });
});

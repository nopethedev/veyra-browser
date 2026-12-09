// The content channel posts before the background has finished its awaits,
// exactly as JSON Viewer's content script does on DOMContentLoaded.
const port = chrome.runtime.connect({name: 'probe'});

port.onMessage.addListener(function (msg) {
  document.documentElement.setAttribute(
    'data-async',
    msg.color + ':' + msg.echo + ':' + msg.asset + ':' + msg.keys
  );
});

function start() {
  document.documentElement.setAttribute('data-dom-content', 'seen');
  port.postMessage({type: 'init'});
}

document.addEventListener('DOMContentLoaded', start);

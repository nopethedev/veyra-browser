document.title = 'popup:' + chrome.runtime.id;
chrome.action.getBadgeText({}, function (text) {
  document.body.setAttribute('data-badge', text);
});
chrome.action.getBadgeBackgroundColor({}, function (color) {
  document.body.setAttribute('data-color', String(color));
});

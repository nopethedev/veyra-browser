document.title = 'options:' + chrome.runtime.id;
chrome.action.getBadgeText({}, function (text) {
  document.body.setAttribute('data-badge', text);
});

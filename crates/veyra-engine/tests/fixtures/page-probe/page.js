document.documentElement.setAttribute('data-page-js', 'ran');
document.documentElement.setAttribute('data-page-id', chrome.runtime.id);
document.documentElement.setAttribute('data-page-url-prefix', chrome.runtime.getURL('').slice(0, 18));
document.title = 'Probe Page JS';

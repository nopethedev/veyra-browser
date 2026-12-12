// (e) tight DOM write loop.
var d = document.createElement("div");
document.body.appendChild(d);
for (var i = 0; i < __N__; i++) d.textContent = i;
d.textContent.length;

// (c) property get and set on a plain object.
var o = { a: 0, b: 1 };
var s = 0;
for (var i = 0; i < __N__; i++) { o.a = i; s = o.b; }
s;

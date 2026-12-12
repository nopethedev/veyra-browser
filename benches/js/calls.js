// (b) hot function call with several arguments.
function f(a, b, c) { return a + b + c; }
var s = 0;
for (var i = 0; i < __N__; i++) s = f(i, 1, 2);
s;

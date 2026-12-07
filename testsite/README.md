# Veyra API test site

A dependency-free Node server and a page that checks about 161 JavaScript, DOM and Web
APIs automatically. It also has forms (GET, POST, multipart, fetch), CSS rendering
samples, images and SVG, interactive widgets and network endpoints: redirects, cookies,
gzip/deflate, chunked bodies and status codes.

```bash
node testsite/server.js            # http://localhost:7013
./target/release/veyra eval http://localhost:7013/ 1 --console --after 40000 | grep VEYRA-RESULTS
```

When every test has finished, the page logs `VEYRA-RESULTS {...}`. It also sets
`window.__veyraResults` to the pass/fail counts and the list of failures. Every test
passes in Chromium.

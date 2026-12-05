// Per-column intrinsic-width probe for the testsite results table.
//
// Chromium's intrinsic widths are measured by cloning every cell of a column
// into a one-column table and letting the table size itself first to
// min-content and then to max-content. Veyra prints the same figures from the
// table layout through VEYRA_TABLE_DEBUG. Starting the testsite and a headless
// Chromium is the same setup scripts/testsite_shots.mjs uses.
import { spawn, spawnSync } from "node:child_process";
import { createRequire } from "node:module";
import { setTimeout as sleep } from "node:timers/promises";

const require = createRequire(import.meta.url);
const playwright = require(process.env.PLAYWRIGHT_MODULE || "playwright");
const port = Number(process.env.SERVER_PORT || 7141);
const server = spawn("node", ["testsite/server.js"], {
  env: { ...process.env, SERVER_PORT: String(port) },
  stdio: "ignore",
});
await sleep(1200);

const browser = await playwright.chromium.launch({
  headless: true,
  args: ["--no-sandbox", "--disable-gpu"],
});
const page = await browser.newPage({ viewport: { width: 1024, height: 768 } });
await page.goto(`http://127.0.0.1:${port}/`, { waitUntil: "load" });
await sleep(8000);

const chrome = await page.evaluate(() => {
  const table = document.querySelector("#results");
  if (!table) return null;
  const rows = [...table.rows].filter(
    (r) => r.cells.length >= 3 && !r.classList.contains("cat-head"),
  );
  // Header cells are th for Test/Details but td for Result, so address every
  // row's cells by position rather than by tag.
  const columns = rows.reduce((n, row) => Math.max(n, row.cells.length), 0);
  const measure = (mode) => {
    const out = [];
    for (let c = 0; c < columns; c++) {
      const host = document.createElement("div");
      host.style.cssText = "position:absolute;left:-99999px;top:0;width:0";
      const probe = document.createElement("table");
      probe.style.borderCollapse = "collapse";
      probe.style.width = mode;
      const body = document.createElement("tbody");
      for (const row of rows) {
        if (!row.cells[c]) continue;
        const tr = document.createElement("tr");
        tr.appendChild(row.cells[c].cloneNode(true));
        body.appendChild(tr);
      }
      probe.appendChild(body);
      host.appendChild(probe);
      document.body.appendChild(host);
      let widest = 0;
      for (const row of body.rows) {
        widest = Math.max(widest, row.cells[0].getBoundingClientRect().width);
      }
      host.remove();
      out.push(+widest.toFixed(1));
    }
    return out;
  };
  return {
    min: measure("min-content"),
    max: measure("max-content"),
    laidOut: [...rows[0].cells].map((c) =>
      +c.getBoundingClientRect().width.toFixed(1),
    ),
    header: [...table.tHead.rows[0].cells].map((c) =>
      +c.getBoundingClientRect().width.toFixed(1),
    ),
  };
});
console.log("chrome min ", chrome.min);
console.log("chrome max ", chrome.max);
console.log("chrome head", chrome.header);
console.log("chrome laid", chrome.laidOut);

const veyra = spawnSync(
  "./target/release/veyra",
  [
    "eval",
    `http://127.0.0.1:${port}/`,
    'JSON.stringify({head:Array.from(document.querySelectorAll("#results thead th")).map(function(e){return +e.getBoundingClientRect().width.toFixed(1)}),row:Array.from(document.querySelectorAll("#results tbody tr")).filter(function(r){return r.cells.length===3}).map(function(r){return Array.from(r.cells).map(function(c){return +c.getBoundingClientRect().width.toFixed(1)})})[0]})',
    "--width",
    "1024",
    "--height",
    "768",
    "--wait",
    "8000",
  ],
  { encoding: "utf8", env: { ...process.env, VEYRA_TABLE_DEBUG: "1" } },
);
const lines = veyra.stderr
  .split("\n")
  .filter((l) => l.includes('id=Some("results")'));
console.log("veyra", lines.at(-1) || "(no debug output)");
console.log("veyra laid", veyra.stdout.trim().split("\n").at(-1));
if (veyra.status !== 0) console.log("veyra exit", veyra.status, veyra.stdout.slice(-300));

await browser.close();
server.kill();

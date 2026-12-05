// Renders docs/progress.json as docs/progress.svg: one row of 20 boxes per
// area, each box worth 5%, filled green up to the area's estimate.
// Usage: node scripts/progress_grid.mjs
import fs from 'node:fs';

const data = JSON.parse(fs.readFileSync('docs/progress.json', 'utf8'));
const BOXES = 20, BOX = 16, GAP = 4, LABEL_W = 190, TOP = 52, ROW = 28;
const gridW = BOXES * (BOX + GAP) - GAP;
const width = LABEL_W + gridW + 80;
const notes = [
  'Each box is 5%. Estimates of coverage against a production engine, not test-suite scores.',
  ...(data.footnotes || []),
];
const height = TOP + data.areas.length * ROW + 26 + notes.length * 14;
const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;');
const overall = Math.round(data.areas.reduce((s, a) => s + a.percent, 0) / data.areas.length);

let out = `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" font-family="system-ui, -apple-system, Segoe UI, sans-serif">
<rect width="100%" height="100%" rx="10" fill="#161b22"/>
<text x="16" y="30" font-size="16" font-weight="700" fill="#e6edf3">${esc(data.title)}</text>
<text x="${width - 16}" y="30" font-size="14" text-anchor="end" fill="#8b949e">overall ≈ ${overall}%</text>
`;
data.areas.forEach((a, i) => {
  const y = TOP + i * ROW;
  const filled = Math.round(a.percent / (100 / BOXES));
  out += `<g><title>${esc(a.name)}: ${a.percent}% (${esc(a.note)})</title>\n`;
  out += `<text x="16" y="${y + 13}" font-size="13" fill="#e6edf3">${esc(a.name)}</text>\n`;
  for (let b = 0; b < BOXES; b++) {
    const x = LABEL_W + b * (BOX + GAP);
    out += `<rect x="${x}" y="${y}" width="${BOX}" height="${BOX}" rx="3" fill="${b < filled ? '#2ea043' : '#30363d'}"/>`;
  }
  out += `\n<text x="${LABEL_W + gridW + 12}" y="${y + 13}" font-size="13" fill="#8b949e">${a.percent}%</text></g>\n`;
});
notes.forEach((note, i) => {
  out += `<text x="16" y="${height - 14 - (notes.length - 1 - i) * 14}" font-size="11" fill="#6e7681">${esc(note)}</text>\n`;
});
out += `</svg>\n`;
fs.writeFileSync('docs/progress.svg', out);
console.log(`docs/progress.svg written (overall ≈ ${overall}%)`);

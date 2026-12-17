// CSS layout conformance: compare Veyra against Chromium on individual layout
// rules (box model, margin collapsing, inline formatting, floats, flex, grid,
// tables, positioning, viewport) rather than on live sites.
//
//   node scripts/layout_conformance.mjs                  # every case
//   node scripts/layout_conformance.mjs margin flex      # groups or case names
//
// Every case is a self-contained document written to tests/conformance/. Each
// element carrying `data-t` is sampled in both engines; a case passes when all
// sampled rects agree within TOLERANCE px. Chromium's classic scrollbar and
// font metrics are part of the reference.
import { chromium } from 'playwright';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const TOLERANCE = 1.5;
const WIDTH = 1280;
const HEIGHT = 800;
const DIR = 'tests/conformance';

const page = (css, body) => `<!doctype html>
<html><head><meta charset="utf-8"><style>
html { font-family: 'DejaVu Sans'; font-size: 16px; }
body { margin: 0; }
${css}
</style></head><body>${body}</body></html>`;

const T = 'data-t'; // sugar: <div ${T}=a>

// Each case: name, group, html, optional keys to compare (default: every data-t
// element plus "doc" metrics).
const CASES = [
  // ---- box model -------------------------------------------------------
  {
    name: 'width-auto-padding-border', group: 'box',
    html: page('', `<div data-t=outer style="width:400px">
      <div data-t=inner style="padding:10px;border:5px solid">x</div></div>`),
  },
  {
    name: 'border-box-size', group: 'box',
    html: page('', `<div data-t=a style="box-sizing:border-box;width:300px;height:100px;padding:20px;border:10px solid"></div>`),
  },
  {
    name: 'max-width-auto-margins', group: 'box',
    html: page('', `<div data-t=outer style="width:500px">
      <div data-t=inner style="max-width:200px;margin:0 auto;height:10px"></div></div>`),
  },
  {
    name: 'percentage-padding', group: 'box',
    html: page('', `<div data-t=outer style="width:400px">
      <div data-t=inner style="width:50%;padding:10%;height:10px"></div></div>`),
  },
  {
    name: 'min-max-height', group: 'box',
    html: page('', `<div data-t=a style="min-height:100px;height:20px"></div>
      <div data-t=b style="max-height:40px;height:100px"></div>`),
  },
  {
    name: 'border-box-percentage', group: 'box',
    html: page('', `<div data-t=a style="box-sizing:border-box;width:50%;padding:20px"></div>`),
  },

  // ---- margins ---------------------------------------------------------
  {
    name: 'sibling-margin-collapse', group: 'margin',
    html: page('', `<div data-t=a style="height:20px;margin-bottom:20px"></div>
      <div data-t=b style="height:20px;margin-top:30px"></div>`),
  },
  {
    name: 'negative-margin-collapse', group: 'margin',
    html: page('', `<div data-t=a style="height:20px;margin-bottom:20px"></div>
      <div data-t=b style="height:20px;margin-top:-10px"></div>`),
  },
  {
    name: 'negative-plus-positive', group: 'margin',
    html: page('', `<div data-t=a style="height:20px;margin-bottom:-20px"></div>
      <div data-t=b style="height:20px;margin-top:10px"></div>`),
  },
  {
    name: 'parent-child-margin-collapse', group: 'margin',
    html: page('', `<div data-t=p><div data-t=c style="margin-top:40px;height:20px"></div></div>`),
  },
  {
    name: 'parent-border-stops-collapse', group: 'margin',
    html: page('', `<div data-t=p style="border:1px solid"><div data-t=c style="margin-top:40px;height:20px"></div></div>`),
  },
  {
    name: 'empty-block-collapse', group: 'margin',
    html: page('', `<div data-t=a style="margin:20px 0"></div>
      <div data-t=b style="height:20px;margin-top:30px"></div>`),
  },
  {
    name: 'first-child-margin-through-body', group: 'margin',
    html: page('body{margin:8px}', `<div data-t=a style="margin-top:20px;height:20px"></div>`),
  },
  {
    name: 'nested-collapse-chain', group: 'margin',
    html: page('', `<div data-t=o><div data-t=p><div data-t=c style="margin-top:30px;height:10px"></div></div></div>`),
  },

  // ---- inline formatting ----------------------------------------------
  {
    name: 'line-height-box', group: 'inline',
    html: page('', `<div data-t=a style="width:400px;line-height:24px">hello</div>`),
  },
  {
    name: 'inline-block-baseline', group: 'inline',
    html: page('', `<div data-t=o style="line-height:20px">text <span data-t=s style="display:inline-block;width:20px;height:40px"></span></div>`),
  },
  {
    name: 'vertical-align-middle', group: 'inline',
    html: page('', `<div data-t=o style="line-height:40px"><span data-t=s style="display:inline-block;width:20px;height:20px;vertical-align:middle"></span></div>`),
  },
  {
    name: 'vertical-align-top', group: 'inline',
    html: page('', `<div data-t=o style="line-height:60px"><span data-t=s style="display:inline-block;width:20px;height:20px;vertical-align:top"></span></div>`),
  },
  {
    name: 'text-indent', group: 'inline',
    html: page('', `<div data-t=o style="text-indent:50px"><span data-t=s style="display:inline-block;width:10px;height:10px"></span></div>`),
  },
  {
    name: 'whitespace-collapse', group: 'inline',
    html: page('', `<div data-t=o style="width:300px;line-height:20px">a     b
      c</div>`),
  },
  {
    name: 'br-line-break', group: 'inline',
    html: page('', `<div data-t=o style="line-height:20px">a<br>b</div>`),
  },
  {
    name: 'text-align-center', group: 'inline',
    html: page('', `<div data-t=o style="width:100px;text-align:center"><span data-t=s style="display:inline-block;width:20px;height:10px"></span></div>`),
  },
  {
    name: 'text-align-right', group: 'inline',
    html: page('', `<div data-t=o style="width:100px;text-align:right"><span data-t=s style="display:inline-block;width:20px;height:10px"></span></div>`),
  },
  {
    name: 'inline-padding-shifts', group: 'inline',
    html: page('', `<div data-t=o style="line-height:20px"><span style="padding-left:20px;padding-right:30px">abc</span><span data-t=s style="display:inline-block;width:10px;height:10px"></span></div>`),
  },
  {
    // No whitespace, no soft wrap opportunity: the inline element stays on
    // the line and the box overflows instead of wrapping before it.
    name: 'inline-no-break-at-boundary', group: 'inline',
    html: page('', `<div data-t=box style="width:120px;line-height:20px"><span>word</span><span>XXXXXXXXXX</span></div>`),
    keys: ['box'],
  },
  {
    // A space is a break opportunity, so the same run wraps.
    name: 'inline-break-at-space', group: 'inline',
    html: page('', `<div data-t=box style="width:120px;line-height:20px">word <span>XXXXXXXXXX</span></div>`),
    keys: ['box'],
  },
  {
    // A positioned `::after` in a block container takes no room in the flow.
    name: 'block-out-of-flow-pseudo', group: 'inline',
    html: page('#p::after { content: "XXXXXXXXXX"; position: absolute }',
      `<div data-t=box id=p style="width:120px;line-height:20px">word</div>
      <div data-t=next style="height:8px"></div>`),
    keys: ['box', 'next'],
  },

  {
    // Collapsible spaces at a line's edges hang outside inline elements too:
    // they take no room in a shrink-to-fit box (Markdown Guide's code cells).
    name: 'max-content-edge-spaces', group: 'inline',
    html: page('', `<div data-t=a style="float:left;line-height:20px">
        <code>
          Love**is**bold
        </code>
      </div><div style="clear:both"></div>
      <div data-t=b style="float:left;line-height:20px"> <span> x </span> <b> y</b> </div>`),
    keys: ['a', 'b'],
  },
  {
    // `<pre>` lines are measured one by one, not joined into one line.
    name: 'max-content-pre-lines', group: 'inline',
    html: page('', `<div data-t=a style="float:left;line-height:20px"><pre style="margin:0">first line
a much longer second line
x</pre></div>`),
    keys: ['a'],
  },
  {
    // Fontconfig keeps the family and fakes the style: bold serif and bold
    // italic sans keep their regular advances; `font:16px` on an ancestor
    // keeps `monospace` at 16px instead of the 13px fixed default.
    name: 'synthetic-style-widths', group: 'inline',
    html: page('body{font:16px sans-serif}', `<div style="line-height:20px">
      <span data-t=a style="font-family:serif;font-weight:bold">really important</span><br>
      <span data-t=b style="font-family:serif;font-style:italic">really important</span><br>
      <b><i data-t=c>really important</i></b><br>
      <code data-t=d>really important</code></div>`),
    keys: ['a', 'b', 'c', 'd'],
  },

  {
    // A percentage width is indefinite in intrinsic sizing: the select
    // contributes its natural width (Dawn's sort control), and
    // `appearance: none` drops the arrow's room.
    name: 'max-content-percent-select', group: 'inline',
    html: page('', `<div data-t=a style="float:left"><select style="width:100%">
        <option>Alphabetically, A-Z</option><option>Best selling</option></select></div>
      <div style="clear:both"></div>
      <div data-t=b style="float:left"><select style="width:100%;appearance:none;border:0;padding:0">
        <option>Alphabetically, A-Z</option><option>Best selling</option></select></div>`),
    keys: ['a', 'b'],
  },

  // ---- floats ----------------------------------------------------------
  {
    name: 'float-left-pushes-line', group: 'float',
    html: page('', `<div data-t=o style="width:300px;line-height:20px">
      <div data-t=f style="float:left;width:100px;height:100px"></div>
      <span data-t=s style="display:inline-block;width:10px;height:10px"></span></div>`),
  },
  {
    name: 'float-clear', group: 'float',
    html: page('', `<div data-t=f style="float:left;width:50px;height:50px"></div>
      <div data-t=c style="clear:left;height:10px"></div>`),
  },
  {
    name: 'float-parent-auto-height', group: 'float',
    html: page('', `<div data-t=o><div data-t=f style="float:left;width:50px;height:30px"></div></div>`),
  },
  {
    name: 'float-parent-bfc-height', group: 'float',
    html: page('', `<div data-t=o style="overflow:hidden"><div data-t=f style="float:left;width:50px;height:30px"></div></div>`),
  },
  {
    name: 'float-right-edge', group: 'float',
    html: page('', `<div data-t=o style="width:300px"><div data-t=f style="float:right;width:60px;height:20px"></div></div>`),
  },

  // ---- flexbox ---------------------------------------------------------
  {
    // A single-line flex container's line is clamped to the container's
    // min-height, so centred and stretched items use the full height.
    name: 'flex-single-line-min-height', group: 'flex',
    html: page('', `<div data-t=c style="display:flex;align-items:center;min-height:46px;width:300px;padding:0 10px">
        <span data-t=label>Add to cart</span></div>
      <div data-t=s style="display:flex;min-height:45px;width:200px"><button data-t=b1>-</button><input style="width:40px"><button data-t=b2>+</button></div>
      <div data-t=bb style="display:flex;align-items:flex-end;min-height:60px;box-sizing:border-box;padding:5px;border:2px solid"><i data-t=end>z</i></div>`),
  },
  {
    name: 'flex-grow-ratios', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;width:400px">
      <div data-t=a style="flex:1"></div><div data-t=b style="flex:2"></div><div data-t=c style="flex:1"></div></div>`),
  },
  {
    name: 'flex-basis-and-grow', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;width:400px">
      <div data-t=a style="flex:1 1 100px"></div><div data-t=b style="flex:1 1 100px"></div></div>`),
  },
  {
    name: 'flex-shrink', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;width:300px">
      <div data-t=a style="width:200px;flex-shrink:1"></div><div data-t=b style="width:200px;flex-shrink:1"></div></div>`),
  },
  {
    name: 'flex-min-content-floor', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;width:100px">
      <div data-t=a style="flex:1;min-width:40px"></div>
      <div data-t=b style="flex:1"><span style="white-space:nowrap">unbreakableword</span></div></div>`),
  },
  {
    name: 'flex-column', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;flex-direction:column;height:300px">
      <div data-t=a style="flex:1"></div><div data-t=b style="flex:2"></div></div>`),
  },
  {
    name: 'flex-wrap', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;flex-wrap:wrap;width:200px;line-height:20px">
      <div data-t=a style="width:100px;height:20px"></div>
      <div data-t=b style="width:100px;height:20px"></div>
      <div data-t=c style="width:100px;height:20px"></div></div>`),
  },
  {
    name: 'justify-space-between', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;justify-content:space-between;width:200px;height:20px">
      <div data-t=a style="width:50px"></div><div data-t=b style="width:50px"></div></div>`),
  },
  {
    name: 'align-items-center', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;align-items:center;height:100px">
      <div data-t=a style="width:10px;height:20px"></div></div>`),
  },
  {
    name: 'align-items-stretch', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;align-items:stretch;height:100px">
      <div data-t=a style="width:10px"></div></div>`),
  },
  {
    name: 'align-items-baseline', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;align-items:baseline">
      <div data-t=a style="height:20px;font-size:16px"></div>
      <div data-t=b style="height:40px;font-size:32px"></div></div>`),
  },
  {
    name: 'flex-auto-margin', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;width:200px;height:20px">
      <div data-t=a style="width:50px;margin-left:auto"></div></div>`),
  },
  {
    name: 'flex-percentage-height', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;height:200px">
      <div data-t=a style="width:10px;height:50%"></div></div>`),
  },
  {
    name: 'flex-container-padding', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;width:300px;height:40px;padding:10px">
      <div data-t=a style="flex:1"></div><div data-t=b style="flex:1"></div></div>`),
  },
  {
    name: 'flex-reverse-row', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;flex-direction:row-reverse;width:200px;height:20px">
      <div data-t=a style="width:50px"></div><div data-t=b style="width:50px"></div></div>`),
  },
  {
    // A positioned `::after` box is out of flow: it must not join the flex
    // line and wrap its sibling's text (every GitHub footer link has one).
    name: 'flex-out-of-flow-pseudo', group: 'flex',
    html: page('#link::after { content: "."; position: absolute; width: 40px; height: 40px }',
      `<div data-t=f style="display:flex;width:300px;align-items:center">
        <a data-t=a id=link href="#" style="display:inline-flex;padding:0 0 2px"><span data-t=s
          style="display:block">Secret Protection</span></a></div>`),
    keys: ['f', 'a', 's'],
  },
  {
    // A `border-box` item of auto width still gets its padding and border on
    // top of its content: the padding must be added exactly once.
    name: 'flex-border-box-auto-width', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;width:600px">
      <div data-t=a style="display:flex;box-sizing:border-box;padding:10px;border:5px solid">button</div>
      <div data-t=b style="box-sizing:content-box;padding:10px;border:5px solid">button</div></div>`),
  },
  {
    // A stretched flex item's border-box height is handed to the child as a
    // border-box height, so its padding is not added a second time.
    name: 'flex-stretch-border-box-height', group: 'flex',
    html: page('', `<div data-t=f style="display:flex;align-items:stretch;height:60px;width:200px">
      <div data-t=a style="box-sizing:border-box;padding:10px;border:5px solid">x</div></div>`),
  },

  // ---- grid ------------------------------------------------------------
  {
    name: 'grid-fr-columns', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;grid-template-columns:1fr 2fr;gap:10px;width:310px">
      <div data-t=a style="height:10px"></div><div data-t=b style="height:10px"></div></div>`),
  },
  {
    name: 'grid-auto-rows', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;grid-template-columns:1fr 1fr;grid-auto-rows:50px;width:200px">
      <div data-t=a></div><div data-t=b></div><div data-t=c></div></div>`),
  },
  {
    name: 'grid-template-rows-fr', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;grid-template-rows:30px 1fr;height:120px">
      <div data-t=a></div><div data-t=b></div></div>`),
  },
  {
    name: 'grid-column-span', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;grid-template-columns:repeat(3,1fr);width:300px;grid-auto-rows:20px">
      <div data-t=a style="grid-column:span 2"></div><div data-t=b></div><div data-t=c></div></div>`),
  },
  {
    name: 'grid-template-areas', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;width:300px;height:100px;
        grid-template-areas:'side main' 'side main';grid-template-columns:100px 1fr;grid-template-rows:1fr 1fr">
      <div data-t=a style="grid-area:side"></div><div data-t=b style="grid-area:main"></div></div>`),
  },
  {
    name: 'grid-align-center', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;align-items:center;grid-template-rows:60px;width:100px">
      <div data-t=a style="height:20px"></div></div>`),
  },
  {
    name: 'grid-justify-end', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;justify-items:end;grid-template-columns:100px;width:100px">
      <div data-t=a style="width:20px;height:10px"></div></div>`),
  },
  {
    name: 'grid-minmax', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;grid-template-columns:minmax(100px,1fr) 1fr;width:400px">
      <div data-t=a style="height:10px"></div><div data-t=b style="height:10px"></div></div>`),
  },
  {
    name: 'grid-auto-flow-column', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;grid-auto-flow:column;grid-template-rows:20px 20px;grid-auto-columns:50px;width:300px">
      <div data-t=a></div><div data-t=b></div><div data-t=c></div></div>`),
  },
  {
    // GitHub's marquee track: `grid-auto-flow: column` with no explicit
    // columns. Each implicit column defaults to `auto` (not `1fr`), so it is
    // as wide as its card's max-content and the track runs off to the right.
    name: 'grid-column-flow-auto-tracks', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;grid-auto-flow:column;gap:10px;width:max-content">
      <div data-t=a style="white-space:nowrap">short</div>
      <div data-t=b style="white-space:nowrap">a much longer card</div>
      <div data-t=c style="white-space:nowrap">mid card</div></div>`),
  },
  {
    name: 'grid-implicit-row-height', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;grid-template-columns:1fr 1fr;width:200px">
      <div data-t=a style="height:30px"></div><div data-t=b style="height:50px"></div>
      <div data-t=c style="height:10px"></div></div>`),
  },
  {
    // `grid-template-rows` is a border-box height for the item in the row.
    name: 'grid-row-border-box-item', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;grid-template-columns:120px;grid-template-rows:60px">
      <div data-t=a style="box-sizing:border-box;padding:10px;border:5px solid">x</div></div>`),
  },
  {
    // The same row with a content-box item keeps the 60px row height.
    name: 'grid-row-content-box-item', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;grid-template-columns:140px;grid-template-rows:60px">
      <div data-t=a style="box-sizing:content-box;padding:10px;border:5px solid">x</div></div>`),
  },
  {
    name: 'grid-subgrid-shared-rows-columns', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;width:400px;\
        grid-template-columns:100px 1fr 80px;grid-template-rows:40px 60px;\
        column-gap:10px;row-gap:8px">
      <div data-t=side style="grid-column:1;grid-row:1 / 3"></div>
      <div data-t=s style="display:grid;grid-column:2 / 4;grid-row:1 / 3;\
          grid-template-columns:subgrid;grid-template-rows:subgrid;\
          align-items:center;justify-items:stretch">
        <div data-t=a style="grid-column:1;grid-row:1;height:20px"></div>
        <div data-t=b style="grid-column:1;grid-row:2;height:20px"></div>
        <div data-t=c style="grid-column:1 / 3;grid-row:2;height:10px;\
            justify-self:end;width:30px"></div>
      </div>
    </div>`),
  },
  {
    name: 'grid-subgrid-columns-own-rows-line-names', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;width:400px;\
        grid-template-columns:[start] 80px [mid] 100px [late] 1fr [end];column-gap:10px">
      <div data-t=s style="display:grid;grid-column:mid / end;\
          grid-template-columns:subgrid [left] [middle] [right];\
          grid-template-rows:20px 30px;row-gap:4px">
        <div data-t=a style="grid-column:left / middle;grid-row:1"></div>
        <div data-t=b style="grid-column:middle / right;grid-row:2;\
            justify-self:end;width:30px"></div>
      </div>
    </div>`),
  },
  {
    // Shrink-to-fit grid: the columns' own sizes add up, fixed tracks included.
    name: 'grid-max-content-fixed-tracks', group: 'grid',
    html: page('', `<div data-t=wrap style="display:inline-block;vertical-align:top">
      <div data-t=g style="display:grid;grid-template-columns:repeat(2,40px);gap:10px">
        <div data-t=a style="height:10px"></div><div style="height:10px">x</div></div></div>`),
    keys: ['wrap', 'g', 'a'],
  },
  {
    // An explicitly placed item widens an intrinsic grid past its declared
    // tracks and keeps its column position.
    name: 'grid-max-content-explicit-column', group: 'grid',
    html: page('', `<div data-t=wrap style="display:inline-block;vertical-align:top">
      <div data-t=g style="display:grid;grid-template-columns:100px 100px">
        <div style="grid-column:2;width:20px;height:10px"></div>
        <div data-t=a style="grid-column:2;width:10px;height:10px"></div></div></div>`),
    keys: ['wrap', 'g', 'a'],
  },

  // ---- replaced elements ------------------------------------------------
  {
    // An explicit `width: auto` overrides the `width` attribute, so the used
    // width comes from the aspect ratio clamped by `max-height` (MDN's
    // contributor logo: 128 * 512/323 = 202.9).
    name: 'img-auto-width-from-max-height', group: 'replaced',
    html: page('', `<img data-t=a width=512 height=323 style="width:auto;height:auto;max-height:128px;display:block"
      src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='512' height='323'%3E%3C/svg%3E">
      <img data-t=b width=512 height=323 style="max-height:128px;display:block"
      src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='512' height='323'%3E%3C/svg%3E">`),
  },
  {
    name: 'img-attribute-as-used-size', group: 'replaced',
    html: page('', `<img data-t=a width=200 height=100
      src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='512' height='323'%3E%3C/svg%3E">
      <img data-t=b width=512 height=323 style="max-width:100px;display:block"
      src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='512' height='323'%3E%3C/svg%3E">`),
  },

  {
    // `<img width height>` is `aspect-ratio: auto w / h`: with no decoded
    // image the attributes' ratio sizes an auto height (MDN's 728x90 footer
    // banner was 364px tall on the 300x150 placeholder's 2:1), and a
    // `max-width` clamp carries through the ratio.
    name: 'img-attribute-ratio-unloaded', group: 'replaced',
    html: page('', `<img data-t=a width=728 height=90 style="display:block;height:auto">
      <div style="width:300px"><img data-t=b width=728 height=90 style="display:block;height:auto;max-width:100%"></div>`),
  },
  {
    // A content-box `width` on an inline-block or `width: max-content` box
    // gains its padding and border like any other specified width.
    name: 'inline-block-content-box-width', group: 'box',
    html: page('', `<div><span data-t=a style="display:inline-block;width:100px;padding:10px;border:1px solid">x</span><span
      data-t=b style="display:inline-block;width:max-content;padding:10px;border:1px solid">x</span></div>
      <div data-t=c style="width:max-content;padding:10px;border:1px solid">x</div>`),
  },
  {
    // Only `auto` tracks stretch into leftover space, and an item with auto
    // margins neither stretches nor aligns: the margins take the free space.
    name: 'grid-auto-margins-and-max-content-track', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;width:400px;grid-template-columns:auto max-content;column-gap:10px">
      <div data-t=a style="height:50px">x</div>
      <div data-t=n style="margin:0 0 auto auto;width:20px;height:10px"></div></div>`),
  },

  {
    // `<button>` lays out its children and is shrink-to-fit even when it is
    // block-level or a flex container; a generated flex item keeps its own
    // width (MDN's menu chevron was stretched to the button's min-content).
    name: 'button-shrink-to-fit-and-pseudo-flex-item', group: 'flex',
    html: page('#b1::after { content: ""; display: block; width: 20px; height: 20px; margin-left: auto; margin-right: -4px; }',
      `<div style="display:flex"><div data-t=t><button data-t=b1 style="display:flex;align-items:center;column-gap:2px;padding:0 11px;border:1px solid transparent;margin:0;font:inherit"><span data-t=s>HTML</span></button></div></div>
      <div style="width:300px"><button data-t=b2 style="display:block;font:inherit;padding:0 6px;border:2px solid">abc</button></div>
      <div style="width:300px"><button data-t=b3 style="display:flex;font:inherit;padding:0 6px;border:2px solid">abc</button></div>`),
  },

  {
    // Bare text in a flex container is an anonymous block that wraps at its
    // item width, and a block-level host's rect excludes a `::before` that
    // hangs outside it (MDN's contributor quote).
    name: 'flex-anonymous-text-wraps', group: 'flex',
    html: page('#q::before { content: ""; display: inline-block; flex-shrink: 0; width: 1em; height: 1em; margin-left: -1.5em; }',
      `<div style="display:flex;flex-direction:column;align-items:start;width:300px;margin-left:40px">
        <blockquote data-t=q id=q style="display:flex;gap:.5em;margin:0;line-height:20px">Some words that need more than one line at this width, so they wrap.</blockquote></div>
      <div data-t=f style="display:flex;width:200px;line-height:20px">Plain text in a flex container wraps like a block.</div>`),
  },

  {
    // A spanning item's extra height is shared by the auto rows it covers.
    name: 'grid-spanning-item-shares-rows', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;grid-template-areas:'a l' 'b l';grid-template-columns:1fr 1fr;align-items:start;width:400px">
      <div data-t=a style="grid-area:a;height:100px"></div><div data-t=b style="grid-area:b;height:24px"></div>
      <div data-t=l style="grid-area:l;height:300px"></div></div>`),
  },
  {
    // An inline's rect is its border box: font content area plus padding and
    // border, end padding included, independent of line-height.
    name: 'inline-border-box-geometry', group: 'inline',
    html: page('', `<p style="line-height:30px"><a data-t=a href="#" style="padding-right:18px">Link text</a> after
      <span data-t=b style="padding:0 10px;border:2px solid">pad</span></p>`),
  },

  {
    // Auto-placed items keep `grid-row-end: span N` (MDN's footer columns).
    name: 'grid-auto-placed-row-span', group: 'grid',
    html: page('', `<div data-t=g style="display:grid;grid-template-columns:1fr 1fr;width:400px;align-items:start">
      <div data-t=a style="height:40px"></div><div data-t=l style="grid-row-end:span 2;height:150px"></div>
      <div data-t=b style="height:20px"></div></div>`),
  },

  {
    // Percentages in translate() are of the element's own box, and an
    // element's rect is its transformed border box.
    name: 'transform-percent-translate', group: 'position',
    html: page('', `<div data-t=a style="position:absolute;left:400px;top:10px;width:320px;height:40px;transform:translateX(-100%)"></div>
      <div data-t=b style="position:absolute;left:50%;top:60px;width:200px;height:40px;transform:translate(-50%,-50%)"></div>
      <div data-t=c style="position:absolute;left:100px;top:120px;width:100px;height:40px;transform:translate(calc(50% + 10px), 0)"></div>`),
  },

  // ---- generated content and empty boxes --------------------------------
  {
    // `<br>` has a box: zero wide, one line tall, on the line it ends.
    name: 'br-line-box', group: 'inline',
    html: page('', `<div data-t=p style="width:200px;line-height:40px">first<br data-t=br>second</div>`),
  },
  {
    // An inline element whose only box is a generated one measures as that
    // box: MDN's footer social links are 24x24 `::before` icons with no text.
    name: 'pseudo-icon-sizes-host', group: 'inline',
    html: page('a.icon::before { content: ""; display: block; width: 24px; height: 24px; }',
      `<ul data-t=ul style="display:flex;gap:4px;list-style:none;margin:0;padding:0;line-height:24px">
        <li data-t=li><a data-t=a class=icon href="#"></a></li>
        <li data-t=li2><a data-t=b class=icon href="#"></a></li></ul>`),
  },

  // ---- tables ----------------------------------------------------------
  {
    name: 'table-auto-widths', group: 'table',
    html: page('table{border-spacing:0}', `<table data-t=t>
      <tr><td data-t=c1>aaa</td><td data-t=c2>a much longer cell</td></tr></table>`),
  },
  {
    name: 'table-full-width', group: 'table',
    html: page('table{border-spacing:0}', `<table data-t=t style="width:100%">
      <tr><td data-t=c1>a</td><td data-t=c2>b</td></tr></table>`),
  },
  {
    name: 'table-colspan', group: 'table',
    html: page('table{border-spacing:0}', `<table data-t=t style="width:300px">
      <tr><td data-t=a>a</td><td data-t=b>b</td></tr>
      <tr><td data-t=c colspan=2>c</td></tr></table>`),
  },
  {
    name: 'table-border-spacing', group: 'table',
    html: page('table{border-spacing:5px}', `<table data-t=t style="width:200px">
      <tr><td data-t=a>a</td><td data-t=b>b</td></tr></table>`),
  },
  {
    name: 'table-cell-padding', group: 'table',
    html: page('table{border-spacing:0}', `<table data-t=t>
      <tr><td data-t=a style="padding:10px">a</td></tr></table>`),
  },
  {
    name: 'table-collapse-1px-border', group: 'table',
    html: page('table{border-collapse:collapse;border-spacing:0;border:1px solid #000}' +
      'td{padding:7px;border:1px solid #333}', `<table data-t=t>
      <tr><td data-t=a>short</td><td data-t=b>a considerably longer cell</td></tr>
      <tr><td data-t=c>next</td><td data-t=d>row</td></tr></table>`),
  },
  {
    name: 'table-collapse-conflict-2px-vs-1px', group: 'table',
    html: page('table{border-collapse:collapse;border-spacing:0;border:1px solid #000}' +
      'td{padding:4px}', `<table data-t=t><tr>
      <td data-t=a style="border-right:2px solid red">wide side</td>
      <td data-t=b style="border-left:1px solid blue">narrow side</td></tr></table>`),
  },
  {
    name: 'table-collapse-none-loses-conflict', group: 'table',
    html: page('table{border-collapse:collapse;border-spacing:0}' +
      'td{padding:4px}', `<table data-t=t><tr>
      <td data-t=a style="border-right:none">no right border</td>
      <td data-t=b style="border-left:3px solid green">wins</td></tr></table>`),
  },
  {
    name: 'table-collapse-colspan-rows', group: 'table',
    html: page('table{border-collapse:collapse;border-spacing:0;border:1px solid #000}' +
      'td{padding:3px;border:1px solid #555}', `<table data-t=t>
      <tr><td data-t=a>alpha</td><td data-t=b>beta</td></tr>
      <tr><td data-t=c span=2>spans two columns</td></tr></table>`),
  },
  {
    name: 'table-collapse-cell-padding', group: 'table',
    html: page('table{border-collapse:collapse;border-spacing:0;border:2px solid #000}' +
      'td{padding:9px 5px;border:1px solid #222}', `<table data-t=t>
      <tr><td data-t=a>one</td><td data-t=b>two words</td></tr></table>`),
  },
  {
    // A nowrap cell has its min-content equal to its max-content; it must
    // squeeze the wrapping neighbour instead of overflowing the table.
    name: 'table-auto-nowrap-vs-wrap', group: 'table',
    html: page('table{border-spacing:0}', `<div style="width:360px">
      <table data-t=t><tr><td data-t=a style="white-space:nowrap">nowrap long phrase here</td>
      <td data-t=b>wrapping words that can break across lines</td></tr></table></div>`),
  },
  {
    // Replaced content contributes its intrinsic size to both column sizes.
    name: 'table-auto-image-min', group: 'table',
    html: page('table{border-spacing:0}', `<table data-t=t><tr>
      <td data-t=a style="padding:4px"><img data-t=img width=140 height=20
        src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="></td>
      <td data-t=b>short</td></tr></table>`),
  },
  {
    // Percentage, absolute and auto columns in one auto-width table.
    name: 'table-auto-percent-px-auto', group: 'table',
    html: page('table{border-spacing:0}', `<div style="width:600px">
      <table data-t=t><tr><td data-t=a style="width:25%">percent</td>
      <td data-t=b style="width:120px">absolute</td>
      <td data-t=c>an auto column with a handful of words</td></tr></table></div>`),
  },
  {
    // The specified width is not allowed below the column's min-content width.
    name: 'table-auto-percent-min-floor', group: 'table',
    html: page('table{border-spacing:0}', `<table data-t=t style="width:200px">
      <tr><td data-t=a style="width:10%">unbreakablewordthatcannotwrap</td>
      <td data-t=b>b</td></tr></table>`),
  },
  {
    // A spanning cell's extra width is shared in proportion to the columns'
    // preferred widths, not equally between them.
    name: 'table-auto-colspan-unequal', group: 'table',
    html: page('table{border-spacing:0}', `<table data-t=t style="width:420px">
      <tr><td data-t=a>aa</td><td data-t=b>bbbbbbbbbbbbbbbbbbbb</td><td data-t=c>cc</td></tr>
      <tr><td data-t=s colspan=2>a spanning cell whose preferred width is larger</td><td data-t=d>dd</td></tr></table>`),
  },
  {
    // A rowspan cell occupies its first column in the later row too; the
    // following cell must not slide into column zero.
    name: 'table-rowspan-width', group: 'table',
    html: page('table{border-spacing:0}', `<table data-t=t>
      <tr><td data-t=a rowspan=2>rowspanning words in the first column</td><td data-t=b>b</td></tr>
      <tr><td data-t=c>a much longer cell in the second column</td></tr></table>`),
  },
  {
    name: 'table-rowspan-height', group: 'table',
    html: page('table{border-spacing:0}td{padding:4px}', `<table data-t=t>
      <tr><td data-t=a rowspan=2 style="height:80px">tall</td><td data-t=b>one</td></tr>
      <tr><td data-t=c>two</td></tr></table>`),
  },
  {
    // Border-spacing is part of the table's width, including the outer edges.
    name: 'table-auto-spacing-explicit', group: 'table',
    html: page('table{border-spacing:7px}', `<table data-t=t style="width:340px"><tr>
      <td data-t=a style="width:50px">a</td><td data-t=b>auto column words</td>
      <td data-t=c style="width:80px">c</td></tr></table>`),
  },
  {
    // Collapsed borders reduce the space available to cells by half an edge at
    // each outer side; percentages resolve against the cell grid, not the
    // border box.
    name: 'table-collapse-percent', group: 'table',
    html: page('table{border-collapse:collapse;width:100%;border:2px solid #000}' +
      'td{border:2px solid #111}', `<table data-t=t><tr>
      <td data-t=a style="width:50%">left</td><td data-t=b style="width:50%">right</td>
      </tr></table>`),
  },
  {
    // Collapsed outer edges must not make a min-content table narrower than its
    // unbreakable content.
    name: 'table-collapse-auto-min', group: 'table',
    html: page('table{border-collapse:collapse;border:3px solid #000}td{border:3px solid #222}', `<div style="width:300px">
      <table data-t=t><tr><td data-t=a>unbreakablewordthatcannotwrap</td><td data-t=b>b</td></tr></table></div>`),
  },
  {
    // `overflow-wrap: break-word` lets a table column fulfill its specified
    // width by breaking a long unbreakable run, rather than widening the table.
    name: 'table-auto-break-word-min', group: 'table',
    html: page('table{border-spacing:0}code{font-family:\'DejaVu Sans Mono\';overflow-wrap:break-word}',
      `<table data-t=t style="width:300px"><tr>
      <td data-t=a style="width:60%"><code>abcdefghijklmnopqrstuvwxyz0123456789</code></td>
      <td data-t=b>small</td></tr></table>`),
  },
  {
    name: 'table-auto-break-word-auto', group: 'table',
    html: page('table{border-spacing:0}code{font-family:\'DejaVu Sans Mono\';overflow-wrap:break-word}',
      `<div style="width:300px"><table data-t=t><tr>
      <td data-t=a><code>abcdefghijklmnopqrstuvwxyz0123456789</code></td>
      <td data-t=b>small</td></tr></table></div>`),
  },
  {
    // The `width` property on a table is its border box, unlike an ordinary
    // content-box block.
    name: 'table-width-border-box', group: 'table',
    html: page('table{border-spacing:0;padding:10px;border:5px solid #000}',
      `<table style="width:300px"><tr><td data-t=a>a</td><td data-t=b>b</td></tr></table>`),
    // Chromium's Element.clientWidth reports a table's border-box width (300)
    // while its scrollWidth is the content+padding width (290); compare the
    // painted cell boxes here and leave that metrics quirk out.
  },

  // ---- positioning -----------------------------------------------------
  {
    name: 'absolute-offsets', group: 'position',
    html: page('', `<div data-t=rel style="position:relative;height:200px">
      <div data-t=abs style="position:absolute;top:10px;left:20px;width:50px;height:50px"></div></div>`),
  },
  {
    name: 'absolute-static-position', group: 'position',
    html: page('', `<div data-t=o style="height:100px">
      <div style="height:30px"></div>
      <div data-t=abs style="position:absolute;width:50px;height:20px"></div></div>`),
  },
  {
    name: 'absolute-right-bottom', group: 'position',
    html: page('', `<div data-t=rel style="position:relative;width:300px;height:200px">
      <div data-t=abs style="position:absolute;right:10px;bottom:20px;width:50px;height:40px"></div></div>`),
  },
  {
    // Boxes anchored to the bottom of, or stretched over, an auto-height
    // containing block: placed before that block's height is known, they
    // must be corrected once it is (block, flex and grid containers).
    name: 'absolute-in-auto-height-block', group: 'position',
    html: page('', `<div data-t=blk style="position:relative;padding:10px">
        <div style="height:50px"></div>
        <div data-t=cover style="position:absolute;top:0;right:0;bottom:0;left:0"></div>
        <div data-t=badge style="position:absolute;right:4px;bottom:4px;width:8px;height:8px"></div>
        <div data-t=half style="position:absolute;left:0;top:50%;width:10px;height:50%"></div>
      </div>
      <div data-t=flex style="position:relative;display:flex;padding:12px 0;align-items:center">
        <span style="display:inline-block;height:40px">x</span>
        <div data-t=fcover style="position:absolute;inset:0"></div>
        <div data-t=fbottom style="position:absolute;left:0;bottom:0;width:20px">y</div>
      </div>
      <div data-t=grid style="position:relative;display:grid;padding:6px">
        <div style="height:30px"></div>
        <div data-t=gcover style="position:absolute;top:2px;bottom:2px;left:0;width:5px"></div>
      </div>`),
  },
  {
    // No doctype: quirks mode. Image-only lines have no strut, a line whose
    // text sits in an inline is as tall as that text, and `align` on an
    // image floats it (HTML rendering rules), as on Paul Graham's pages.
    name: 'quirks-line-height-and-image-align', group: 'position',
    html: `<html><head><style>html{font-family:'DejaVu Sans'}</style></head><body style="margin:0">
      <table cellspacing=0 cellpadding=0 width=435><tr><td data-t=spacer><img src="data:image/gif;base64,R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw==" height=5 width=1></td></tr>
      <tr valign=top><td><img data-t=bullet src="data:image/gif;base64,R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw==" width=12 height=14 align=left hspace=2><font size=2><a data-t=title href=#>Making Startups Powerful</a><img src="data:image/gif;base64,R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw==" height=2 width=1><br></font></td></tr></table>
      <div data-t=imgline><img src="data:image/gif;base64,R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw==" height=5 width=1></div>
      <table data-t=ct align=center width=100><tr><td data-t=ctd>centred table, text not</td></tr></table>
      <table data-t=rt align=right width=100><tr><td>r</td></tr></table><div style="clear:both"></div>
      <div align=center data-t=dc><span data-t=dcs>x</span></div></body></html>`,
  },
  {
    name: 'fixed-position', group: 'position',
    html: page('', `<div data-t=f style="position:fixed;top:10px;left:10px;width:30px;height:30px"></div>`),
  },
  {
    name: 'relative-offset', group: 'position',
    html: page('', `<div data-t=a style="position:relative;left:20px;top:10px;height:20px"></div>
      <div data-t=b style="height:20px"></div>`),
  },
  {
    name: 'absolute-percentage', group: 'position',
    html: page('', `<div data-t=rel style="position:relative;width:400px;height:200px">
      <div data-t=abs style="position:absolute;left:50%;width:50%;height:10%"></div></div>`),
  },

  {
    name: 'positioned-pseudo-out-of-flow', group: 'position',
    html: page('', `<div data-t=host style="position:relative;height:40px"><span class=a>host</span></div>
      <div data-t=next style="height:10px"></div>
      <style>.a::after{content:"";position:absolute;top:0;right:0;width:8px;height:8px}</style>`),
  },

  // ---- element metrics -------------------------------------------------
  {
    name: 'client-box-metrics', group: 'metrics',
    html: page('', `<div data-t=pad style="width:200px;height:100px;padding:10px;border:5px solid">
      <div style="width:300px;height:200px"></div></div>`),
  },
  {
    name: 'scroll-container-metrics', group: 'metrics',
    html: page('', `<div data-t=sc style="width:150px;height:80px;overflow-y:scroll;padding:5px">
      <div style="height:400px"></div></div>`),
  },
  {
    name: 'client-box-nested-overflow', group: 'metrics',
    html: page('', `<div data-t=o style="width:260px;border:3px solid;padding:6px">
      <div style="height:20px;margin-left:250px;width:60px"></div></div>`),
  },

  // ---- viewport & misc -------------------------------------------------
  {
    name: 'scrollbar-reserves-width', group: 'viewport',
    html: page('', `<div style="height:2000px">tall</div><div data-t=wide style="height:10px"></div>`),
  },
  {
    name: 'vh-unit', group: 'viewport',
    html: page('', `<div data-t=a style="height:50vh"></div>`),
  },
  {
    name: 'body-percent-height', group: 'viewport',
    html: page('html,body{height:100%}', `<div data-t=a style="height:50%"></div>`),
  },
  {
    name: 'aspect-ratio', group: 'viewport',
    html: page('', `<div data-t=a style="width:200px;aspect-ratio:16/9"></div>`),
  },
  {
    name: 'margin-auto-horizontal', group: 'viewport',
    html: page('', `<div data-t=p style="width:300px"><div data-t=a style="width:100px;margin:0 auto;height:10px"></div></div>`),
  },

  // ---- media queries (range syntax) ------------------------------------
  {
    name: 'media-range-gt', group: 'media',
    html: page('@media (width > 1000px) { #a { width: 120px; height: 40px } }',
      `<div data-t=a id=a></div>`),
  },
  {
    name: 'media-range-lt', group: 'media',
    html: page('@media (width < 1000px) { #a { width: 120px; height: 40px } }\n@media (width > 1200px) { #b { width: 90px; height: 30px } }',
      `<div data-t=a id=a></div><div data-t=b id=b></div>`),
  },
  {
    name: 'media-range-chained', group: 'media',
    html: page('@media (1000px < width <= 1400px) { #a { width: 300px; height: 25px } }',
      `<div data-t=a id=a></div>`),
  },
  {
    name: 'media-range-em', group: 'media',
    html: page('@media (width >= 40em) { #a { width: 77px; height: 15px } }',
      `<div data-t=a id=a></div>`),
  },
  {
    name: 'absolute-shrink-to-fit', group: 'position',
    html: page('', `<div style="position:relative;height:120px">
      <div data-t=a style="position:absolute;white-space:nowrap">Hello shrink to fit</div>
      <div data-t=b style="position:absolute;left:20px;white-space:nowrap">Hello left</div></div>`),
  },
  // Wikipedia's TimedMediaHandler play icon and the other half of CSS 10.3.7:
  // a 250px containing block, an abspos child with `margin: auto`. With
  // `left: 50%` and an `aspect-ratio` width the margins are 0 and the icon is
  // 50x50; with `left: 0; right: 0; width: 0` they take 125px a side.
  {
    name: 'abspos-auto-margin-250px', group: 'position',
    html: page(`
      #cb1 { position: relative; width: 250px; height: 147px; background: #eee }
      #p1 { position: absolute; left: 0; right: 0; top: 0; bottom: 0; display: block }
      #i1 { display: block; position: absolute; left: 50%; top: 50%;
            width: auto; height: min(50px, 70%); aspect-ratio: 1 / 1;
            margin: auto; transform: translate(-50%, -50%); background: rgba(255,0,0,.4) }
      #cb2 { position: relative; width: 250px; height: 60px; margin-left: 874px; background: #eee }
      #s2 { position: absolute; left: 0; right: 0; width: 0; height: 50px;
            margin: 0 auto; background: rgba(0,0,255,.4) }`, `
      <div id=cb1 data-t=cb1><a id=p1><span id=i1 data-t=i1></span></a></div>
      <div id=cb2 data-t=cb2><span id=s2 data-t=s2></span></div>`),
  },
  {
    name: 'media-range-height', group: 'media',
    html: page('@media (height >= 500px) { #a { width: 60px; height: 12px } }',
      `<div data-t=a id=a></div>`),
  },
  {
    name: 'media-aspect-ratio', group: 'media',
    html: page('@media (min-aspect-ratio: 1/1) { #a { width: 111px } }',
      `<div data-t=a id=a style="height:10px"></div>`),
  },
  {
    name: 'media-aspect-ratio-exact', group: 'media',
    html: page('@media (max-aspect-ratio: 2/1) { #a { width: 90px } }',
      `<div data-t=a id=a style="height:10px"></div>`),
  },

  // ---- named grid lines ------------------------------------------------
  // MDN's homepage grid: gutter/content lines, a full-bleed item, a named
  // row, a track span, and rows placed by the spec's phases. Chromium is the
  // reference for every one of them.
  {
    name: 'grid-named-lines-rows', group: 'grid',
    html: page(`#g { display: grid; width: 1265px;
        grid-template-columns: [extended-full-start] 16px [full-start] 1fr [content-start] minmax(0, 768px) [content-end] 1fr [full-end] 16px [extended-full-end];
        grid-template-rows: [top] 10px [main] 40px [bottom]; }
      #g > div { height: 20px }
      #a { grid-column: content }
      #b { grid-column: extended-full-start / extended-full-end }
      #d { grid-row: main }
      #e { grid-column: 2 / span 3 }`,
      `<div data-t=g id=g><div data-t=a id=a></div><div data-t=b id=b></div>
       <div data-t=d id=d></div><div data-t=e id=e></div></div>`),
  },
  {
    name: 'grid-line-name-spans-area', group: 'grid',
    html: page(`#g { display: grid; width: 400px;
        grid-template-columns: [full-start] 20px [content-start] 100px [content-end] 60px [full-end] 20px; }`,
      `<div data-t=g id=g><div data-t=a style="grid-column: content; height: 10px"></div>
       <div data-t=b style="grid-column: full-start / full-end; height: 10px"></div></div>`),
  },
  {
    name: 'grid-fixed-row-keeps-height', group: 'grid',
    html: page(`#g { display: grid; width: 100px; grid-template-rows: 10px 20px; }`,
      `<div data-t=g id=g><div data-t=a style="height: 40px"></div>
       <div data-t=b style="height: 5px"></div></div>`),
  },
  {
    name: 'grid-fr-row-from-content', group: 'grid',
    html: page(`#g { display: grid; width: 100px; grid-template-rows: 1fr 2fr; }`,
      `<div data-t=g id=g><div data-t=a style="height: 30px"></div>
       <div data-t=b style="height: 10px"></div></div>`),
  },

  // ---- script semantics ------------------------------------------------
  // A sticky (`y`) RegExp tokeniser. Chromium advances `lastIndex` past each
  // match and anchors at it; an engine that rescans from 0 either repeats the
  // same token or loops forever, and the text it writes changes width.
  {
    name: 'regex-sticky-tokeniser', group: 'script',
    html: page('#out { font-family: monospace; white-space: pre }',
      `<div data-t=out id=out></div>
       <script>
         const src = 'alpha = beta { gamma } dd';
         const re = /(\\s+)|([a-z]+)|([{}=])/y;
         let i = 0, n = 0, out = '';
         while (i < src.length && n < 60) {
           re.lastIndex = i;
           const m = re.exec(src);
           if (!m || re.lastIndex === i) { i++; continue; }
           out += '<' + m[0] + '>';
           i = re.lastIndex;
           n++;
         }
         const probe = /b/y;
         probe.lastIndex = 1;
         const at1 = probe.test('ab');
         const after = probe.lastIndex;
         const miss = probe.exec('ab');
         document.getElementById('out').textContent =
           out + '|' + n + ':' + at1 + ':' + after + ':' + (miss ? 'hit' : 'null') + ':' + probe.lastIndex;
       </script>`),
  },
  // ---- CSS nesting -----------------------------------------------------
  {
    name: 'nesting-selectors', group: 'nesting',
    html: page(`
      .page { width: 320px; padding: 10px; }
      .page {
        & > .head { height: 20px; }
        .body { height: 30px; border: 1px solid #000; }
        & .leaf { width: 40px; height: 12px; }
        &.on .label { width: 60px; height: 8px; }
      }`,
      `<div data-t=page class="page on">
        <div data-t=head class="head"></div>
        <div data-t=body class="body"><div data-t=leaf class="leaf"></div></div>
        <div data-t=label class="label"></div>
      </div>`),
  },
  {
    name: 'nesting-list-and-media', group: 'nesting',
    html: page(`
      .a, .b {
        padding: 5px;
        .x, .y { height: 10px; }
        @media (min-width: 500px) { & .z { height: 14px; } }
      }`,
      `<div data-t=a class="a"><div data-t=x class="x"></div><div data-t=z class="z"></div></div>
       <div data-t=b class="b"><div data-t=y class="y"></div><div data-t=z2 class="z"></div></div>`),
  },

  // ---- modern CSS colours ---------------------------------------------
  {
    name: 'modern-colour-spaces', group: 'color',
    html: page(`
      .oklch { background-color: oklch(0.7 0.1 120); color: oklab(0.7 -0.1 0.1); }
      .lab { background-color: lab(50% 40 30); color: lch(50% 40 30); }
      .p3 { background-color: color(display-p3 0.5 0.4 0.3); color: color(srgb-linear 0.2 0.4 0.6); }
      .linear { background-color: color(srgb-linear 0.2 0.4 0.6); color: color(srgb 1 0 0); }
      .oklch, .lab, .p3, .linear { width: 30px; height: 20px; }`,
      `<div data-t=a data-c=a class=oklch></div>
       <div data-t=b data-c=b class=lab></div>
       <div data-t=c data-c=c class=p3></div>
       <div data-t=d data-c=d class=linear></div>`),
  },
  {
    name: 'colour-mix-spaces', group: 'color',
    html: page(`
      .a { background-color: color-mix(in srgb, red 30%, blue); }
      .b { background-color: color-mix(in oklch, red, blue); }
      .c { background-color: color-mix(in oklab, red, blue); }
      .d { background-color: color-mix(in lab, red, blue); }
      .e { background-color: color-mix(in lch, red, blue); }
      .f { background-color: color-mix(in srgb, red 20%, blue 20%); }
      .g { color: #333; background-color: color-mix(in srgb, currentColor 25%, white); }
      .h { background-color: color-mix(in srgb, color-mix(in srgb, red, white) 50%, blue); }
      .i { background-color: color-mix(in oklch longer hue, red, blue); }
      .j { background-color: color-mix(in hsl, red, blue); }
      .k { background-color: color-mix(in display-p3, red, blue); }
      .a, .b, .c, .d, .e, .f, .g, .h, .i, .j, .k { width: 30px; height: 20px; }`,
      `<div data-t=a data-c=a class=a></div>
       <div data-t=b data-c=b class=b></div>
       <div data-t=c data-c=c class=c></div>
       <div data-t=d data-c=d class=d></div>
       <div data-t=e data-c=e class=e></div>
       <div data-t=f data-c=f class=f></div>
       <div data-t=g data-c=g class=g></div>
       <div data-t=h data-c=h class=h></div>
       <div data-t=i data-c=i class=i></div>
       <div data-t=j data-c=j class=j></div>
       <div data-t=k data-c=k class=k></div>`),
  },


  {
    name: 'modern-colour-spaces-extended', group: 'color',
    html: page(`
      .hwb { background-color: hwb(0 20% 40%); color: hwb(210 10% 20%); }
      .a98 { background-color: color(a98-rgb 0.5 0.25 0.75); color: color(prophoto-rgb 0.5 0.5 0.5); }
      .rec { background-color: color(rec2020 0.5 0.5 0.5); color: color(xyz-d50 0.2 0.3 0.4); }
      .xyz { background-color: color(xyz 0.4 0.3 0.2); color: color(xyz-d65 0.2 0.3 0.4); }
      .lab2 { background-color: lab(50 40 30); color: oklch(62.7955% 0.257683 29.2339); }
      .alpha { background-color: color(display-p3 1 0 0 / 25%); color: hwb(0 0% 0% / 50%); }
      .hwb, .a98, .rec, .xyz, .lab2, .alpha { width: 30px; height: 20px; }`,
      `<div data-t=a data-c=a class=hwb></div>
       <div data-t=b data-c=b class=a98></div>
       <div data-t=c data-c=c class=rec></div>
       <div data-t=d data-c=d class=xyz></div>
       <div data-t=e data-c=e class=lab2></div>
       <div data-t=f data-c=f class=alpha></div>`),
  },
  {
    name: 'relative-colours', group: 'color',
    html: page(`
      .r1 { background-color: rgb(from red r g b / 0.5); color: rgb(from red calc(r - 255) calc(g + 255) b); }
      .r2 { background-color: hsl(from red calc(h + 120) s l); color: hsl(from #808080 h s calc(l + 10)); }
      .r3 { background-color: hwb(from hwb(0 0% 0%) h calc(w + 50) b); color: hwb(from red h 25% 25%); }
      .r4 { background-color: oklch(from red l c calc(h + 180)); color: oklch(from red calc(l - 0.1) c h); }
      .r5 { background-color: lab(from red l a b); color: lab(from red calc(l - 10) a calc(b - 20)); }
      .r6 { background-color: color(from red display-p3 r g b / 50%); color: color(from red srgb-linear r g b); }
      .r7 { background-color: oklab(from red l a b); color: oklch(from oklch(none 0.2 40) l c h); }
      .r1, .r2, .r3, .r4, .r5, .r6, .r7 { width: 30px; height: 20px; }`,
      `<div data-t=a data-c=a class=r1></div>
       <div data-t=b data-c=b class=r2></div>
       <div data-t=c data-c=c class=r3></div>
       <div data-t=d data-c=d class=r4></div>
       <div data-t=e data-c=e class=r5></div>
       <div data-t=f data-c=f class=r6></div>
       <div data-t=g data-c=g class=r7></div>`),
  },

  // ---- CSS anchor positioning ------------------------------------------
  {
    name: 'anchor-basic-insets', group: 'anchor',
    html: page(`#a { position: absolute; left: 200px; top: 150px; width: 100px; height: 50px; anchor-name: --a; }
      #t { position: absolute; width: 40px; height: 20px; left: anchor(--a left); top: anchor(--a bottom); }`,
      `<div id=a data-t=a></div><div id=t data-t=t></div>`),
  },
  {
    name: 'anchor-position-anchor', group: 'anchor',
    html: page(`#a { position: absolute; left: 200px; top: 150px; width: 100px; height: 50px; anchor-name: --a; }
      #t { position: absolute; width: 40px; height: 20px; position-anchor: --a; left: anchor(left); top: anchor(bottom); }`,
      `<div id=a data-t=a></div><div id=t data-t=t></div>`),
  },
  {
    name: 'anchor-percent', group: 'anchor',
    html: page(`#a { position: absolute; left: 200px; top: 150px; width: 100px; height: 50px; anchor-name: --a; }
      #t { position: absolute; width: 40px; height: 20px; left: anchor(--a 25%); top: anchor(--a 25%); }`,
      `<div id=a data-t=a></div><div id=t data-t=t></div>`),
  },
  {
    name: 'anchor-position-area-grid', group: 'anchor',
    html: page(`#a { position: absolute; left: 200px; top: 150px; width: 100px; height: 50px; anchor-name: --a; }
      .t { position: absolute; width: 40px; height: 20px; position-anchor: --a; }
      .tl { position-area: top left; } .tc { position-area: top; } .tr { position-area: top right; }
      .ml { position-area: left; } .mc { position-area: center; } .mr { position-area: right; }
      .bl { position-area: bottom left; } .bc { position-area: bottom; } .br { position-area: bottom right; }`,
      `<div id=a data-t=a></div>
       <div class="t tl" data-t=tl></div><div class="t tc" data-t=tc></div><div class="t tr" data-t=tr></div>
       <div class="t ml" data-t=ml></div><div class="t mc" data-t=mc></div><div class="t mr" data-t=mr></div>
       <div class="t bl" data-t=bl></div><div class="t bc" data-t=bc></div><div class="t br" data-t=br></div>`),
  },
  {
    name: 'anchor-position-area-margin', group: 'anchor',
    html: page(`#a { position: absolute; left: 200px; top: 150px; width: 100px; height: 50px; anchor-name: --a; }
      #t { position: absolute; width: 40px; height: 20px; position-anchor: --a; position-area: bottom; margin: 5px; }`,
      `<div id=a data-t=a></div><div id=t data-t=t></div>`),
  },
  {
    name: 'anchor-missing-fallback', group: 'anchor',
    html: page(`#t { position: absolute; width: 40px; height: 20px; left: anchor(--missing left, 30px); top: anchor(--missing top, 12px); }`,
      `<div id=t data-t=t></div>`),
  },
  {
    name: 'anchor-try-flip-block', group: 'anchor',
    html: page(`#a { position: absolute; left: 200px; top: 740px; width: 100px; height: 50px; anchor-name: --a; }
      #t { position: absolute; width: 40px; height: 20px; position-anchor: --a; position-area: bottom; position-try-fallbacks: flip-block; }`,
      `<div id=a data-t=a></div><div id=t data-t=t></div>`),
  },
  {
    name: 'anchor-try-shorthand-flip', group: 'anchor',
    html: page(`#a { position: absolute; left: 200px; top: 740px; width: 100px; height: 50px; anchor-name: --a; }
      #t { position: absolute; width: 40px; height: 20px; position-anchor: --a; position-area: bottom; position-try: flip-block; }`,
      `<div id=a data-t=a></div><div id=t data-t=t></div>`),
  },
  {
    name: 'anchor-try-named-rule', group: 'anchor',
    html: page(`@position-try --above { top: anchor(--a top); bottom: auto; left: anchor(--a left); }
      #a { position: absolute; left: 200px; top: 740px; width: 100px; height: 50px; anchor-name: --a; }
      #t { position: absolute; width: 40px; height: 20px; top: anchor(--a bottom); left: anchor(--a left);
           position-try-fallbacks: --above; }`,
      `<div id=a data-t=a></div><div id=t data-t=t></div>`),
  },
  {
    name: 'anchor-size-wh', group: 'anchor',
    html: page(`#a { position: absolute; left: 200px; top: 150px; width: 100px; height: 50px; anchor-name: --a; }
      #t { position: absolute; width: anchor-size(--a width); height: anchor-size(--a height);
           left: anchor(--a left); top: anchor(--a bottom); }`,
      `<div id=a data-t=a></div><div id=t data-t=t></div>`),
  },
  {
    name: 'anchor-size-missing-fallback', group: 'anchor',
    html: page(`#t { position: absolute; width: anchor-size(--missing width, 60px); height: anchor-size(--missing height, 30px); left: 10px; top: 12px; }`,
      `<div id=t data-t=t></div>`),
  },
];

const wanted = process.argv.slice(2);
const selected = wanted.length
  ? CASES.filter((c) => wanted.includes(c.group) || wanted.includes(c.name))
  : CASES;
if (!selected.length) {
  console.error('no cases matched', wanted.join(' '));
  process.exit(2);
}
fs.mkdirSync(DIR, { recursive: true });
fs.mkdirSync('artifacts', { recursive: true });

const SAMPLE = `(function () {
  const out = { nodes: {} };
  for (const el of document.querySelectorAll('[data-t]')) {
    const r = el.getBoundingClientRect();
    out.nodes[el.getAttribute('data-t')] = {
      x: r.x, y: r.y, w: r.width, h: r.height,
      cw: el.clientWidth, ch: el.clientHeight,
      sw: el.scrollWidth, sh: el.scrollHeight,
    };
  }
  const probes = document.querySelectorAll('[data-c]');
  if (probes.length) {
    const cv = document.createElement('canvas');
    cv.width = 1; cv.height = 1;
    const ctx = cv.getContext('2d');
    const sample = (css) => {
      ctx.clearRect(0, 0, 1, 1);
      ctx.fillStyle = css;
      ctx.fillRect(0, 0, 1, 1);
      return Array.from(ctx.getImageData(0, 0, 1, 1).data);
    };
    out.colors = {};
    for (const el of probes) {
      const cs = getComputedStyle(el);
      out.colors[el.getAttribute('data-c')] = {
        bg: sample(cs.backgroundColor),
        fg: sample(cs.color),
      };
    }
  }
  const de = document.documentElement;
  out.doc = { clientWidth: de.clientWidth, scrollWidth: de.scrollWidth, scrollHeight: de.scrollHeight };
  return JSON.stringify(out);
})()`;

const browser = await chromium.launch({ args: ['--no-sandbox'] });
const results = [];

for (const c of selected) {
  const file = path.join(DIR, `${c.group}--${c.name}.html`);
  fs.writeFileSync(file, c.html);
  const url = 'file://' + path.resolve(file);
  const entry = { name: c.name, group: c.group, file, chrome: null, veyra: null, diffs: [], error: null };

  try {
    const p = await browser.newPage({ viewport: { width: WIDTH, height: HEIGHT }, deviceScaleFactor: 1 });
    await p.goto(url, { waitUntil: 'load' });
    entry.chrome = JSON.parse(await p.evaluate(SAMPLE));
    await p.close();
  } catch (e) {
    entry.error = 'chromium: ' + String(e).split('\n')[0];
  }

  try {
    const out = execFileSync('./target/release/veyra', ['eval', url, SAMPLE, '--width', String(WIDTH), '--height', String(HEIGHT)], {
      encoding: 'utf8', timeout: 60000,
    });
    const line = out.split('\n').reverse().find((l) => l.startsWith('{"nodes"'));
    entry.veyra = line ? JSON.parse(line) : null;
    if (!entry.veyra) entry.error = (entry.error ? entry.error + '; ' : '') + 'veyra: no JSON';
  } catch (e) {
    entry.error = (entry.error ? entry.error + '; ' : '') + 'veyra: ' + String(e).split('\n')[0];
  }

  if (entry.chrome && entry.veyra) {
    for (const key of Object.keys(entry.chrome.nodes)) {
      const a = entry.chrome.nodes[key];
      const b = entry.veyra.nodes[key];
      if (!b) {
        entry.diffs.push({ key, kind: 'missing' });
        continue;
      }
      // Geometry and the metrics script reads off an element: `clientWidth`
      // excludes borders and scrollbars, `scrollWidth` covers overflow.
      for (const k of ['x', 'y', 'w', 'h', 'cw', 'ch', 'sw', 'sh']) {
        const d = Math.abs(a[k] - b[k]);
        if (d > TOLERANCE) {
          entry.diffs.push({ key, kind: k, chrome: round(a[k]), veyra: round(b[k]), delta: round(d) });
        }
      }
    }
    for (const key of Object.keys(entry.chrome.colors || {})) {
      const a = entry.chrome.colors[key];
      const b = entry.veyra.colors && entry.veyra.colors[key];
      if (!b) {
        entry.diffs.push({ key, kind: 'color-missing' });
        continue;
      }
      for (const ch of ['bg', 'fg']) {
        for (let i = 0; i < 4; i++) {
          const delta = Math.abs(a[ch][i] - b[ch][i]);
          if (delta > 2) {
            entry.diffs.push({
              key: `${key}.${ch}[${i}]`, kind: 'color',
              chrome: a[ch].join(','), veyra: b[ch].join(','), delta,
            });
          }
        }
      }
    }
    for (const k of ['clientWidth', 'scrollWidth', 'scrollHeight']) {
      const d = Math.abs(entry.chrome.doc[k] - entry.veyra.doc[k]);
      if (d > TOLERANCE) {
        entry.diffs.push({ key: 'document', kind: k, chrome: entry.chrome.doc[k], veyra: entry.veyra.doc[k] });
      }
    }
  }
  results.push(entry);
}
await browser.close();

function round(n) { return Math.round(n * 100) / 100; }

const report = {
  generatedAt: new Date().toISOString(),
  viewport: `${WIDTH}x${HEIGHT}`,
  tolerance: TOLERANCE,
  cases: results,
};
fs.writeFileSync('artifacts/layout-conformance.json', JSON.stringify(report, null, 2));

let passed = 0;
const byGroup = {};
for (const r of results) {
  const ok = !r.error && r.diffs.length === 0;
  if (ok) passed++;
  byGroup[r.group] ??= { total: 0, passed: 0 };
  byGroup[r.group].total++;
  if (ok) byGroup[r.group].passed++;
  console.log(`${ok ? 'PASS' : 'FAIL'} ${r.group}/${r.name}${r.error ? '  error=' + r.error : ''}`);
  for (const d of r.diffs.slice(0, 6)) {
    console.log(`       ${d.key}.${d.kind}: chrome=${d.chrome ?? '-'} veyra=${d.veyra ?? '-'}${d.delta ? ' delta=' + d.delta : ''}`);
  }
}
console.log('');
for (const [g, s] of Object.entries(byGroup)) console.log(`${g}: ${s.passed}/${s.total}`);
console.log(`TOTAL ${passed}/${results.length} cases match Chromium (tolerance ${TOLERANCE}px)`);
process.exitCode = passed === results.length ? 0 : 1;

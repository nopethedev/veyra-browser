//! The user-agent stylesheet: the browser's default presentation.

pub const UA_CSS: &str = r#"
html, body, div, p, h1, h2, h3, h4, h5, h6, ul, ol, li, dl, dt, dd, blockquote, pre,
table, form, fieldset, figure, figcaption, header, footer, nav, main, section, article,
aside, address, hr, center, dir, menu, details, summary, dialog, legend, article {
  display: block;
}
head, script, style, title, meta, link, base, template, noscript, datalist, param, source, track {
  display: none;
}
html {
  font-family: DejaVu Sans;
  font-size: medium;
  color: #000000;
}
/* No `line-height` here: Chromium's UA sheet sets none, so a page's
   `html { line-height: 1.5 }` is inherited by the body. Declaring it here
   overrode that and every descendant fell back to 1.2 (MDN's body measured
   19.2px instead of 24px, and every heading was 20% short). */
body {
  margin: 8px;
}
h1 { font-size: 2em; font-weight: bold; margin: 0.67em 0; }
h2 { font-size: 1.5em; font-weight: bold; margin: 0.83em 0; }
h3 { font-size: 1.17em; font-weight: bold; margin: 1em 0; }
h4 { font-size: 1em; font-weight: bold; margin: 1.33em 0; }
h5 { font-size: 0.83em; font-weight: bold; margin: 1.67em 0; }
h6 { font-size: 0.67em; font-weight: bold; margin: 2.33em 0; }
p { margin: 1em 0; }
blockquote { margin: 1em 40px; }
figure { margin: 1em 40px; }
ul, ol, dir, menu { margin: 1em 0; padding-left: 40px; }
ul ul, ul ol, ol ul, ol ol { margin: 0; }
li { display: list-item; }
dl { margin: 1em 0; }
dd { margin-left: 40px; }
pre {
  font-family: monospace;
  white-space: pre;
  margin: 1em 0;
}
code, kbd, samp, tt { font-family: monospace; }
a:link { color: #0000ee; text-decoration: underline; cursor: pointer; }
a:visited { color: #551a8b; text-decoration: underline; cursor: pointer; }
a:link:active, a:visited:active { color: #ee0000; }
b, strong { font-weight: bold; }
i, em, cite, var, dfn { font-style: italic; }
u, ins { text-decoration: underline; }
s, strike, del { text-decoration: line-through; }
small { font-size: 0.83em; }
big { font-size: 1.17em; }
mark { background-color: #ffff00; color: #000000; }
sup { vertical-align: super; font-size: 0.83em; }
sub { vertical-align: sub; font-size: 0.83em; }
hr {
  display: block;
  border: 1px inset #999999;
  margin: 0.5em auto;
  height: 0px;
}
img { display: inline; }
center { text-align: -webkit-center; }
table {
  display: table;
  border-collapse: separate;
  border-spacing: 2px;
  border-color: #808080;
  text-align: start;
}
thead { display: table-header-group; vertical-align: middle; }
tbody { display: table-row-group; vertical-align: middle; }
tfoot { display: table-footer-group; vertical-align: middle; }
tr { display: table-row; vertical-align: inherit; }
td, th { display: table-cell; padding: 1px; vertical-align: inherit; }
th { font-weight: bold; text-align: center; }
caption { display: table-caption; text-align: center; }
colgroup { display: table-column-group; }
col { display: table-column; }
input, button, select, textarea {
  font-family: DejaVu Sans;
  font-size: 13.333px;
  display: inline-block;
}
/* Chromium's html.css: in standards mode text-like inputs and <textarea>
   are content-box (`<input style="width:40px">` is 48px wide with its 2px
   border and padding) while buttons, choice inputs, search, color, <select>,
   <progress> and <meter> are border-box. Quirks mode makes every input but
   the image type border-box (QUIRKS_CSS). An auto-width text field is its
   intrinsic width plus padding and border either way. */
input, textarea { box-sizing: content-box; }
button, select, meter, progress,
input[type="search"], input[type="checkbox"], input[type="radio"],
input[type="button"], input[type="submit"], input[type="reset"], input[type="color"] {
  box-sizing: border-box;
}
input[type="text"], input[type="search"], input[type="email"], input[type="password"],
input[type="number"], input[type="tel"], input[type="url"], input:not([type]) {
  border: 2px inset #767676;
  padding: 1px 2px;
  background-color: #ffffff;
  cursor: text;
}
/* Chromium's computed defaults; the 2px inset/outset borders paint as its
   1px rounded outline (see the painter). */
input[type="date"], input[type="time"], input[type="datetime-local"],
input[type="month"], input[type="week"] {
  border: 2px inset #767676;
  padding: 0 1px;
  background-color: #ffffff;
  cursor: text;
}
input[type="color"] {
  border: 1px solid #000000;
  padding: 1px 2px;
  background-color: #efefef;
  width: 50px;
  height: 27px;
  cursor: pointer;
}
input[type="file"] { cursor: default; }
textarea {
  border: 1px solid #767676;
  padding: 2px;
  background-color: #ffffff;
  display: inline-block;
  white-space: pre-wrap;
  cursor: text;
}
button {
  border: 2px outset #000000;
  padding: 1px 6px;
  background-color: #efefef;
  text-align: center;
  cursor: pointer;
  min-height: 21px;
}
input[type="submit"], input[type="button"], input[type="reset"] {
  border: 2px outset #000000;
  padding: 1px 6px;
  background-color: #efefef;
  text-align: center;
  width: auto;
  height: auto;
  cursor: pointer;
}
input[type="checkbox"], input[type="radio"] {
  width: 13px;
  height: 13px;
  margin: 3px;
  cursor: pointer;
  border: 1px solid #767676;
  background-color: #ffffff;
}
input[type="hidden"] { display: none; }
input[type="range"] { width: 129px; height: 16px; }
input[type="file"] { width: auto; border: none; background: transparent; }
select {
  border: 1px solid #767676;
  background-color: #ffffff;
  padding: 0;
  cursor: pointer;
}
select[multiple] { padding: 0; border-radius: 2px; }
option { display: block; padding: 0 2px; }
fieldset {
  border: 1px solid #808080;
  margin: 0 2px;
  padding: 0.35em 0.75em 0.625em;
}
legend { padding: 0 2px; }
details > summary { display: block; cursor: pointer; }
details > summary:first-of-type {
  display: list-item;
  list-style-type: disclosure-closed;
  list-style-position: inside;
}
details[open] > summary:first-of-type { list-style-type: disclosure-open; }
dialog {
  position: absolute;
  left: 0; right: 0;
  margin: auto;
  border: 1px solid #000;
  padding: 1em;
  background: #fff;
}
dialog:not([open]) { display: none; }
[hidden] { display: none !important; }
/* HTML §15.3.1: a slot generates no box of its own; its assigned nodes
   (or fallback content) take its place in the flat tree. */
slot { display: contents; }
q::before { content: "\0022"; }
q::after { content: "\0022"; }
iframe { display: inline-block; box-sizing: content-box; border: 2px inset #999; }
canvas, video { display: inline-block; }
video { object-fit: contain; }
br { display: inline; }
"#;

/// Chromium's quirks-mode additions (html.css `quirks.css`): tables do not
/// inherit font and text properties from their context, a form keeps a
/// bottom margin, and aligned images get a little horizontal space.
pub const QUIRKS_CSS: &str = r#"
table {
  white-space: normal;
  font-weight: normal;
  font-size: medium;
  font-style: normal;
  text-align: start;
}
form { margin-bottom: 1em; }
input:not([type="image"]), textarea { box-sizing: border-box; }
img[align="left"] { margin-right: 3px; }
img[align="right"] { margin-left: 3px; }
"#;

# r203 layout: flex ancestor guard analysed, no code change

Tree unchanged (`e462ab01`). No edit landed.

Guard at layout.rs ~7447: when the candidate `.line` shrinks 4 px, its parent
`.body` is `display:flex; flex-direction:column` with auto height. The walk
currently declines any non-block ancestor unless it is an inline/table cell
with definite height and a single child. Loosening it to accept the flex
column is not enough for a correct fix:

- `.body` (flex column, auto height): following `.line` siblings shift down
  by delta and `.body` height grows by delta. The walk's sibling shift and
  auto-height list model this correctly.
- Next ancestor `.comment` (flex row, auto height): its height changes because
  `.body` is the tallest item, but following siblings (`.avatar`) must NOT
  shift vertically. The walk unconditionally shifts following siblings by
  delta in y, so allowing this level as-is gives wrong boxes.
- Next ancestor `#comments` (flex column, `flex: 1 1 auto`, `min-height: 0`):
  its used height is fixed by the parent flex layout, but its computed style
  height is auto, so the auto-height list would grow it wrongly.

A correct fix needs the ancestor walk to be direction-aware for flex parents
(shift following siblings in the main axis only, or none on a cross-axis
change) and to treat flex items with definite used height as absorbing.
That is a larger change than the turn allows. No measurement, no gate; no
speed claim. Even-tick candidate stays `.html` (3941 boxes) until this is
done.

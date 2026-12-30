# r202 layout: candidate walk narrowed off <html>, then declined on flex ancestor, reverted

Tree unchanged (`e462ab01`). Edit tried: let the candidate walk stop at
block-level flex/grid containers (`LayoutKind::Flex|Grid`, display Flex|Grid)
in `relayout_subtree` and `relayout_subtree_single`. Build passed; geometry
checksum 345824525, 400 rows, 5400 reads.

Debug run (`debug.err`), 5 offline watch_like_bench runs not needed because the
debug timings already show no win: even ticks no longer pick `<html>`; they now
pick `.line` (candidate `.line` w 644->644 h 16->12 delta -4.0 boxes=1), then
`declined: an ancestor is not a plain block` (the `.body` parent is
display:flex column). The fallback still costs 232-380 ms per even tick
(before: 166-231 ms), so flush_layout does not fall. Reverted; no gate, no
full gates; no speed claim.

Next fix: allow the relayout guard for the flex-column parent (`body` with
auto height, flex-direction column) when the dirty child's height delta only
shifts following siblings and the flex ancestor's computed height is auto;
stop there, not at `<html>`.

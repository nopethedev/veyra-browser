# r192 layout: child vec pre-reserve tried, no separation, reverted

HEAD `e462ab01`. No code landed; tree unchanged.
Edit: `layout_flow` pre-reserves `children` and `inline_items` from
`doc.children(node).len()`. Build passed, checksum 345824525 held.
Paired vs r182 binary (same checksum, 20 pairs, `gate-block0-flush_ms.json`):
base median 22.393 (spread 17.626), branch median 22.369 (spread 25.427),
paired median -0.347 ms, 10/20 negative, p 1.0, rules (a) and (b) fail.
Host spread 17-25 ms swamps it; reverted. Shaped-text reuse was not
implemented. No gate/full gates; no speed claim.

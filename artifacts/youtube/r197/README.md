# r197 layout: measurement of r194-r196 batch, dropped and reverted

Parent `e462ab01`; batch head `2c508a66`. Not pushed/merged; main `15aca54`.
Checksums 345824525 both sides.

Paired `flush_ms`, 30 clean pairs, load1 1.04-1.27, one block
(`gate-block0-flush_ms.json`): base median 14.005 (spread 15.945), branch
median 14.439 (spread 13.595), paired median +0.263 ms (slower), 12/30
negative, p 0.362, rule (a) fail, rule (b) fail. No separation.

Per-phase split, one profile run per side (ms per fixture, mean over 5 full
passes): parent `layout_full_doc` 2.432, `full_boxes` 11.421, `full_children`
6.788, `full_style` 0.010; head 2.562, 12.034, 7.169, 0.012. Own-box work
(parent 4.633, head 4.865) and recursion both rose slightly; no win.
Offline bench wall time not run (turn budget).

Decision: drop the batch and revert to the `e462ab01` tree state in one
revert commit. No strict gate or full gates (batch dropped). Next candidate:
none of these allocation hints carry; aim at the 4.6 ms summed own-box work
split (text measure/shaping) or at the DOM/style prep outside layout.

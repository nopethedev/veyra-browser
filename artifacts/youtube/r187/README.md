# r187 layout: no code change

Tree identical to `0452a7bc` (code `cf7713f5`). No cut landed in r187.

I read the `layout_children` path in `try_patch_block_children` (the reused
child loop that copies ~400 `ChildBox` handles and ~800 text `Rc` clones per
block patch, plus the fresh row layout). Each piece is already a pointer
clone or dense lookup. I did not find a batched change I could implement,
build, measure, gate and fully test inside the turn, so I did not edit code
and did not claim a speedup.

The start profile dump is in `profile-start.err`. Gate and full gates not
re-run: tree byte-identical to `0452a7bc`, so r182 numbers apply (gate rule
(b) 4/4 blocks, rule (a) only quiet block 3: paired -4.801 ms, 30/0,
p 1.86e-9; cargo 941/0/1, conformance 155/155, testsite 164/164, offline 9/9
each, live 4 runs clean). No speed claim.

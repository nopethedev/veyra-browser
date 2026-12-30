# r186 layout: profile ranking, no code change

Tree identical to `7b4bee6c` (code `cf7713f5`). No code change landed, so
r182 gate and full-gate numbers still apply.

Profile dump (one run, `profile-before.err`, `VEYRA_PROFILE_FLUSH=1`, ms per
fixture): total 17.606, layout 15.305. Top layout phases:
1. layout_full_doc 2.132 (1 call)
2. layout_children 1.943 (104 calls)
3. layout_other 1.936
4. layout_finish_incr 1.805 (80 calls)
5. layout_finish_full 1.073 (43 calls)
(fragment_group 1.014, layout_post_swap 0.958 next.)

No change was implemented in r186: the turn budget ended during the ranking
step. No speed claim.

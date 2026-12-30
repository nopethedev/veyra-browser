# r216 memory: intern whole computed styles

Per-StyleEngine intern table keyed by a cheap fingerprint (inline layout and
typography fields, colors, lengths) with full style equality confirmation.
Both put_style/set_style inserts and the line-height resolution step re-intern.
Styles stay Rc<ComputedStyle>; existing Rc::make_mut writes clone on write, so
a mutation yields a new value and leaves other nodes alone. same_layout still
copies only paint-only fields.

watch_like: 3946 styles for 6151 DOM nodes -> 30 unique style values
(30/3946); RSS 66 MB on a single probe (table median below).
Checksum 345824525 / 400 rows / 5400 reads. cargo test --workspace 941/0/1.
Offline 9/9 both, paint diff 0 errors 0. Conformance 155/155. Testsite
163/164 veyra (WebGL sandbox only), 164/164 chromium. RAM in ram.txt.

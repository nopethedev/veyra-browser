# r215 memory: StyleExtras final fields and full verification

Moved font_family, container_name, content and transform_functions into
Rc<StyleExtras>. Fixed same_layout to copy only paint-only extras fields
(font_family/content/transform are layout-affecting; sharing all extras broke
geometry_flush_cache reattach). Final size_of::<ComputedStyle>() = 1000 bytes
(3064 in r209; -2064 B/style => 8.145 MB raw on 3946 styles in watch_like).
Checksum 345824525 / 400 rows / 5400 reads. cargo test --workspace 941/0/1
(shared_worker flaky passed isolated). Offline 9/9 both, paint diff 0 errors 0.
Conformance 155/155. Testsite veyra 163/164 (only WebGL sandbox fail),
chromium 164/164. RAM table: see ram.txt.

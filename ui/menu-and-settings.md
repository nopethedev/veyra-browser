# The toolbar menu and the settings page

Two surfaces, both drawn by Veyra itself:

- the **three-dot menu** (and the page context menu) is part of the desktop
  shell's software chrome — Rust, not HTML;
- the **settings page** is the engine's own `veyra://settings` document — HTML
  and CSS rendered by the Veyra engine, so it uses the cascade, flexbox, media
  queries and form controls the engine already has.

No new dependency, framework or web view was added for either.

## The shell chrome (Rust)

`crates/veyra-shell/src/lib.rs` is the desktop window: tabs, address bar,
bookmarks bar, history/bookmarks overlays, developer panel, and now the menus.
Everything is drawn with `veyra_paint::Canvas` (`fill_rect`,
`fill_round_rect`, `stroke_round_rect`, `draw_text`); the window backend
(`minifb`) only supplies pixels and input.

- **Palette** — `Palette::of(dark)` holds every colour of the chrome. Light is
  Chrome's light chrome: white toolbar, `#dee1e6` tab strip, `#f1f3f4` address
  bar, `#dadce0` separators, `#202124` text, `#5f6368` secondary text, one blue
  accent `#1a73e8`. Dark keeps the same structure (`#292a2d` surfaces,
  `#8ab4f8` accent). The palette is re-read from the settings on every frame,
  so changing the theme on the settings page repaints the window.
- **Toolbar right side**, left to right: `H` (history, hidden below 560px), the
  bookmark star, and the three-dot button. The address bar ends 116px before
  the window edge.

### Menu model (`crates/veyra-shell/src/menu.rs`)

`MenuItem { id, label, hint, enabled, reason, kind, divider }` with
`kind ∈ { Action, Separator, Zoom }`. A row that cannot work is still listed,
with `enabled: false` and a non-empty `reason`; `Menu::missing_reasons()`
returns the ids that break that rule, and a test holds both menus to it.

`Menu` holds the items, the anchor rect, placement, keyboard focus, pointer
hover and the footer note. Geometry:

- width 304px (clamped to `window - 16`), rows 30px, separators 7px, footer
  28px — 19 rows plus separators fit under the toolbar in a 768px window;
- placed 4px under the anchor when it fits, otherwise **flipped above** it,
  otherwise clamped to the window; a context menu opens with its left edge at
  the pointer (`align_left`), the toolbar menu right-aligns with its button;
- `item_at(x, y)` maps a point to a row, `move_focus(±1)` walks the rows and
  skips separators and disabled rows (as Chrome does).

### Behaviour

| Input | Menu |
|---|---|
| three-dot button, `Menu` key, `Alt+F` | open the toolbar menu; focus lands on New tab |
| right mouse button | open the page context menu at the pointer |
| outside click | close, and the click does nothing else |
| `Escape` | close; focus stays on the three-dot button |
| window blur (`!window.is_active()`) | close |
| `Up` / `Down` | move the highlight, skipping disabled rows |
| `Enter` | run the focused row |
| any other key / typed character | swallowed while a menu is open |

Hovering or focusing a row writes its hint — or, for a disabled row, its
reason — into the 28px footer of the menu, so no row is silent. The focused
row gets a blue-tinted fill and a 1px accent outline; the hovered row a grey
fill. Disabled rows are drawn in the secondary text colour with a `not built`
mark.

### Rows

Working: New tab, History, **Downloads** (`veyra://downloads`), Bookmarks, Cut,
Copy, Paste, the **zoom row**, **Print…** (PNG sheets), **Find in page**,
**Save page as…**, **Save page with assets**, Settings (`veyra://settings`),
**Help** (the About section of settings) and **About Veyra** (`veyra://about`).

Still off, with the reason on the row: New window (the shell runs one window),
New incognito window, Cast… and Share….

Disabled, with the reason they show on hover:

| Row | Reason |
|---|---|
| New window | Veyra opens one window; a second window is not built yet. |
| New incognito window | Private browsing is not built into the engine yet. |
| Cast… | There is no cast target discovery yet. |
| Share… | There is no share sheet on this platform. |

Context menu: Back and Forward work and say why they are off when the tab has
no history in that direction; Reload works; Inspect opens the developer panel
with the element picker; Save page as… and View page source work. Copy link
address stays disabled: there is no link detection under the pointer.

### Find, save, print and downloads

- **Find in page (Ctrl+F):** a bar over the page with the query, `N of M`,
  previous, next and close. Typing searches on every keystroke, Enter and
  Shift+Enter step with wrap-around, Esc closes and clears the tints. A query
  may have spaces and may cross an inline element (`hel<b>lo</b>`): it is one
  match with one tint per fragment.
- **Print… (Ctrl+P):** one PNG sheet per screenful in the downloads folder.
- **Save page as… (Ctrl+S):** the source the server sent.
  **Save page with assets** writes `<page>_files/` with the same-origin images,
  styles and scripts and rewrites those links so the copy opens offline;
  cross-origin links are left alone and counted in the row.
- **View page source** in the page context menu (Ctrl+U): a read-only tab of
  the source.
- **Downloads (Ctrl+J):** every saved file with its size, state, source and
  Open/Reveal actions; the list survives a restart.

The zoom row is below; the sections are unchanged.

### The zoom row

The row shows the current percent and three buttons: −, ↺ (reset to 100%) and
+. It steps Chrome's ladder only — 50, 67, 75, 80, 90, 100, 110, 125, 150, 175,
200, 250, 300, 400, 500 — and the footer shows the value with the shortcuts.
`Ctrl +`, `Ctrl -` and `Ctrl 0` do the same from the keyboard.

The value is stored **per origin** (`scheme://host[:port]`) in `settings.tsv` as
`zoom_site=origin|percent`, and the appearance row sets the default for sites
without their own value. Zoom shrinks the CSS viewport and raises the raster
density, so the page reflows and re-rasterises; see
[page zoom](../docs/HANDOFF.md#page-zoom-and-the-desktop-colour-scheme-2026-12-11).

## The settings page (engine HTML)

`crates/veyra-engine/src/settings.rs` holds the model, the bridge and
`settings_html()`.

- `Settings` lives beside the profile (`settings.tsv`, one `key=value` per
  line). Unknown keys are ignored, so old files load, and every field has a
  first-run default. Saves are atomic enough for a shell: the file is written
  whole on each change.
- `window.veyra.getSettings()` / `setSetting(key, value)` is installed only on
  `veyra://settings` documents. The value keeps its JS type: booleans for the
  checkboxes, strings for the selects, numbers for font size and zoom.
- The document is a 52px header, a 228px sidebar of eight sections
  (Appearance, Search engine, On startup, Privacy and security, Downloads,
  Extensions, Languages, About Veyra) and a 680px content pane of 40px rows,
  1px `#dadce0` card borders and `#e8eaed` row separators. Below 720px the
  sidebar becomes a wrapped row of chips and each select takes the full width.
- `window.location.hash` picks the first section, so `veyra://settings#about`
  opens About.

| Setting | Stored | Takes effect |
|---|---|---|
| Theme (system / light / dark) | yes | chrome palette, and `prefers-color-scheme` for pages (`Page::set_media_dark`, applied by `Browser::apply_settings`). `system` follows the desktop scheme the shell reads every two seconds (`gsettings`, `defaults`, the Windows registry), and draws light when the desktop cannot be read; the row says which it is. |
| Search engine | yes | the address bar builds its query URL with it (`settings::search_url`) |
| JavaScript sandbox, user scripts | yes | the next page load (existing behaviour) |
| Extensions | from the extension host | enable/disable and remove work |
| Font size | yes | **not yet** — the renderer has one default text size, and it is separate from zoom |
| Page zoom | yes, per origin plus a default | the next layout: CSS viewport / zoom, raster density x zoom, pointer and wheel divided by zoom |
| On startup | yes | **not yet** — the window always opens the New Tab page |

Rows that cannot work at all say so on the row instead of offering a dead
control: third-party cookies, Safe Browsing, downloads (location, ask where to
save), language, spell check, the browser update check, and managing custom
search engines.

## Screenshots without a window

`veyra chrome <out.png> [--url U] [--width N] [--height N] [--menu]
[--section NAME] [--wait MS]` builds a `Browser`, loads the URL, optionally
clicks a settings sidebar row, composes one shell frame with `Shell::headless`
and writes it as a PNG. It needs no display, so the menu and the settings page
can be checked on a build machine.

## Tests

- `menu.rs`: below/above placement, flip, right-edge clamping, left-aligned
  context menu, hit testing, keyboard skipping, disabled-row reasons, hover
  note, zoom button order.
- `lib.rs` (`mod ui_tests`): both menus list every Chrome row, no row breaks
  the disabled-with-reason rule, open/close, outside click, flip in a short
  window, disabled row shows its reason and stays open, palette follows theme.
- `settings.rs` (`mod settings_tests`): first-run defaults, save/load
  round-trip, rejection of unknown keys and values, an old file without the new
  keys, search URL construction, the eight settings panes and the
  `not built yet` marks.

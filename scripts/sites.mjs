// The page set shared by the compatibility sweep and the performance sweep.
//
// Keeping one list means a perf number and a pixel number always describe the
// same page at the same viewport, which is how the performance round compares
// against the fidelity baseline.
//
// `SITES` is the original six-page core set; `WIDE` adds ~25 more pages of
// many kinds. `allSites({ wide: true })` is the 31-page set the compatibility
// sweep uses with `--set=wide`.

export const SITES = [
  {
    name: 'markdown-guide',
    label: 'Markdown Guide — Basic Syntax',
    category: 'docs / markdown',
    url: 'https://www.markdownguide.org/basic-syntax/',
    causes: [
      'Lazy images keep Chromium’s zero-height placeholder until they approach the viewport, and DocSearch initializes; the document is 455 px shorter at 1024 (22748 vs 23203) and 326 px at 1440 (21860 vs 22186), and text/glyph rasterisation dominates the remaining diff.',
      'The one remaining console error is ethicalads returning HTTP 403 (a third-party ad request), not a Veyra script failure.',
    ],
  },
  {
    name: 'danluu',
    label: 'Dan Luu — static blog',
    category: 'static blog',
    url: 'https://danluu.com/',
    causes: [
      '`line-height: normal` resolves to the font’s 19 px height; the document is 7026 px against Chromium’s 7023 px.',
      'One long hyphenated link row still measures 38 px instead of 19 px (the `SWE-Bench` title), shifting later rows by 19 px; this is an unfinished line-breaking/max-content interaction, and glyph rasterisation accounts for the rest. There is no JS failure.',
    ],
  },
  {
    name: 'npr-text',
    label: 'NPR (text) — article',
    category: 'news article',
    url: 'https://text.npr.org/nx-s1-6066553',
    causes: [
      'Line heights now match; list rows differ by at most 1 px from fractional margin accumulation, and the document is 2222 px against Chromium’s 2244 px.',
      'Glyph rasterisation accounts for most differing pixels; no JS or network failure occurs.',
    ],
  },
  {
    name: 'dawn-product',
    label: 'Dawn demo store — product',
    category: 'shop product',
    url: 'https://theme-dawn-demo.myshopify.com/products/puff-olive-leaf',
    causes: [
      'The variant pills form three rows of two 45 px apart, the clip-hidden skip link stays out of paint, and the product description now matches Chromium at 304 px (86.4 + 201.6 px paragraphs, 16 px margins); the accordion summary and details are 50 px, matching Chromium.',
      'The page is 10 px taller at 1024 (3466 vs 3456) and 11 px taller at 1440 (3781 vs 3770), so the description subtree is no longer dropped; product recommendations now stay unloaded until their section enters the viewport, as they do in Chromium.',
      'Theme scripts still throw three errors (inline items is not defined, a module await error, portable-wallets parse); glyph positions and the image texture account for most remaining differing pixels.',
    ],
  },
  {
    name: 'gridbyexample',
    label: 'Grid by Example — examples',
    category: 'CSS grid',
    url: 'https://gridbyexample.com/examples/',
    causes: [
      'The header matches Chromium at both widths (`y=26, h=285`) with its `/img/inflicted.png` texture, and all 37 example cards now match: 0 card-height and 0 description-height differences, complete page heights 11910/7434 exactly, tracks 444.797px ×2 at 1024 and 300px ×4 at 1440.',
      'Remaining differing pixels are texture/glyph rasterisation and the absent visible 193x28 Twitter follow iframe; there is no track-size or wrap error left.',
    ],
  },
  {
    name: 'bootstrap-docs',
    label: 'Bootstrap 5.3 — Getting started',
    category: 'flexbox + sticky header',
    url: 'https://getbootstrap.com/docs/5.3/getting-started/introduction/',
    causes: [
      'The 3rem gutter now resolves: .bd-layout padding is 24 px and the document is 5400 px against Chromium’s 5427 px (4830 vs 4857 at 1440).',
      'The navbar ::after gradient fills only the top ~15 px of the 64 px header instead of stretching to its inset, and the Bootstrap logo/sidebar/TOC icon paths do not paint the same; no JS errors occur.',
    ],
  },
];

// The wide sweep: ~30 pages across kinds of site, used to rank bugs by how
// many distinct pages each one affects rather than tuning to the six above.
export const WIDE = [
  ['lite-cnn', 'CNN Lite — front page', 'news index', 'https://lite.cnn.com/'],
  ['wikipedia', 'Wikipedia — Rust article', 'wiki', 'https://en.wikipedia.org/wiki/Rust_(programming_language)'],
  ['hackernews', 'Hacker News — front page', 'forum (table layout)', 'https://news.ycombinator.com/'],
  ['lobsters', 'Lobsters — front page', 'forum', 'https://lobste.rs/'],
  ['govuk', 'GOV.UK — home', 'government', 'https://www.gov.uk/'],
  ['usagov', 'USA.gov — home', 'government', 'https://www.usa.gov/'],
  ['rust-book', 'Rust Book — chapter (mdBook)', 'docs', 'https://doc.rust-lang.org/book/ch01-01-installation.html'],
  ['mdn-table', 'MDN — <table> element', 'docs', 'https://developer.mozilla.org/en-US/docs/Web/HTML/Reference/Elements/table'],
  ['python-docs', 'Python docs — datetime', 'docs (tables)', 'https://docs.python.org/3/library/datetime.html'],
  ['dawn-collection', 'Dawn demo store — collection', 'shop category', 'https://theme-dawn-demo.myshopify.com/collections/all'],
  ['github-login', 'GitHub — sign in', 'login form', 'https://github.com/login'],
  ['bootstrap-signin', 'Bootstrap example — sign in', 'login form', 'https://getbootstrap.com/docs/5.3/examples/sign-in/'],
  ['example', 'example.com', 'plain HTML', 'https://example.com/'],
  ['cern', 'CERN — the first web page', 'plain HTML', 'http://info.cern.ch/hypertext/WWW/TheProject.html'],
  ['css2-propidx', 'W3C CSS2 — property index', 'table-heavy', 'https://www.w3.org/TR/CSS2/propidx.html'],
  ['iana-root', 'IANA — root zone database', 'table-heavy', 'https://www.iana.org/domains/root/db'],
  ['voidhosting', 'Void Hosting — dashboard', 'web app', 'https://dash.voidhosting.vip'],
  ['craigslist-sites', 'craigslist — site list', 'link lists', 'https://www.craigslist.org/about/sites'],
  ['rust-lang', 'rust-lang.org — home', 'marketing', 'https://www.rust-lang.org/'],
  ['rust-blog', 'Rust blog — index', 'blog index', 'https://blog.rust-lang.org/'],
  ['tailwind-docs', 'Tailwind CSS — installation', 'docs (utility CSS)', 'https://tailwindcss.com/docs/installation'],
  ['openbsd-faq', 'OpenBSD — FAQ', 'plain article', 'https://www.openbsd.org/faq/faq1.html'],
  ['paulgraham', 'Paul Graham — essay', 'old table layout', 'https://www.paulgraham.com/greatwork.html'],
  ['debian', 'Debian — home', 'org site', 'https://www.debian.org/'],
  ['sqlite-docs', 'SQLite — datatypes', 'docs', 'https://www.sqlite.org/datatype3.html'],
].map(([name, label, category, url]) => ({ name, label, category, url, causes: [] }));

/// The page set for a sweep: the six core pages, or those plus the wide set.
export function allSites({ wide = true } = {}) {
  return wide ? [...SITES, ...WIDE] : [...SITES];
}

export const VIEWPORTS = [
  { width: 1024, height: 768 },
  { width: 1440, height: 900 },
];

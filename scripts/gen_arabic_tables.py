"""Generates crates/veyra-paint/src/arabic_tables.rs from the Unicode
Character Database.

    python3 scripts/gen_arabic_tables.py [UnicodeData.txt ArabicShaping.txt]

Without arguments the two UCD files are downloaded from unicode.org into a
temporary directory. Only presentation forms the embedded DejaVu Sans face can
actually draw are kept, so shaping never substitutes a glyph the font lacks.
"""

import struct, re, sys, tempfile, urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

def ucd_file(name, index):
    if len(sys.argv) > index:
        return sys.argv[index]
    cached = Path(tempfile.gettempdir()) / name
    if not cached.exists():
        url = f'https://www.unicode.org/Public/UCD/latest/ucd/{name}'
        urllib.request.urlretrieve(url, cached)
    return str(cached)

UNICODE_DATA = ucd_file('UnicodeData.txt', 1)
ARABIC_SHAPING = ucd_file('ArabicShaping.txt', 2)

# --- DejaVu Sans coverage -------------------------------------------------
d = open(ROOT / 'assets/fonts/DejaVuSans.ttf','rb').read()
numTables = struct.unpack('>H', d[4:6])[0]
cmap = None
for i in range(numTables):
    e = 12 + 16*i
    if d[e:e+4] == b'cmap':
        cmap = struct.unpack('>I', d[e+8:e+12])[0]
n = struct.unpack('>H', d[cmap+2:cmap+4])[0]
ranges = []
for i in range(n):
    e = cmap + 4 + 8*i
    pid, eid, so = struct.unpack('>HHI', d[e:e+8])
    sub = cmap + so
    fmt = struct.unpack('>H', d[sub:sub+2])[0]
    if fmt == 4:
        segX2 = struct.unpack('>H', d[sub+6:sub+8])[0]; seg = segX2 // 2
        ends = [struct.unpack('>H', d[sub+14+2*j:sub+16+2*j])[0] for j in range(seg)]
        so2 = sub + 16 + segX2
        starts = [struct.unpack('>H', d[so2+2*j:so2+2+2*j])[0] for j in range(seg)]
        ranges.extend(list(zip(starts, ends)))
    elif fmt == 12:
        ngroups = struct.unpack('>I', d[sub+12:sub+16])[0]
        for j in range(ngroups):
            a, b, _ = struct.unpack('>III', d[sub+16+12*j:sub+28+12*j])
            ranges.append((a, b))
def covered(c):
    return any(a <= c <= b for a, b in ranges)

# --- joining types -------------------------------------------------------
joining = []  # (cp, type)
for line in open(ARABIC_SHAPING, encoding='utf-8'):
    line = line.strip()
    if not line or line.startswith('#'):
        continue
    parts = [p.strip() for p in line.split(';')]
    if len(parts) < 3:
        continue
    cps = parts[0]
    jt = parts[2]
    if jt not in ('U', 'C', 'D', 'R', 'L', 'T'):
        continue
    if '..' in cps:
        a, b = cps.split('..')
        lo, hi = int(a, 16), int(b, 16)
    else:
        lo = hi = int(cps, 16)
    for cp in range(lo, hi+1):
        joining.append((cp, jt))
joining.sort()
# A joining type that repeats a codepoint (should not happen) keeps the first.
seen = {}
for cp, jt in joining:
    seen.setdefault(cp, jt)
joining = sorted(seen.items())

# --- presentation forms from UnicodeData decompositions -------------------
forms = {}   # base -> {tag: cp}
ligatures = {}  # (lam, alef) -> {tag: cp}
for line in open(UNICODE_DATA, encoding='utf-8'):
    f = line.rstrip('\n').split(';')
    if len(f) < 6:
        continue
    cp = int(f[0], 16)
    if not (0xFE70 <= cp <= 0xFEFF):
        continue
    dec = f[5]
    m = re.match(r'<(isolated|final|initial|medial)>\s+([0-9A-F ]+)$', dec)
    if not m:
        continue
    tag = m.group(1)
    seq = [int(x, 16) for x in m.group(2).split()]
    if len(seq) == 1:
        forms.setdefault(seq[0], {})[tag] = cp
    elif len(seq) == 2:
        ligatures.setdefault(tuple(seq), {})[tag] = cp

def val(mapping, tag):
    cp = mapping.get(tag)
    return cp if cp is not None and covered(cp) else 0

out = []
out.append('//! Arabic joining data generated from the Unicode Character Database')
out.append('//! (`UnicodeData.txt` presentation-form decompositions and')
out.append('//! `ArabicShaping.txt` joining types, Unicode 18.0.0). Entries are kept')
out.append('//! only when the embedded DejaVu Sans face covers the glyph, so shaping')
out.append('//! never substitutes a character the font cannot draw.')
out.append('//!')
out.append('//! Regenerate with `scripts/gen_arabic_tables.py`. Do not edit by hand.')
out.append('')
out.append('/// Joining type of a character: `U` non-joining, `C` join-causing,')
out.append('/// `D` dual-joining, `R` right-joining, `L` left-joining, `T` transparent.')
out.append('pub const JOINING: &[(u32, u8)] = &[')
for cp, jt in joining:
    out.append("    (0x%04X, b'%s')," % (cp, jt))
out.append('];')
out.append('')
out.append('/// Positional glyph for one base letter. `0` means the face has no such')
out.append('/// form and shaping must fall back to a form it does have.')
out.append('#[derive(Debug, Clone, Copy)]')
out.append('pub struct Forms {')
out.append('    pub base: u32,')
out.append('    pub isolated: u32,')
out.append('    pub fina: u32,')
out.append('    pub init: u32,')
out.append('    pub medi: u32,')
out.append('}')
out.append('')
out.append('pub const FORMS: &[Forms] = &[')
for base in sorted(forms):
    m = forms[base]
    out.append('    Forms { base: 0x%04X, isolated: 0x%04X, fina: 0x%04X, init: 0x%04X, medi: 0x%04X },' % (
        base, val(m, 'isolated'), val(m, 'final'), val(m, 'initial'), val(m, 'medial')))
out.append('];')
out.append('')
out.append('/// Lam-alef ligatures: a lam followed by an alef variant collapses into')
out.append('/// one glyph.')
out.append('#[derive(Debug, Clone, Copy)]')
out.append('pub struct Ligature {')
out.append('    pub lam: u32,')
out.append('    pub alef: u32,')
out.append('    pub isolated: u32,')
out.append('    pub fina: u32,')
out.append('}')
out.append('')
out.append('pub const LIGATURES: &[Ligature] = &[')
for (lam, alef) in sorted(ligatures):
    m = ligatures[(lam, alef)]
    out.append('    Ligature { lam: 0x%04X, alef: 0x%04X, isolated: 0x%04X, fina: 0x%04X },' % (
        lam, alef, val(m, 'isolated'), val(m, 'final')))
out.append('];')
out.append('')
open(ROOT / 'crates/veyra-paint/src/arabic_tables.rs', 'w', encoding='utf-8').write('\n'.join(out) + '\n')

print('joining entries', len(joining), 'forms', len(forms), 'ligatures', len(ligatures))
missing = [(hex(b), t) for b, m in forms.items() for t, cp in m.items() if not covered(cp)]
print('uncovered forms', len(missing), missing[:10])
print('ligature coverage', [ (hex(k[0]), hex(k[1]), sorted(v)) for k, v in sorted(ligatures.items())])

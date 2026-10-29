"""Raises the descender metrics of a TTF so Arabic dots below the baseline are not clipped by the
line box. Glyphs, names and every other table stay as they are.

The bundled Rubik-*.ttf are the Google Fonts arabic+cyrillic+latin subsets (static TTFs from
https://gwfh.mranftl.com/api/fonts/rubik) run through this script with the default 440:
hhea.descender and OS/2.sTypoDescender -250 -> -440, OS/2.usWinDescent 466 -> 440. Slint clips a
Text to its line box, and the dots of the Arabic final yeh (U+064A, "في") reach -432 units, so
without this they are cut off and the word reads like the Egyptian "فى". Rubik has no Reserved
Font Name, so the modified files keep the name (SIL OFL 1.1, see OFL.txt).

usage: patch_descender.py <in.ttf> <out.ttf> [descent]
"""
import struct, sys


def checksum(data):
    data = data + b'\x00' * (-len(data) % 4)
    return sum(struct.unpack('>%dI' % (len(data) // 4), data)) & 0xffffffff


src, dst = sys.argv[1], sys.argv[2]
descent = int(sys.argv[3]) if len(sys.argv) > 3 else 440
font = bytearray(open(src, 'rb').read())
num = struct.unpack('>H', font[4:6])[0]
tables = {}
for i in range(num):
    off = 12 + i * 16
    tag = bytes(font[off:off + 4]).decode('latin1')
    chk, o, n = struct.unpack('>III', font[off + 4:off + 16])
    tables[tag] = (off, o, n)


def tbl(tag):
    off, o, n = tables[tag]
    return o, n


o, n = tbl('hhea')
print('hhea asc/desc/gap', struct.unpack('>hhh', font[o + 4:o + 10]))
struct.pack_into('>h', font, o + 6, -descent)
o, n = tbl('OS/2')
version = struct.unpack('>H', font[o:o + 2])[0]
typo = struct.unpack('>hhh', font[o + 68:o + 74])
win = struct.unpack('>HH', font[o + 74:o + 78])
sel = struct.unpack('>H', font[o + 62:o + 64])[0]
print('OS/2 v%d typo asc/desc/gap' % version, typo, 'win asc/desc', win, 'use_typo', bool(sel & 128))
struct.pack_into('>h', font, o + 70, -descent)
struct.pack_into('>H', font, o + 76, descent)
# fix checksums
for tag, (off, o, n) in tables.items():
    body = bytes(font[o:o + n])
    if tag == 'head':
        body = body[:8] + b'\x00\x00\x00\x00' + body[12:]
    struct.pack_into('>I', font, off + 4, checksum(body))
ho, hn = tbl('head')
struct.pack_into('>I', font, ho + 8, 0)
adjust = (0xB1B0AFBA - checksum(bytes(font))) & 0xffffffff
struct.pack_into('>I', font, ho + 8, adjust)
open(dst, 'wb').write(font)
print('wrote', dst)

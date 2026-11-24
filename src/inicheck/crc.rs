//! The engine's INI checksum ("lightCRC" `XferCRC`) and its line normalization.
//!
//! Ported from GenVersion `internal/checksum/checksum.go` and checked against
//! GeneralsGameCode `Core/GameEngine/Source/Common/System/XferCRC.cpp` (addCRC,
//! xferImplementation, getCRC) and `Core/GameEngine/Source/Common/INI/INI.cpp`
//! (`INI::readLine`).

/// Maximum characters `INI::readLine` copies into its line buffer
/// (`INI_MAX_CHARS_PER_LINE` in `Core/GameEngine/Include/Common/INI.h`).
pub const INI_MAX_CHARS_PER_LINE: usize = 1028;

/// Which `XferCRC` a client is built with (`RETAIL_COMPATIBLE_CRC` in `Lib/BaseDefines.h`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CrcFlavor {
    /// Retail Zero Hour 1.04 and Generals 1.08, and the legacy Generals Online client: every word
    /// and the result are byte-swapped (`htobe`).
    #[default]
    Retail,
    /// The new Generals Online clients (`GENONLINE` builds `RETAIL_COMPATIBLE_CRC` as 0): no
    /// swaps (GeneralsGameCode #3613), so the same files give another value.
    GenOnline,
}

/// Four-byte-block accumulator used by `XferCRC`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BlockCrc {
    value: u32,
    flavor: CrcFlavor,
}

impl BlockCrc {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_flavor(flavor: CrcFlavor) -> Self {
        Self { value: 0, flavor }
    }

    #[inline]
    fn step(&mut self, v: u32) {
        let hibit = self.value >> 31;
        self.value = (self.value << 1).wrapping_add(v).wrapping_add(hibit);
    }

    /// `XferCRC::xferImplementation`: whole 32-bit words are read in memory
    /// order, byte-swapped (`htobe` on little-endian x86) in the retail flavour, and the 1..3
    /// byte tail is added little-endian without swapping.
    pub fn add(&mut self, data: &[u8]) {
        let (words, rest) = data.as_chunks::<4>();
        for w in words {
            self.step(match self.flavor {
                CrcFlavor::Retail => u32::from_be_bytes(*w),
                CrcFlavor::GenOnline => u32::from_le_bytes(*w),
            });
        }
        if !rest.is_empty() {
            let mut v = rest[0] as u32;
            if rest.len() >= 2 {
                v |= (rest[1] as u32) << 8;
            }
            if rest.len() == 3 {
                v |= (rest[2] as u32) << 16;
            }
            self.step(v);
        }
    }

    /// `XferCRC::getCRC` returns the accumulator, byte-swapped in the retail flavour.
    pub fn value(&self) -> u32 {
        match self.flavor {
            CrcFlavor::Retail => self.value.swap_bytes(),
            CrcFlavor::GenOnline => self.value,
        }
    }
}

/// Feeds every line of an INI file to `visit` exactly as `INI::readLine` hands
/// it to the CRC: lines end at `\n` (or after 1028 characters), a `;` starts a
/// comment, control characters 1..31 become spaces, and the CRC only sees the
/// bytes before the first NUL (`strlen`).
pub fn ini_lines(data: &[u8], mut visit: impl FnMut(&[u8])) {
    let mut buf: Vec<u8> = Vec::with_capacity(INI_MAX_CHARS_PER_LINE);
    let mut next = 0usize;
    let mut eof = false;
    while !eof {
        buf.clear();
        while buf.len() < INI_MAX_CHARS_PER_LINE {
            if next == data.len() {
                eof = true;
                break;
            }
            let c = data[next];
            next += 1;
            if c == b'\n' {
                break;
            }
            let c = if c == b';' {
                0
            } else if c > 0 && c < 32 {
                b' '
            } else {
                c
            };
            buf.push(c);
        }
        let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        visit(&buf[..len]);
    }
}

/// CRC contribution helper: adds a whole INI file to `crc`.
pub fn add_ini_file(crc: &mut BlockCrc, data: &[u8]) {
    ini_lines(data, |line| crc.add(line));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(data: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        ini_lines(data, |l| out.push(l.to_vec()));
        out
    }

    #[test]
    fn block_crc_words_and_tail() {
        let mut c = BlockCrc::new();
        c.add(b"ABCD");
        // step(0x41424344) from 0
        assert_eq!(c.value, 0x4142_4344);
        c.add(b"E");
        assert_eq!(c.value, (0x4142_4344u32 << 1) + 0x45);
        assert_eq!(c.value(), c.value.swap_bytes());
    }

    #[test]
    fn the_genonline_flavor_adds_words_as_they_are_and_does_not_swap_the_result() {
        let mut c = BlockCrc::with_flavor(CrcFlavor::GenOnline);
        c.add(b"ABCD");
        // The little-endian word of "ABCD".
        assert_eq!(c.value, 0x4443_4241);
        c.add(b"E");
        assert_eq!(c.value, (0x4443_4241u32 << 1) + 0x45);
        assert_eq!(c.value(), c.value);
        // The same bytes give another value than the retail flavour.
        let mut retail = BlockCrc::new();
        retail.add(b"ABCDE");
        assert_ne!(retail.value(), c.value());
    }

    #[test]
    fn block_crc_hibit_rotates() {
        let mut c = BlockCrc {
            value: 0x8000_0000,
            ..BlockCrc::new()
        };
        c.add(&[0, 0, 0, 0]);
        assert_eq!(c.value, 1);
    }

    #[test]
    fn empty_input_is_noop() {
        let mut c = BlockCrc::new();
        c.add(b"");
        assert_eq!(c.value(), 0);
    }

    #[test]
    fn readline_normalization() {
        assert_eq!(
            lines(b"Value = 1 ; comment\r\nNext\tX\n"),
            vec![b"Value = 1 ".to_vec(), b"Next X".to_vec(), b"".to_vec()]
        );
    }

    #[test]
    fn readline_nul_truncates_like_strlen() {
        assert_eq!(lines(b"AB\0CD"), vec![b"AB".to_vec()]);
    }

    #[test]
    fn readline_splits_overlong_lines() {
        let mut data = vec![b'x'; INI_MAX_CHARS_PER_LINE + 3];
        data.push(b'\n');
        let l = lines(&data);
        assert_eq!(l.len(), 3);
        assert_eq!(l[0].len(), INI_MAX_CHARS_PER_LINE);
        assert_eq!(l[1], b"xxx".to_vec());
        assert!(l[2].is_empty());
    }

    #[test]
    fn high_bytes_are_kept() {
        assert_eq!(lines(&[0xE9, 0x7F]), vec![vec![0xE9, 0x7F]]);
    }
}

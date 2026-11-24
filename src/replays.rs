//! Replay files and the clients that can play them.
//!
//! A replay plays only on the build that recorded it: the header holds that build's exe CRC and
//! the INI CRC of the data it ran with (`RecorderClass::readReplayHeader`). The exe CRC names the
//! client ([`exe_crc`] computes it the way `GlobalData::generateExeCRC` does), the INI CRC the data
//! set (the community patch, data packs). [`legacy_clients`] lists the legacy builds whose archives
//! the CDN still serves (`config/legacy-clients.json`).

use serde::Deserialize;
use std::{fs, io::Read, path::Path, sync::OnceLock};

/// The first bytes of every replay file.
const MAGIC: &[u8] = b"GENREP";
/// The player slots the header has a disconnect flag for (`MAX_SLOTS`).
const SLOTS: usize = 8;
/// More than any header needs; the moves that follow are never read.
const HEADER_LIMIT: u64 = 64 * 1024;
/// The longest text field the reader accepts, in UTF-16 units.
const TEXT_LIMIT: usize = 1024;

/// What a replay header says about the game and the build that recorded it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayHeader {
    pub start_time: u32,
    pub end_time: u32,
    pub frames: u32,
    pub desync: bool,
    pub quit_early: bool,
    pub name: String,
    /// "Version 1.04".
    pub version: String,
    /// The build time of the exe, "Jun 20 2026 23:29:03".
    pub built: String,
    /// Major in the high 16 bits, minor in the low ones.
    pub version_number: u32,
    pub exe_crc: u32,
    pub ini_crc: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum HeaderError {
    NotAReplay,
    Truncated,
    BadText,
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, count: usize) -> Result<&[u8], HeaderError> {
        let end = self.at.checked_add(count).ok_or(HeaderError::Truncated)?;
        let bytes = self.data.get(self.at..end).ok_or(HeaderError::Truncated)?;
        self.at = end;
        Ok(bytes)
    }

    fn u32(&mut self) -> Result<u32, HeaderError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn flag(&mut self) -> Result<bool, HeaderError> {
        Ok(self.take(1)?[0] != 0)
    }

    /// A NUL-terminated UTF-16 string, as `readUnicodeString` reads it.
    fn text(&mut self) -> Result<String, HeaderError> {
        let mut units = Vec::new();
        loop {
            let bytes = self.take(2)?;
            let unit = u16::from_le_bytes([bytes[0], bytes[1]]);
            if unit == 0 {
                break;
            }
            if units.len() == TEXT_LIMIT {
                return Err(HeaderError::BadText);
            }
            units.push(unit);
        }
        String::from_utf16(&units).map_err(|_| HeaderError::BadText)
    }
}

/// Reads the header at the start of a replay file's bytes.
pub fn parse_header(data: &[u8]) -> Result<ReplayHeader, HeaderError> {
    if !data.starts_with(MAGIC) {
        return Err(HeaderError::NotAReplay);
    }
    let mut reader = Reader {
        data,
        at: MAGIC.len(),
    };
    let start_time = reader.u32()?;
    let end_time = reader.u32()?;
    let frames = reader.u32()?;
    let desync = reader.flag()?;
    let quit_early = reader.flag()?;
    reader.take(SLOTS)?;
    let name = reader.text()?;
    // The local time the game was saved (SYSTEMTIME).
    reader.take(16)?;
    let version = reader.text()?;
    let built = reader.text()?;
    Ok(ReplayHeader {
        start_time,
        end_time,
        frames,
        desync,
        quit_early,
        name,
        version,
        built,
        version_number: reader.u32()?,
        exe_crc: reader.u32()?,
        ini_crc: reader.u32()?,
    })
}

/// Reads the header of the replay file at `path`.
pub fn read_header(path: &Path) -> Result<ReplayHeader, HeaderError> {
    let mut data = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(HEADER_LIMIT).read_to_end(&mut data))
        .map_err(|_| HeaderError::Truncated)?;
    parse_header(&data)
}

/// Adds `data` to the running CRC the way the release build of the engine's `CRC` class does:
/// shift left by one, add the byte and the bit that was shifted out.
pub fn crc_add(crc: u32, data: &[u8]) -> u32 {
    data.iter().fold(crc, |crc, &byte| {
        (crc << 1)
            .wrapping_add(u32::from(byte))
            .wrapping_add(crc >> 31)
    })
}

/// The exe CRC a build writes to its replays (`GlobalData::generateExeCRC`): the exe file, the
/// version number as four little-endian bytes, then `Data\Scripts\SkirmishScripts.scb` and
/// `Data\Scripts\MultiplayerScripts.scb` as the game finds them from the retail folder.
pub fn exe_crc(exe: &[u8], version_number: u32, scripts: &[&[u8]]) -> u32 {
    let crc = crc_add(crc_add(0, exe), &version_number.to_le_bytes());
    scripts.iter().fold(crc, |crc, script| crc_add(crc, script))
}

/// A legacy build whose portable archive the CDN serves.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct LegacyClient {
    pub build: String,
    pub archive: String,
    pub archive_sha256: String,
    pub archive_size: u64,
    pub exe_sha256: String,
    #[serde(deserialize_with = "hex_u32")]
    pub exe_crc: u32,
    pub built: String,
    /// The CRC was checked against a replay this build recorded.
    pub seen_in_replay: bool,
}

#[derive(Deserialize)]
struct LegacyCatalog {
    base_urls: Vec<String>,
    clients: Vec<LegacyClient>,
}

fn hex_u32<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let text = String::deserialize(deserializer)?;
    u32::from_str_radix(&text, 16).map_err(serde::de::Error::custom)
}

fn catalog() -> &'static LegacyCatalog {
    static CATALOG: OnceLock<LegacyCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../config/legacy-clients.json"))
            .expect("config/legacy-clients.json is valid")
    })
}

/// The cataloged legacy clients, oldest first.
pub fn legacy_clients() -> &'static [LegacyClient] {
    &catalog().clients
}

/// The CDN bases the legacy archives are downloaded from, in order.
pub fn legacy_base_urls() -> &'static [String] {
    &catalog().base_urls
}

/// The legacy client that recorded a replay with this exe CRC.
pub fn legacy_client_for(exe_crc: u32) -> Option<&'static LegacyClient> {
    legacy_clients()
        .iter()
        .find(|client| client.exe_crc == exe_crc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Vec<u8> {
        value
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    /// A header laid out the way `RecorderClass::startRecording` writes it.
    fn replay(exe_crc: u32, ini_crc: u32) -> Vec<u8> {
        let mut data = MAGIC.to_vec();
        for value in [1_700_000_000u32, 1_700_000_600, 18_000] {
            data.extend(value.to_le_bytes());
        }
        data.extend([0, 1]);
        data.extend([0; SLOTS]);
        data.extend(text("Last Replay"));
        data.extend([7; 16]);
        data.extend(text("Version 1.04"));
        data.extend(text("Jun 20 2026 23:29:03"));
        data.extend(((1u32 << 16) | 4).to_le_bytes());
        data.extend(exe_crc.to_le_bytes());
        data.extend(ini_crc.to_le_bytes());
        data.extend(b"moves follow");
        data
    }

    #[test]
    fn a_header_gives_the_build_and_its_crc_pair() {
        let header = parse_header(&replay(0x48D6_7663, 0xFEAA_E3F3)).unwrap();
        assert_eq!(header.name, "Last Replay");
        assert_eq!(header.version, "Version 1.04");
        assert_eq!(header.built, "Jun 20 2026 23:29:03");
        assert_eq!(header.version_number, 0x0001_0004);
        assert_eq!((header.exe_crc, header.ini_crc), (0x48D6_7663, 0xFEAA_E3F3));
        assert_eq!(
            (header.frames, header.desync, header.quit_early),
            (18_000, false, true)
        );
        assert_eq!(
            legacy_client_for(header.exe_crc).map(|client| client.build.as_str()),
            Some("062026")
        );
    }

    #[test]
    fn a_damaged_or_foreign_file_is_no_header() {
        let whole = replay(1, 2);
        assert_eq!(parse_header(b"PK\x03\x04"), Err(HeaderError::NotAReplay));
        for cut in [MAGIC.len(), 20, whole.len() - 13] {
            assert_eq!(
                parse_header(&whole[..cut]),
                Err(HeaderError::Truncated),
                "{cut}"
            );
        }
        // A text field that never ends is refused, not read to the end of the file.
        let mut endless = whole[..MAGIC.len() + 12 + 2 + SLOTS].to_vec();
        endless.extend(std::iter::repeat_n([b'a', 0], TEXT_LIMIT + 1).flatten());
        endless.extend([0, 0]);
        assert_eq!(parse_header(&endless), Err(HeaderError::BadText));
    }

    #[test]
    fn the_crc_shifts_in_each_byte_and_the_bit_that_falls_out() {
        assert_eq!(crc_add(0, &[1, 2]), 4);
        assert_eq!(crc_add(0x8000_0000, &[0]), 1);
        // 0xFFFFFFFE + 0xFF + 1 wraps around, like the 32-bit register.
        assert_eq!(crc_add(0xFFFF_FFFF, &[0xFF]), 0xFE);
        // Pieces added in turn are the same as the whole at once.
        let whole: Vec<u8> = (0..=255).collect();
        assert_eq!(
            exe_crc(
                &whole[..100],
                0x0001_0004,
                &[&whole[100..200], &whole[200..]]
            ),
            crc_add(
                crc_add(
                    crc_add(crc_add(0, &whole[..100]), &[4, 0, 1, 0]),
                    &whole[100..200]
                ),
                &whole[200..]
            )
        );
    }

    #[test]
    fn the_legacy_catalog_names_each_build_once() {
        let clients = legacy_clients();
        assert_eq!(clients.len(), 25);
        let mut crcs: Vec<u32> = clients.iter().map(|client| client.exe_crc).collect();
        crcs.sort_unstable();
        crcs.dedup();
        assert_eq!(crcs.len(), clients.len(), "one exe CRC per build");
        assert_eq!(
            clients
                .iter()
                .filter(|client| client.seen_in_replay)
                .count(),
            6
        );
        for client in clients {
            assert!(
                client.archive.starts_with("GeneralsOnline_portable_"),
                "{}",
                client.build
            );
            assert!(!client.archive.contains(['/', '\\']), "{}", client.build);
            assert_eq!(client.archive_sha256.len(), 64, "{}", client.build);
            assert_eq!(client.exe_sha256.len(), 64, "{}", client.build);
        }
        assert!(
            legacy_base_urls()
                .iter()
                .all(|url| url.starts_with("https://"))
        );
        assert!(
            legacy_client_for(0xDA2B_4B18).is_none(),
            "the retail-compatible CRC is no build"
        );
    }

    /// Recomputes the catalog's CRCs from the archives and the retail scripts on this machine:
    /// `GO_LEGACY_ZIPS=<folder of the zips> GO_RETAIL=<Zero Hour folder> cargo test -- --ignored`.
    #[test]
    #[ignore = "needs the legacy archives and a retail Zero Hour folder"]
    fn the_catalog_crcs_match_the_archives() {
        let (Some(zips), Some(retail)) = (
            std::env::var_os("GO_LEGACY_ZIPS"),
            std::env::var_os("GO_RETAIL"),
        ) else {
            panic!("set GO_LEGACY_ZIPS and GO_RETAIL");
        };
        let scripts = ["SkirmishScripts.scb", "MultiplayerScripts.scb"].map(|name| {
            fs::read(Path::new(&retail).join("Data").join("Scripts").join(name)).unwrap()
        });
        for client in legacy_clients() {
            let file = fs::File::open(Path::new(&zips).join(&client.archive)).unwrap();
            let mut archive = zip::ZipArchive::new(file).unwrap();
            let mut exe = Vec::new();
            archive
                .by_name("GeneralsOnlineZH_60.exe")
                .unwrap()
                .read_to_end(&mut exe)
                .unwrap();
            let refs: Vec<&[u8]> = scripts.iter().map(Vec::as_slice).collect();
            assert_eq!(
                exe_crc(&exe, 0x0001_0004, &refs),
                client.exe_crc,
                "{}",
                client.build
            );
        }
    }
}

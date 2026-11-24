//! Replay files and the clients that can play them.
//!
//! A replay plays only on the build that recorded it: the header holds that build's exe CRC and
//! the INI CRC of the data it ran with (`RecorderClass::readReplayHeader`). The exe CRC names the
//! client ([`exe_crc`] computes it the way `GlobalData::generateExeCRC` does), the INI CRC the data
//! set (the community patch, data packs). [`legacy_clients`] lists the legacy builds whose archives
//! the CDN still serves (`config/legacy-clients.json`).

use serde::{Deserialize, Serialize};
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
    /// The build time text of the exe, as the game wrote it (localized).
    pub built: String,
    /// The date and time inside [`Self::built`].
    pub build_time: Option<BuildTime>,
    /// Major in the high 16 bits, minor in the low ones.
    pub version_number: u32,
    pub exe_crc: u32,
    pub ini_crc: u32,
    /// The game options (`GameInfo` as text): `M=` the map, `S=` the slots.
    pub game_info: String,
}

impl ReplayHeader {
    /// The map the game was played on, as [`crate::maps::MapEntry::key`] names it.
    pub fn map_key(&self) -> Option<String> {
        crate::maps::replay_map_key(&self.game_info)
    }

    /// The names of the human players (`S=` slots that start with `H`).
    pub fn players(&self) -> Vec<String> {
        self.game_info
            .split(';')
            .find_map(|field| field.strip_prefix("S="))
            .map(|slots| {
                slots
                    .split(':')
                    .filter_map(|slot| slot.strip_prefix('H'))
                    .filter_map(|slot| slot.split(',').next())
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }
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
    /// A NUL-terminated byte string of at most 1024 bytes (`readAsciiString`).
    fn ascii(&mut self) -> Result<String, HeaderError> {
        let rest = self.data.get(self.at..).ok_or(HeaderError::Truncated)?;
        let end = rest
            .iter()
            .take(TEXT_LIMIT + 1)
            .position(|&byte| byte == 0)
            .ok_or(if rest.len() > TEXT_LIMIT {
                HeaderError::BadText
            } else {
                HeaderError::Truncated
            })?;
        let text = String::from_utf8_lossy(&rest[..end]).into_owned();
        self.at += end + 1;
        Ok(text)
    }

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
        build_time: BuildTime::find(&built),
        built,
        version_number: reader.u32()?,
        exe_crc: reader.u32()?,
        ini_crc: reader.u32()?,
        game_info: reader.ascii()?,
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

/// When a client was built: `__DATE__` and `__TIME__` of its `WinMain.cpp`. The replay header
/// stores them inside the localized "Version:BuildTime" text, so [`BuildTime::find`] takes the
/// date ("Jun 20 2026", English month names whatever the language) and the time ("23:29:03") out
/// of it. Ordered oldest first; written as "2026-06-20T23:29:03".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BuildTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

impl BuildTime {
    /// The first `__DATE__` and the first `__TIME__` in `text`, in any order and with anything
    /// around them.
    pub fn find(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        let date = (0..bytes.len()).find_map(|at| {
            let window = text.get(at..at + 11)?;
            let month = MONTHS.iter().position(|month| window.starts_with(month))?;
            let day: u8 = window.get(4..6)?.trim_start().parse().ok()?;
            let year: u16 = window.get(7..11)?.parse().ok()?;
            (window.as_bytes()[3] == b' '
                && window.as_bytes()[6] == b' '
                && (1..=31).contains(&day))
            .then_some((year, month as u8 + 1, day))
        })?;
        let time = (0..bytes.len()).find_map(|at| {
            let window = text.get(at..at + 8)?;
            let part = |range: std::ops::Range<usize>| window.get(range)?.parse::<u8>().ok();
            let (hour, minute, second) = (part(0..2)?, part(3..5)?, part(6..8)?);
            (window.as_bytes()[2] == b':'
                && window.as_bytes()[5] == b':'
                && window[..2].bytes().all(|b| b.is_ascii_digit())
                && hour < 24
                && minute < 60
                && second < 61)
                .then_some((hour, minute, second))
        })?;
        Some(Self {
            year: date.0,
            month: date.1,
            day: date.2,
            hour: time.0,
            minute: time.1,
            second: time.2,
        })
    }

    /// Reads "2026-06-20T23:29:03".
    pub fn parse_iso(text: &str) -> Option<Self> {
        let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<u16>().ok();
        let small = |range| u8::try_from(number(range)?).ok();
        let separators = text.len() == 19
            && text.as_bytes()[4] == b'-'
            && text.as_bytes()[7] == b'-'
            && text.as_bytes()[10] == b'T'
            && text.as_bytes()[13] == b':'
            && text.as_bytes()[16] == b':';
        let time = Self {
            year: number(0..4)?,
            month: small(5..7)?,
            day: small(8..10)?,
            hour: small(11..13)?,
            minute: small(14..16)?,
            second: small(17..19)?,
        };
        (separators
            && (1..=12).contains(&time.month)
            && (1..=31).contains(&time.day)
            && time.hour < 24
            && time.minute < 60
            && time.second < 61)
            .then_some(time)
    }
}

impl std::fmt::Display for BuildTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

impl Serialize for BuildTime {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for BuildTime {
    /// "2026-06-20T23:29:03", or the "Jun 20 2026 23:29:03" form of the game and the catalog.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse_iso(&text)
            .or_else(|| Self::find(&text))
            .ok_or_else(|| serde::de::Error::custom(format!("not a build time: {text}")))
    }
}

/// What a release publishes about its replays (the `replay` field of its manifest).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplayIdentity {
    /// The exe CRC the client writes into its replays: `RTS_REPLAY_EXE_CRC` when set, else the
    /// computed one.
    #[serde(with = "hex")]
    pub exe_crc: u32,
    /// The other exe CRCs whose replays the client plays: its real exe CRC when it writes
    /// another one, and `RTS_REPLAY_COMPATIBLE_EXE_CRCS` (for example the retail CD, Steam and EA
    /// App CRCs of an upstream retail compatible build).
    #[serde(with = "hex_list", default, skip_serializing_if = "Vec::is_empty")]
    pub compatible_exe_crcs: Vec<u32>,
    pub build_time: BuildTime,
}

impl ReplayIdentity {
    /// Whether the client plays a replay with this exe CRC (`isReplayExeCRCCompatible`).
    pub fn plays(&self, exe_crc: u32) -> bool {
        self.exe_crc == exe_crc || self.compatible_exe_crcs.contains(&exe_crc)
    }
}

mod hex {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &u32, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!("{value:08X}"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse(&text).ok_or_else(|| serde::de::Error::custom(format!("not a CRC: {text}")))
    }

    /// "48D67663" or "0x48D67663".
    pub fn parse(text: &str) -> Option<u32> {
        let digits = text
            .strip_prefix("0x")
            .or_else(|| text.strip_prefix("0X"))
            .unwrap_or(text);
        (digits.len() == 8)
            .then(|| u32::from_str_radix(digits, 16).ok())
            .flatten()
    }
}

mod hex_list {
    use serde::{Deserialize, Deserializer, Serializer, ser::SerializeSeq};

    pub fn serialize<S: Serializer>(values: &[u32], serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(values.len()))?;
        for value in values {
            seq.serialize_element(&format!("{value:08X}"))?;
        }
        seq.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u32>, D::Error> {
        Vec::<String>::deserialize(deserializer)?
            .iter()
            .map(|text| {
                super::hex::parse(text)
                    .ok_or_else(|| serde::de::Error::custom(format!("not a CRC: {text}")))
            })
            .collect()
    }
}

/// Parses a CRC as the release tools pass it: "48D67663" or "0x48D67663".
pub fn parse_crc(text: &str) -> Option<u32> {
    hex::parse(text.trim())
}

/// A legacy build whose portable archive the CDN serves.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct LegacyClient {
    pub build: String,
    pub archive: String,
    pub archive_sha256: String,
    pub archive_size: u64,
    pub exe_sha256: String,
    #[serde(with = "hex")]
    pub exe_crc: u32,
    pub built: BuildTime,
    /// The CRC was checked against a replay this build recorded.
    pub seen_in_replay: bool,
}

#[derive(Deserialize)]
struct LegacyCatalog {
    base_urls: Vec<String>,
    clients: Vec<LegacyClient>,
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

/// The legacy build that recorded a replay: the same exe CRC and the same build time. A dev
/// build can write another build's CRC, the build time tells them apart.
pub fn legacy_client_for(exe_crc: u32, built: BuildTime) -> Option<&'static LegacyClient> {
    legacy_clients()
        .iter()
        .find(|client| client.exe_crc == exe_crc && client.built == built)
}

/// A published client the launcher can start: a release it knows the identity of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedClient {
    /// The release tag.
    pub release: String,
    pub identity: ReplayIdentity,
    /// The client folder of the release (its version folder), which the replay starts from.
    pub folder: std::path::PathBuf,
}

/// The replay identity of an installed client whose manifest did not publish one, computed from
/// its files: the exe CRC the way the game computes it ([`exe_crc`], with the retail scripts of
/// `retail`) and the build time the exe carries (`__DATE__`, `__TIME__`). A client built with
/// `RTS_REPLAY_EXE_CRC` writes another CRC than this; the published identity says so.
pub fn local_identity(client_exe: &Path, retail: &Path) -> Option<ReplayIdentity> {
    let exe = fs::read(client_exe).ok()?;
    let scripts = ["SkirmishScripts.scb", "MultiplayerScripts.scb"]
        .map(|name| fs::read(retail.join("Data").join("Scripts").join(name)).ok());
    let [Some(skirmish), Some(multiplayer)] = scripts else {
        return None;
    };
    let build_time = BuildTime::find(&String::from_utf8_lossy(&exe))?;
    Some(ReplayIdentity {
        exe_crc: exe_crc(&exe, VERSION_1_04, &[&skirmish, &multiplayer]),
        compatible_exe_crcs: Vec::new(),
        build_time,
    })
}

/// The version number of Zero Hour 1.04 (major in the high 16 bits), which every client reports.
pub const VERSION_1_04: u32 = (1 << 16) | 4;

/// The CRCs of the bytes of the retail 1.04 executables (CD, Steam, EA App), the start value
/// `GlobalData::generateExeCRC` of a retail compatible build fakes.
pub const RETAIL_EXE_CRCS: [u32; 3] = [0x3B6F_B2CF, 0xF6A4_221B, 0xC418_1EB9];
/// The CRC of the Steam `game.dat`, the one retail executable the legacy player starts replays in.
pub const STEAM_GAME_DAT_CRC: u32 = 0xF6A4_221B;

/// The exe CRCs a retail 1.04 game (or a retail compatible build faking one) writes into
/// replays: each retail start value, the version and the retail scripts of `retail`.
pub fn retail_replay_crcs(retail: &Path) -> Option<[u32; 3]> {
    let scripts = ["SkirmishScripts.scb", "MultiplayerScripts.scb"]
        .map(|name| fs::read(retail.join("Data").join("Scripts").join(name)).ok());
    let [Some(skirmish), Some(multiplayer)] = scripts else {
        return None;
    };
    Some(RETAIL_EXE_CRCS.map(|start| {
        crc_add(
            crc_add(crc_add(start, &VERSION_1_04.to_le_bytes()), &skirmish),
            &multiplayer,
        )
    }))
}

/// The Steam `game.dat` of a retail folder, when that is what the folder holds.
pub fn steam_game_dat(retail: &Path) -> Option<std::path::PathBuf> {
    let path = retail.join("Game.dat");
    (crc_add(0, &fs::read(&path).ok()?) == STEAM_GAME_DAT_CRC).then_some(path)
}

/// Which client plays a replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Player<'a> {
    /// The newest published client that plays the replay's exe CRC.
    Published(&'a PublishedClient),
    /// The legacy build that recorded it, through the legacy player.
    Legacy(&'static LegacyClient),
    Unknown,
}

/// Picks the client for a replay: (a) the newest published client that lists the replay's exe
/// CRC as its own or as compatible, so the retail, upstream retail compatible and compatible
/// builds all go to one current client; (b) else the legacy build with the same exe CRC and build
/// time; (c) else none. The INI CRC then only chooses the data set ([`data_set_for`]).
pub fn player_for<'a>(header: &ReplayHeader, published: &'a [PublishedClient]) -> Player<'a> {
    if let Some(client) = published
        .iter()
        .filter(|client| client.identity.plays(header.exe_crc))
        .max_by_key(|client| client.identity.build_time)
    {
        return Player::Published(client);
    }
    header
        .build_time
        .and_then(|built| legacy_client_for(header.exe_crc, built))
        .map_or(Player::Unknown, Player::Legacy)
}

/// The game data a replay ran with, named by its INI CRC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataSet {
    /// The retail INI files and no community patch.
    Retail,
    /// Zero Hour with the community patch of this version.
    CommunityPatch(&'static str),
}

/// Which `XferCRC` wrote an INI CRC: the legacy client and retail swap its bytes, the new clients
/// do not (`inicheck::crc::CrcFlavor`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrcKind {
    Retail,
    GenOnline,
}

/// The INI CRC of each data set, recomputed from the files with `inicheck` (the
/// `ini_crcs_of_the_replay_data_sets` test) and, where marked, matched by a recorded replay.
const DATA_SETS: [(crate::detect::Game, CrcKind, u32, DataSet); 8] = {
    use crate::detect::Game::{Generals, ZeroHour};
    use CrcKind::{GenOnline, Retail};
    [
        (ZeroHour, Retail, 0xFEAA_E3F3, DataSet::Retail), // replays
        (
            ZeroHour,
            Retail,
            0xCF56_8FE6,
            DataSet::CommunityPatch("1.0.0"),
        ), // replays
        (
            ZeroHour,
            Retail,
            0x81FB_5632,
            DataSet::CommunityPatch("1.0.1"),
        ), // replays
        (Generals, Retail, 0x98FA_8CC7, DataSet::Retail),
        (ZeroHour, GenOnline, 0xDDF3_1B10, DataSet::Retail), // replay
        (
            ZeroHour,
            GenOnline,
            0xE212_5B44,
            DataSet::CommunityPatch("1.0.0"),
        ),
        (
            ZeroHour,
            GenOnline,
            0x9769_B2B3,
            DataSet::CommunityPatch("1.0.1"),
        ),
        (Generals, GenOnline, 0xB546_7F64, DataSet::Retail),
    ]
};

/// The data set a replay of `game` with this INI CRC ran with, `None` for one not in the table (a
/// mod or other packs).
pub fn data_set_for(game: crate::detect::Game, kind: CrcKind, ini_crc: u32) -> Option<DataSet> {
    DATA_SETS
        .iter()
        .find(|(g, k, crc, _)| *g == game && *k == kind && *crc == ini_crc)
        .map(|(_, _, _, set)| *set)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retail_replay_crc_starts_from_the_retail_exe_crc() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("Data").join("Scripts");
        fs::create_dir_all(&scripts).unwrap();
        fs::write(scripts.join("SkirmishScripts.scb"), b"skirmish").unwrap();
        fs::write(scripts.join("MultiplayerScripts.scb"), b"multiplayer").unwrap();
        // A retail exe whose bytes give the CD start value writes the same CRC as the faked one.
        let crcs = retail_replay_crcs(dir.path()).unwrap();
        let expected = crc_add(
            crc_add(
                crc_add(0x3B6F_B2CF, &VERSION_1_04.to_le_bytes()),
                b"skirmish",
            ),
            b"multiplayer",
        );
        assert_eq!(crcs[0], expected);
        assert_eq!(steam_game_dat(dir.path()), None);
        fs::write(dir.path().join("Game.dat"), b"MZ not steam").unwrap();
        assert_eq!(steam_game_dat(dir.path()), None);
    }

    fn text(value: &str) -> Vec<u8> {
        value
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    const GAME_INFO: &[u8] =
        b"US=1;M=00userdata/maps/tansooo;MC=6314F5FD;S=HAlice,0,0,TT,-1:HBob,1,0:X:CE:;";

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
        data.extend(GAME_INFO);
        data.push(0);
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
            header.build_time,
            BuildTime::parse_iso("2026-06-20T23:29:03")
        );
        assert_eq!(header.map_key().as_deref(), Some("userdata/maps/tansooo"));
        assert_eq!(header.players(), ["Alice", "Bob"]);
        assert_eq!(
            legacy_client_for(header.exe_crc, header.build_time.unwrap())
                .map(|client| client.build.as_str()),
            Some("062026")
        );
    }

    #[test]
    fn the_build_time_is_read_out_of_the_localized_text() {
        let time = BuildTime::parse_iso("2026-04-02T20:35:55").unwrap();
        for text in [
            "Apr  2 2026 20:35:55",
            "Built Apr  2 2026 at 20:35:55",
            "20:35:55 · Apr  2 2026",
            "Erstellt: Apr  2 2026 20:35:55 Uhr",
        ] {
            assert_eq!(BuildTime::find(text), Some(time), "{text}");
        }
        assert_eq!(time.to_string(), "2026-04-02T20:35:55");
        for text in [
            "",
            "Version 1.04",
            "Abc  2 2026 20:35:55",
            "Apr  2 2026",
            "25:00:00",
        ] {
            assert_eq!(BuildTime::find(text), None, "{text}");
        }
        assert_eq!(BuildTime::parse_iso("2026-13-02T20:35:55"), None);
        assert!(BuildTime::parse_iso("2026-06-20T23:29:03").unwrap() > time);
    }

    fn published(release: &str, built: &str, written: u32, compatible: &[u32]) -> PublishedClient {
        PublishedClient {
            folder: std::path::PathBuf::from(release),
            release: release.into(),
            identity: ReplayIdentity {
                exe_crc: written,
                compatible_exe_crcs: compatible.to_vec(),
                build_time: BuildTime::parse_iso(built).unwrap(),
            },
        }
    }

    fn header_of(exe_crc: u32, built: &str) -> ReplayHeader {
        let mut header = parse_header(&replay(exe_crc, 0xFEAA_E3F3)).unwrap();
        header.build_time = BuildTime::find(built);
        header
    }

    #[test]
    fn the_newest_compatible_client_plays_a_replay_before_any_exact_legacy_build() {
        // Retail CD, Steam and EA App CRCs of an upstream retail compatible build.
        const RETAIL: [u32; 3] = [0x3B6F_B2CF, 0xF6A4_221B, 0xC418_1EB9];
        let clients = [
            published("2026.11.0", "2026-11-01T10:00:00", 0x1111_1111, &RETAIL),
            published("2026.12.0", "2026-12-01T10:00:00", 0x2222_2222, &RETAIL),
            published(
                "2026.10.0",
                "2026-10-01T10:00:00",
                0x3333_3333,
                &[0x48D6_7663],
            ),
        ];
        for crc in RETAIL {
            assert_eq!(
                player_for(&header_of(crc, "Mar 10 2005 13:47:03"), &clients),
                Player::Published(&clients[1]),
                "{crc:08X} goes to the newest client that lists it"
            );
        }
        // A client's own written CRC plays too.
        assert_eq!(
            player_for(&header_of(0x1111_1111, "Nov  1 2026 10:00:00"), &clients),
            Player::Published(&clients[0])
        );
        // A published client that lists a legacy CRC wins over the legacy build.
        assert_eq!(
            player_for(&header_of(0x48D6_7663, "Jun 20 2026 23:29:03"), &clients),
            Player::Published(&clients[2])
        );
        // Else the exact legacy build, by CRC and build time.
        match player_for(
            &header_of(0x48D6_7663, "Jun 20 2026 23:29:03"),
            &clients[..2],
        ) {
            Player::Legacy(client) => assert_eq!(client.build, "062026"),
            other => panic!("{other:?}"),
        }
        // The same CRC with another build time (a dev build writing it) is no legacy build.
        assert_eq!(
            player_for(
                &header_of(0x48D6_7663, "Jun 21 2026 09:00:00"),
                &clients[..2]
            ),
            Player::Unknown
        );
        assert_eq!(
            player_for(&header_of(0x0BAD_0BAD, "Jun 21 2026 09:00:00"), &clients),
            Player::Unknown
        );
    }

    #[test]
    fn the_ini_crc_names_the_data_set_for_the_clients_crc_kind() {
        use crate::detect::Game;
        assert_eq!(
            data_set_for(Game::ZeroHour, CrcKind::Retail, 0xCF56_8FE6),
            Some(DataSet::CommunityPatch("1.0.0"))
        );
        assert_eq!(
            data_set_for(Game::ZeroHour, CrcKind::GenOnline, 0xDDF3_1B10),
            Some(DataSet::Retail)
        );
        assert_eq!(
            data_set_for(Game::Generals, CrcKind::Retail, 0x98FA_8CC7),
            Some(DataSet::Retail)
        );
        // A value of one kind means nothing in the other, and a mod is not in the table.
        assert_eq!(
            data_set_for(Game::ZeroHour, CrcKind::Retail, 0xDDF3_1B10),
            None
        );
        assert_eq!(
            data_set_for(Game::ZeroHour, CrcKind::Retail, 0xB859_D2F9),
            None
        );
    }

    #[test]
    fn a_replay_identity_round_trips_and_reads_the_release_tools_forms() {
        let identity = ReplayIdentity {
            exe_crc: 0x09E0_84C5,
            compatible_exe_crcs: vec![0x3B6F_B2CF],
            build_time: BuildTime::parse_iso("2026-11-23T18:57:51").unwrap(),
        };
        let json = serde_json::to_string(&identity).unwrap();
        assert_eq!(
            json,
            r#"{"exe_crc":"09E084C5","compatible_exe_crcs":["3B6FB2CF"],"build_time":"2026-11-23T18:57:51"}"#
        );
        assert_eq!(
            serde_json::from_str::<ReplayIdentity>(&json).unwrap(),
            identity
        );
        let lone: ReplayIdentity =
            serde_json::from_str(r#"{"exe_crc":"0x09e084c5","build_time":"Nov 23 2026 18:57:51"}"#)
                .unwrap();
        assert!(lone.compatible_exe_crcs.is_empty() && lone.plays(0x09E0_84C5));
        for bad in [
            r#"{"exe_crc":"9E084C5","build_time":"2026-11-23T18:57:51"}"#,
            r#"{"exe_crc":"09E084C5","build_time":"yesterday"}"#,
        ] {
            assert!(
                serde_json::from_str::<ReplayIdentity>(bad).is_err(),
                "{bad}"
            );
        }
        assert_eq!(parse_crc(" 0x3b6fb2cf "), Some(0x3B6F_B2CF));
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
        let mut times: Vec<(u32, BuildTime)> = clients
            .iter()
            .map(|client| (client.exe_crc, client.built))
            .collect();
        times.dedup();
        assert_eq!(
            times.len(),
            clients.len(),
            "one (exe CRC, build time) per build"
        );
        assert!(
            legacy_clients()
                .iter()
                .all(|client| client.exe_crc != 0xDA2B_4B18),
            "the retail-compatible CRC is no build"
        );
    }

    /// Reads every replay of a real Replays folder (`GO_REPLAYS`) and prints which client plays
    /// it with no published client known; each header must give a build time.
    #[test]
    #[ignore = "reads the real Replays folder named by GO_REPLAYS"]
    fn real_replays_find_their_legacy_build() {
        let folder = std::env::var_os("GO_REPLAYS").expect("set GO_REPLAYS");
        let mut legacy = std::collections::BTreeMap::<&str, usize>::new();
        let mut unknown = 0;
        for entry in fs::read_dir(folder).unwrap().flatten() {
            let Ok(header) = read_header(&entry.path()) else {
                continue;
            };
            assert!(header.build_time.is_some(), "{}", header.built);
            match player_for(&header, &[]) {
                Player::Legacy(client) => *legacy.entry(client.build.as_str()).or_default() += 1,
                _ => unknown += 1,
            }
        }
        println!("legacy builds: {legacy:?}, no client: {unknown}");
        assert!(!legacy.is_empty());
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

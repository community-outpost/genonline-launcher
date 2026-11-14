//! Synthetic game folders used by tests and by the GenVersion cross-check
//! (`cargo run --example make_fixtures -- <dir>`).

use std::path::Path;

use crate::inicheck::big;

fn write(path: &Path, data: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, data).unwrap();
}

/// Base content every synthetic install shares.
pub fn base_files() -> Vec<(&'static str, &'static [u8])> {
    vec![
        (
            "Data\\INI\\Default\\GameData.ini",
            b"GameData\r\n  Value = 1 ; comment\r\nEnd\r\n",
        ),
        ("Data\\INI\\GameData.ini", b"GameData\n  Extra = 2\nEnd\n"),
        ("Data\\INI\\Water.ini", b"WaterSet\n  Skybox = yes\nEnd\n"),
        ("Data\\INI\\Weapon.ini", b"Weapon Gun\n  Damage = 10\nEnd\n"),
        ("Data\\INI\\Armor.ini", b"Armor Plate\n  Armor = 50%\nEnd\n"),
        (
            "Data\\INI\\Object\\AmericaInfantry.ini",
            b"Object Ranger\n  BuildCost = 225\nEnd\n",
        ),
        (
            "Data\\INI\\Object\\China\\Tank.ini",
            b"Object Overlord\n  BuildCost = 2000\nEnd\n",
        ),
        (
            "Data\\INI\\Upgrade.ini",
            b"Upgrade Up\n  BuildTime = 5\nEnd\n",
        ),
    ]
}

/// 1: Zero Hour, only INIZH.big.
pub fn zh_plain(dir: &Path) {
    write(&dir.join("INIZH.big"), &big::build(&base_files()));
}

/// 2: Zero Hour with two extra archives, a loose file and a -mod archive
/// (mod archive written to `<dir>\..\mod.big`).
pub fn zh_layers(dir: &Path) {
    zh_plain(dir);
    write(
        &dir.join("a.big"),
        &big::build(&[("Data\\INI\\Armor.ini", b"Armor Plate\n  Armor = 10%\nEnd\n")]),
    );
    write(
        &dir.join("z.big"),
        &big::build(&[
            ("Data\\INI\\Armor.ini", b"Armor Plate\n  Armor = 99%\nEnd\n"),
            ("Data\\INI\\Weapon.ini", b"Weapon Gun\n  Damage = 99\nEnd\n"),
        ]),
    );
    write(
        &dir.join("Data\\INI\\Object\\AmericaInfantry.ini"),
        b"Object Ranger\n  BuildCost = 1\nEnd\n",
    );
    write(
        &dir.parent().unwrap().join("mod.big"),
        &big::build(&[(
            "Data/INI/Upgrade.ini",
            b"Upgrade Up\n  BuildTime = 1\nEnd\n",
        )]),
    );
}

/// 3: Zero Hour with a stale `Data\INI\INIZH.big` copy and a community patch
/// in `<dir>\..\userdata\GeneralsOnlineGameData`.
pub fn zh_go(dir: &Path) {
    write(&dir.join("INIZH.big"), &big::build(&base_files()));
    write(
        &dir.join("Data\\INI\\INIZH.big"),
        &big::build(&[("Data\\INI\\Weapon.ini", b"Weapon Gun\n  Damage = 5\nEnd\n")]),
    );
    write(
        &dir.join("990_Decals.big"),
        &big::build(&[(
            "Data\\INI\\Object\\AmericaInfantry.ini",
            b"Object Ranger\n  Decal = yes\nEnd\n",
        )]),
    );
    write(
        &dir.join("!Early.big"),
        &big::build(&[("Data\\INI\\Armor.ini", b"Armor Plate\n  Armor = 1%\nEnd\n")]),
    );
    let ud = dir.parent().unwrap().join("userdata");
    write(
        &ud.join("GeneralsOnlineGameData")
            .join(crate::inicheck::install::PATCH_FILE),
        &big::build(&[
            ("Data\\INI\\Weapon.ini", b"Weapon Gun\n  Damage = 12\nEnd\n"),
            ("Data\\INI\\Armor.ini", b"Armor Plate\n  Armor = 45%\nEnd\n"),
            (
                "Data\\INI\\GameData.ini",
                b"GameData\n  Patched = yes\nEnd\n",
            ),
        ]),
    );
    std::fs::create_dir_all(ud.join("GeneralsOnlineData")).unwrap();
    write(&dir.join("GeneralsOnlineZH.exe"), b"MZ");
}

/// 4: line-handling edge cases (overlong line, tabs, comment-only lines).
pub fn zh_edge(dir: &Path) {
    let mut long = b"GameData\n  Name = ".to_vec();
    long.extend(std::iter::repeat_n(b'x', 1500));
    long.extend_from_slice(b"\n\tTabbed = 1\n;only comment\nEnd");
    let mut files = base_files();
    files[0] = (
        "Data\\INI\\Default\\GameData.ini",
        Box::leak(long.into_boxed_slice()),
    );
    write(&dir.join("INIZH.big"), &big::build(&files));
}

/// 5: retail Generals, only `INI.big` (the synthetic base content).
pub fn generals_plain(dir: &Path) {
    write(&dir.join("INI.big"), &big::build(&base_files()));
}

/// The known-good fingerprint of synthetic files: the tests pass it to the retail check as the
/// retail reference (the real one is `data/known_good.json`).
pub fn fingerprint(files: &[(&str, &[u8])]) -> crate::inicheck::known_good::ArchiveFingerprint {
    use sha2::{Digest, Sha256};
    crate::inicheck::known_good::ArchiveFingerprint {
        archive_sha256: String::new(),
        archive_bytes: 0,
        files: files
            .iter()
            .map(|(path, data)| {
                let hash: String = Sha256::digest(data)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                (crate::inicheck::paths::normalize_key(path), hash)
            })
            .collect(),
    }
}

//! Rosetta 2: Apple silicon runs Intel programs once the player installs it through
//! `softwareupdate`, which needs an administrator.

use crate::platform::binary_translation::{BinaryTranslation, TranslationInstall};
use std::{fs::File, io::Read, path::Path, process::Command};

/// The translation service, present once Rosetta is installed.
const RUNTIME: &str = "/usr/libexec/rosetta/oahd";
const INSTALL_SCRIPT: &str = "do shell script \"/usr/sbin/softwareupdate --install-rosetta \
                              --agree-to-license\" with administrator privileges";
/// AppleScript's error number for a prompt the user closed.
const USER_CANCELLED: &str = "(-128)";
/// Enough of a Mach-O file for its header and every slice of a universal file.
const HEADER_BYTES: usize = 4096;
const CPU_TYPE_ARM64: u32 = 0x0100_000C;
const FAT_MAGIC: u32 = 0xCAFE_BABE;
const FAT_MAGIC_64: u32 = 0xCAFE_BABF;
const MH_MAGIC: u32 = 0xFEED_FACE;
const MH_MAGIC_64: u32 = 0xFEED_FACF;
const FAT_ARCH_BYTES: usize = 20;
const FAT_ARCH_64_BYTES: usize = 32;

pub struct RosettaBinaryTranslation;

impl BinaryTranslation for RosettaBinaryTranslation {
    fn name(&self) -> &'static str {
        "Rosetta 2"
    }

    fn needs_install(&self, program: &Path) -> bool {
        if std::env::consts::ARCH != "aarch64" {
            return false;
        }
        if Path::new(RUNTIME).exists() {
            return false;
        }
        let Some(processors) = read_header(program).map(|header| processors(&header)) else {
            return false;
        };
        !processors.is_empty() && !processors.contains(&CPU_TYPE_ARM64)
    }

    fn install(&self) -> TranslationInstall {
        let output = match Command::new("/usr/bin/osascript")
            .args(["-e", INSTALL_SCRIPT])
            .output()
        {
            Ok(output) => output,
            Err(error) => return TranslationInstall::Failed(error.to_string()),
        };
        let errors = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if errors.contains(USER_CANCELLED) {
            return TranslationInstall::Cancelled;
        }
        if !output.status.success() {
            return TranslationInstall::Failed(errors);
        }
        if !Path::new(RUNTIME).exists() {
            return TranslationInstall::Failed(
                "Rosetta is still missing after its install".to_owned(),
            );
        }
        TranslationInstall::Installed
    }

    fn is_foreign_program_error(&self, error: &std::io::Error) -> bool {
        error.raw_os_error() == Some(libc::EBADARCH)
    }
}

fn read_header(program: &Path) -> Option<Vec<u8>> {
    let mut header = Vec::with_capacity(HEADER_BYTES);
    File::open(program)
        .ok()?
        .take(HEADER_BYTES as u64)
        .read_to_end(&mut header)
        .ok()?;
    Some(header)
}

/// The processor types a Mach-O file carries, one per slice. Empty for any other file.
fn processors(header: &[u8]) -> Vec<u32> {
    match big_endian(header, 0) {
        Some(FAT_MAGIC) => universal_processors(header, FAT_ARCH_BYTES),
        Some(FAT_MAGIC_64) => universal_processors(header, FAT_ARCH_64_BYTES),
        _ => thin_processor(header).into_iter().collect(),
    }
}

fn universal_processors(header: &[u8], entry_bytes: usize) -> Vec<u32> {
    let count = big_endian(header, 4).unwrap_or(0) as usize;
    (0..count)
        .map_while(|slice| big_endian(header, 8 + slice * entry_bytes))
        .collect()
}

fn thin_processor(header: &[u8]) -> Option<u32> {
    let magic = little_endian(header, 0)?;
    (magic == MH_MAGIC || magic == MH_MAGIC_64)
        .then(|| little_endian(header, 4))
        .flatten()
}

fn big_endian(bytes: &[u8], at: usize) -> Option<u32> {
    let word = bytes.get(at..at + 4)?;
    Some(u32::from_be_bytes(word.try_into().ok()?))
}

fn little_endian(bytes: &[u8], at: usize) -> Option<u32> {
    let word = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes(word.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CPU_TYPE_X86_64: u32 = 0x0100_0007;

    fn thin(processor: u32) -> Vec<u8> {
        let mut header = MH_MAGIC_64.to_le_bytes().to_vec();
        header.extend(processor.to_le_bytes());
        header.extend([0; 24]);
        header
    }

    fn universal(processors: &[u32]) -> Vec<u8> {
        let mut header = FAT_MAGIC.to_be_bytes().to_vec();
        header.extend((processors.len() as u32).to_be_bytes());
        for processor in processors {
            header.extend(processor.to_be_bytes());
            header.extend([0; FAT_ARCH_BYTES - 4]);
        }
        header
    }

    #[test]
    fn a_thin_program_carries_its_one_processor() {
        assert_eq!(processors(&thin(CPU_TYPE_X86_64)), [CPU_TYPE_X86_64]);
        assert_eq!(processors(&thin(CPU_TYPE_ARM64)), [CPU_TYPE_ARM64]);
    }

    #[test]
    fn a_universal_program_carries_every_slice() {
        let header = universal(&[CPU_TYPE_X86_64, CPU_TYPE_ARM64]);

        assert_eq!(processors(&header), [CPU_TYPE_X86_64, CPU_TYPE_ARM64]);
    }

    #[test]
    fn a_file_that_is_no_program_carries_no_processor() {
        assert!(processors(b"#!/bin/bash\n").is_empty());
        assert!(processors(&[]).is_empty());
    }

    #[test]
    fn a_universal_header_cut_short_keeps_the_slices_it_has() {
        let mut header = universal(&[CPU_TYPE_X86_64, CPU_TYPE_ARM64]);
        header.truncate(8 + FAT_ARCH_BYTES);

        assert_eq!(processors(&header), [CPU_TYPE_X86_64]);
    }

    #[test]
    fn an_arm_program_never_needs_rosetta() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("steamcmd");
        std::fs::write(&program, universal(&[CPU_TYPE_X86_64, CPU_TYPE_ARM64])).unwrap();

        assert!(!RosettaBinaryTranslation.needs_install(&program));
    }

    #[test]
    fn the_bad_processor_error_of_a_start_is_foreign() {
        let error = std::io::Error::from_raw_os_error(libc::EBADARCH);

        assert!(RosettaBinaryTranslation.is_foreign_program_error(&error));
        assert!(!RosettaBinaryTranslation.is_foreign_program_error(&std::io::Error::other("x")));
    }
}

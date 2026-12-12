//! SteamCMD itself: Valve's archive unpacked into the launcher's own folder, once.

use crate::platform::{execute_permission::ExecutePermission, steam_cmd::SteamCmd};
use flate2::read::GzDecoder;
use std::{
    fs, io,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

/// Valve's archive is a few megabytes; anything far bigger is not SteamCMD.
const ARCHIVE_LIMIT: u64 = 64 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// The folder an archive is unpacked in before it takes SteamCMD's place.
const STAGING_SUFFIX: &str = "partial";

#[derive(Debug)]
pub enum ToolError {
    Download(String),
    Unpack(io::Error),
    /// The archive has no program where this system's SteamCMD runs from.
    NoProgram,
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Download(error) => write!(f, "SteamCMD could not be downloaded: {error}"),
            Self::Unpack(error) => write!(f, "SteamCMD could not be unpacked: {error}"),
            Self::NoProgram => write!(f, "the SteamCMD archive has no program for this system"),
        }
    }
}

/// The program of SteamCMD in `folder`.
pub fn tool_program(folder: &Path, tool: &SteamCmd) -> PathBuf {
    folder.join(tool.program)
}

/// Downloads Valve's SteamCMD archive.
pub fn download_archive(tool: &SteamCmd) -> Result<Vec<u8>, ToolError> {
    crate::platform::tls::ensure_provider();
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(IDLE_TIMEOUT)
        .user_agent(concat!("genonline-launcher/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .build()
        .map_err(|error| ToolError::Download(error.to_string()))?;
    let response = client
        .get(tool.archive)
        .send()
        .and_then(|response| response.error_for_status())
        .map_err(|error| ToolError::Download(error.to_string()))?;
    let mut archive = Vec::new();
    response
        .take(ARCHIVE_LIMIT)
        .read_to_end(&mut archive)
        .map_err(|error| ToolError::Download(error.to_string()))?;
    Ok(archive)
}

/// Unpacks `archive` as SteamCMD's `folder` and lets its program run. An unpack that fails leaves
/// the folder as it was.
pub fn install_tool(
    folder: &Path,
    tool: &SteamCmd,
    archive: &[u8],
    permission: &dyn ExecutePermission,
) -> Result<PathBuf, ToolError> {
    let staging = folder.with_extension(STAGING_SUFFIX);
    remove_folder(&staging).map_err(ToolError::Unpack)?;
    fs::create_dir_all(&staging).map_err(ToolError::Unpack)?;
    tar::Archive::new(GzDecoder::new(archive))
        .unpack(&staging)
        .map_err(ToolError::Unpack)?;
    let staged_program = tool_program(&staging, tool);
    if !staged_program.is_file() {
        return Err(ToolError::NoProgram);
    }
    permission
        .allow_execute(&staged_program)
        .map_err(ToolError::Unpack)?;
    remove_folder(folder).map_err(ToolError::Unpack)?;
    fs::rename(&staging, folder).map_err(ToolError::Unpack)?;
    Ok(tool_program(folder, tool))
}

fn remove_folder(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::platform::execute_permission::ExecutePermission;
    use flate2::{Compression, write::GzEncoder};
    use std::os::unix::fs::PermissionsExt;

    const TOOL: SteamCmd = SteamCmd {
        archive: "https://example.invalid/steamcmd.tar.gz",
        program: "steamcmd",
    };

    struct ModeBits;

    impl ExecutePermission for ModeBits {
        fn is_executable(&self, path: &Path) -> io::Result<bool> {
            Ok(fs::metadata(path)?.permissions().mode() & 0o111 != 0)
        }

        fn allow_execute(&self, path: &Path) -> io::Result<()> {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        }
    }

    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        for (name, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, name, *data).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn the_archive_becomes_the_folder_with_a_program_that_runs() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("steamcmd");
        let archive = archive(&[("./steamcmd", b"program"), ("./steamcmd.sh", b"script")]);

        let program = install_tool(&folder, &TOOL, &archive, &ModeBits).unwrap();

        assert_eq!(program, folder.join("steamcmd"));
        assert!(ModeBits.is_executable(&program).unwrap());
        assert!(folder.join("steamcmd.sh").is_file());
        assert!(!folder.with_extension(STAGING_SUFFIX).exists());
    }

    #[test]
    fn a_new_archive_replaces_a_broken_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("steamcmd");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("leftover"), b"x").unwrap();

        install_tool(
            &folder,
            &TOOL,
            &archive(&[("steamcmd", b"program")]),
            &ModeBits,
        )
        .unwrap();

        assert!(!folder.join("leftover").exists());
    }

    #[test]
    fn an_archive_without_the_program_leaves_the_folder_alone() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("steamcmd");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("kept"), b"x").unwrap();

        let error = install_tool(&folder, &TOOL, &archive(&[("readme.txt", b"x")]), &ModeBits);

        assert!(matches!(error, Err(ToolError::NoProgram)), "{error:?}");
        assert!(folder.join("kept").is_file());
    }

    #[test]
    fn a_broken_archive_is_an_unpack_error() {
        let dir = tempfile::tempdir().unwrap();

        let error = install_tool(&dir.path().join("steamcmd"), &TOOL, b"not gzip", &ModeBits);

        assert!(matches!(error, Err(ToolError::Unpack(_))), "{error:?}");
    }
}

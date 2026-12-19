//! Valve's SteamCMD for this system, which downloads the games from Steam where no Steam client
//! installs them.

/// Where Valve publishes SteamCMD for a system and which file of it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SteamCmd {
    /// The gzip tar archive with SteamCMD, unpacked as it is into SteamCMD's own folder.
    pub archive: &'static str,
    /// The program in that folder that runs SteamCMD.
    pub program: &'static str,
}

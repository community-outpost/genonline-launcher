//! Which documents of the delivery feed carry the client of this system.

/// Where the feed keeps the client of this system. A platform folder is named `<os>-<arch>`, the
/// way the launcher's own update names its platforms, such as `darwin-aarch64`, so each build of
/// the launcher reads only the client built for its processor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientFeed {
    /// The feed carries no client for this system.
    Absent,
    /// The documents outside the platform folders, where the feed began.
    Original,
    /// The documents in the folder of this operating system and the launcher's processor.
    Platform(&'static str),
}

impl ClientFeed {
    /// The platform folder, such as `darwin-aarch64`. `None` for the original documents and for a
    /// system without a client.
    pub fn platform(self) -> Option<String> {
        let Self::Platform(os) = self else {
            return None;
        };
        Some(format!("{os}-{}", std::env::consts::ARCH))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_platform_folder_names_the_system_and_the_processor_of_the_build() {
        let folder = ClientFeed::Platform("darwin").platform();

        assert_eq!(folder, Some(format!("darwin-{}", std::env::consts::ARCH)));
    }

    #[test]
    fn the_original_documents_and_a_system_without_a_client_have_no_platform_folder() {
        assert_eq!(ClientFeed::Original.platform(), None);
        assert_eq!(ClientFeed::Absent.platform(), None);
    }
}

use super::AREA;
use crate::{platform::log, settings::client};
use std::path::Path;

/// A client.json problem never fails the install, so it is only logged.
pub(super) fn save_client_json(path: &Path, provider: Option<&str>, eos_p2p: Option<bool>) {
    if provider.is_none() && eos_p2p.is_none() {
        return;
    }
    match client::prepare_for_edit(path) {
        Ok(client::ClientJsonState::Ready) => {}
        Ok(client::ClientJsonState::BackedUp(backup)) => log::info(
            AREA,
            &format!(
                "client.json could not be read; kept it as {} and wrote a new one",
                backup.display()
            ),
        ),
        Ok(client::ClientJsonState::Newer) => {
            log::info(
                AREA,
                "client.json belongs to a newer game version; left it unchanged",
            );
            return;
        }
        Err(error) => {
            log::error(
                AREA,
                "Could not check client.json; left it unchanged",
                &error,
            );
            return;
        }
    }
    if let Some(provider) = provider
        && let Err(error) = client::save_client_anticheat(path, provider)
    {
        log::error(AREA, "Could not save the anti-cheat to client.json", &error);
    }
    if let Some(on) = eos_p2p
        && let Err(error) = client::save_eos_p2p(path, on)
    {
        log::error(AREA, "Could not save EOS P2P to client.json", &error);
    }
}

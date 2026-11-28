//! The slow integration tests: the installer, upgrade and uninstall flows, the self-update with
//! the real launcher as its payload, the network failovers that wait on timeouts, every home
//! state in every language, the scroll bars and the notices check. `cargo test` leaves them
//! out; `cargo test --test slow` runs them.

mod home_layout;
mod installer_flow;
mod installer_upgrade;
mod network_robustness;
mod one_launcher;
mod scroll_bars;
mod selfupdate_security;
mod third_party_notices;
mod uninstall;

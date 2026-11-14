//! The TLS crypto provider every HTTP client uses.
//!
//! reqwest's `rustls-no-provider` feature takes rustls's process-wide default provider and panics
//! when none is installed, so [`ensure_provider`] runs before each `Client::builder()`.

use std::sync::Once;

/// Installs ring as rustls's process-wide crypto provider, once. Safe to call from any thread
/// and any number of times; a provider installed earlier by someone else is kept.
pub fn ensure_provider() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        // Err means a provider is already installed, which is all that is needed.
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_provider_is_installed_and_clients_build() {
        ensure_provider();
        ensure_provider();
        assert!(rustls::crypto::CryptoProvider::get_default().is_some());
        assert!(reqwest::Client::builder().build().is_ok());
        assert!(reqwest::blocking::Client::builder().build().is_ok());
    }
}

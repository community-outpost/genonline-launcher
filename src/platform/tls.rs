//! reqwest's `rustls-no-provider` feature uses rustls's process-wide default provider and panics
//! when none is installed. [`ensure_provider`] therefore runs before each `Client::builder()`.

use std::sync::Once;

/// Installs ring as the process-wide provider once, keeping any provider installed earlier.
pub fn ensure_provider() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        // Err means a provider is already installed, which is all that is needed.
        // rustls 0.23.48 deprecates the ring provider for lacking post-quantum key exchange; ring is still the pure-Rust provider this static-CRT, Windows 7 build needs (no aws-lc C build).
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let _ = provider.install_default();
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

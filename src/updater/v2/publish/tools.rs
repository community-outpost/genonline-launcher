//! The publisher's zstd compression and minisign keys (PATCH_FORMAT 4.3, 10, 11.1). These need the
//! `zstd` and `minisign` crates, which are dev-dependencies only, so this file is never part of
//! the launcher: it is compiled into the library's unit tests (`publish::tools`) and into
//! `examples/patch_pack` (through `#[path]`). It uses nothing but std and those two crates.

// Compiled twice: the example uses all of it, the library's tests part of it.
#![allow(dead_code)]

use std::io::Cursor;

/// zstd level 19 (4.3).
pub const LEVEL: i32 = 19;

/// One zstd frame of `data`: level 19, the source size pledged and written in the frame header,
/// long-distance matching, the window at most `2^window_log` (the publisher passes
/// `publish::window_log`, what the launcher's decoder accepts for this size), no checksum (every
/// object is checked by its SHA-256).
pub fn compress(data: &[u8], window_log: u32) -> Result<Vec<u8>, String> {
    use zstd::zstd_safe::CParameter;
    let error = |e: std::io::Error| format!("zstd: {e}");
    let mut compressor = zstd::bulk::Compressor::new(LEVEL).map_err(error)?;
    for parameter in [
        CParameter::WindowLog(window_log),
        CParameter::EnableLongDistanceMatching(true),
        CParameter::ContentSizeFlag(true),
        CParameter::ChecksumFlag(false),
    ] {
        compressor.set_parameter(parameter).map_err(error)?;
    }
    compressor
        .set_pledged_src_size(Some(data.len() as u64))
        .map_err(error)?;
    compressor.compress(data).map_err(error)
}

/// A minisign secret key with its public key.
pub struct SigningKey {
    secret: minisign::SecretKey,
    public: minisign::PublicKey,
}

/// What `keygen` wrote.
pub struct Generated {
    pub key_id: String,
    /// The public key's base64 line, as `installer/content-<name>.key.pub` lists it.
    pub public_line: String,
}

impl SigningKey {
    /// A new key pair kept in memory, unencrypted (tests).
    pub fn generate() -> Result<Self, String> {
        let pair = minisign::KeyPair::generate_unencrypted_keypair().map_err(|e| e.to_string())?;
        Ok(Self {
            secret: pair.sk,
            public: pair.pk,
        })
    }

    /// Loads a minisign secret key file (`keygen`'s `<name>.key`), decrypting it with `password`.
    pub fn load(text: &str, password: String) -> Result<Self, String> {
        let secret = minisign::SecretKey::from_box(text.to_owned().into(), Some(password))
            .map_err(|e| format!("the secret key does not open: {e}"))?;
        let public = minisign::PublicKey::from_secret_key(&secret).map_err(|e| e.to_string())?;
        Ok(Self { secret, public })
    }

    /// The public key's base64 line.
    pub fn public_line(&self) -> String {
        self.public.to_base64()
    }

    /// The key id as minisign prints it.
    pub fn key_id(&self) -> String {
        key_id(self.public.keynum())
    }

    /// A detached `.minisig` over the exact bytes (prehashed). The trusted comment is fixed, so
    /// nothing in the signature depends on the clock; the signature itself is randomized.
    pub fn sign(&self, data: &[u8], file: &str) -> Result<Vec<u8>, String> {
        minisign::sign(
            Some(&self.public),
            &self.secret,
            Cursor::new(data),
            Some(&format!("file:{file}")),
            Some("Generals Online content signature"),
        )
        .map(|signature| signature.to_string().into_bytes())
        .map_err(|e| format!("signing failed: {e}"))
    }
}

fn key_id(keynum: &[u8]) -> String {
    keynum.iter().rev().map(|b| format!("{b:02X}")).collect()
}

/// A new password-encrypted key pair: `<out>/<name>.key` (the secret key, encrypted with
/// `password`) and `<out>/<name>.pub`. Existing files are never replaced.
pub fn keygen(out: &std::path::Path, name: &str, password: String) -> Result<Generated, String> {
    if password.is_empty() {
        return Err("the password is empty; the secret key must be encrypted".into());
    }
    let secret_path = out.join(format!("{name}.key"));
    let public_path = out.join(format!("{name}.pub"));
    for path in [&secret_path, &public_path] {
        if path.exists() {
            return Err(format!(
                "{} already exists; keys are never replaced",
                path.display()
            ));
        }
    }
    let pair = minisign::KeyPair::generate_encrypted_keypair(Some(password))
        .map_err(|e| format!("key generation failed: {e}"))?;
    let comment = format!("Generals Online content {name} key");
    let secret_text = pair
        .sk
        .to_box(Some(&comment))
        .map_err(|e| e.to_string())?
        .to_string();
    let public_text = pair.pk.to_box().map_err(|e| e.to_string())?.to_string();
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    for (path, text) in [(&secret_path, secret_text), (&public_path, public_text)] {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        std::io::Write::write_all(&mut file, text.as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(Generated {
        key_id: key_id(pair.pk.keynum()),
        public_line: pair.pk.to_base64(),
    })
}

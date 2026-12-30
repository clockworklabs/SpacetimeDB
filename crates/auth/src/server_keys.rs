use anyhow::Context as _;
use p256::pkcs8::{EncodePrivateKey as _, EncodePublicKey as _, LineEnding};
use p256::SecretKey;
use spacetimedb_paths::cli::{PrivKeyPath, PubKeyPath};
use std::io;
use std::path::Path;

/// An EC key pair in PEM format.
pub struct EcKeyPair {
    pub public_key_bytes: Vec<u8>,
    pub private_key_bytes: Vec<u8>,
}

impl EcKeyPair {
    pub fn new(public_key_bytes: Vec<u8>, private_key_bytes: Vec<u8>) -> Self {
        Self {
            public_key_bytes,
            private_key_bytes,
        }
    }

    pub fn generate() -> anyhow::Result<Self> {
        let key = SecretKey::random(&mut rand08::rngs::OsRng);
        Ok(Self {
            public_key_bytes: key.public_key().to_public_key_pem(LineEnding::LF)?.into_bytes(),
            private_key_bytes: key.to_pkcs8_pem(LineEnding::LF)?.as_bytes().to_vec(),
        })
    }

    pub fn write_to_files(&self, public_key_path: &PubKeyPath, private_key_path: &PrivKeyPath) -> anyhow::Result<()> {
        public_key_path.write(&self.public_key_bytes)?;
        private_key_path.write(&self.private_key_bytes)?;
        Ok(())
    }

    /// Reads the pair, or creates it if neither file exists.
    pub fn get_or_create(public_key_path: &PubKeyPath, private_key_path: &PrivKeyPath) -> anyhow::Result<Self> {
        // Only a missing file counts as missing, so that a key we can't read is never replaced.
        let read = |path: &Path| match std::fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err).with_context(|| format!("Unable to read {}", path.display())),
        };
        match (read(public_key_path.as_ref())?, read(private_key_path.as_ref())?) {
            (Some(public), Some(private)) => Ok(Self::new(public, private)),
            (None, None) => {
                let keys = Self::generate()?;
                keys.write_to_files(public_key_path, private_key_path)?;
                Ok(keys)
            }
            (None, Some(_)) => anyhow::bail!("Unable to read public key for JWT token verification"),
            (Some(_), None) => anyhow::bail!("Unable to read private key for JWT token signing"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spacetimedb_paths::{cli::ConfigDir, FromPathUnchecked};

    #[test]
    fn never_replaces_an_existing_key() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = ConfigDir::from_path_unchecked(tmp.path());
        let get = || EcKeyPair::get_or_create(&dir.jwt_pub_key(), &dir.jwt_priv_key());

        let created = get()?;
        let loaded = get()?;
        assert_eq!(loaded.public_key_bytes, created.public_key_bytes);
        assert_eq!(loaded.private_key_bytes, created.private_key_bytes);
        std::fs::remove_file(dir.jwt_priv_key())?;
        assert!(get().is_err());
        std::fs::remove_file(dir.jwt_pub_key())?;
        // Can't be read as a file.
        std::fs::create_dir(dir.jwt_pub_key())?;
        assert!(get().is_err());
        assert!(dir.jwt_priv_key().read().is_err());
        Ok(())
    }
}

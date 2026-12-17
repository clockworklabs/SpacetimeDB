use anyhow::Context as _;
use p256::pkcs8::{DecodePrivateKey as _, EncodePrivateKey as _, EncodePublicKey as _, LineEnding};
use p256::SecretKey;
use spacetimedb_paths::cli::{PrivKeyPath, PubKeyPath};
use std::io;
use std::path::Path;

/// The key pair a server signs tokens with, in PEM format.
pub struct EcKeyPair {
    pub public_key_bytes: Vec<u8>,
    pub private_key_bytes: Vec<u8>,
}

impl EcKeyPair {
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

    /// The public key, derived from the private key, so whatever else the public key file holds is never sent.
    pub fn public_key_pem(&self) -> anyhow::Result<String> {
        let key = SecretKey::from_pkcs8_pem(std::str::from_utf8(&self.private_key_bytes)?)?;
        Ok(key.public_key().to_public_key_pem(LineEnding::LF)?)
    }

    /// Creates the files if neither exists. Fails if only one does.
    pub fn get_or_create(public_key_path: &PubKeyPath, private_key_path: &PrivKeyPath) -> anyhow::Result<Self> {
        let public_key = read(public_key_path.as_ref())?;
        let private_key = read(private_key_path.as_ref())?;
        match (public_key, private_key) {
            (Some(public_key_bytes), Some(private_key_bytes)) => Ok(Self {
                public_key_bytes,
                private_key_bytes,
            }),
            (None, None) => {
                let keys = Self::generate()?;
                keys.write_to_files(public_key_path, private_key_path)?;
                Ok(keys)
            }
            (None, Some(_)) => anyhow::bail!("missing public key {}", public_key_path.display()),
            (Some(_), None) => anyhow::bail!("missing private key {}", private_key_path.display()),
        }
    }
}

fn read(path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(key) => Ok(Some(key)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("could not read {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spacetimedb_paths::{cli::ConfigDir, FromPathUnchecked};

    #[test]
    fn keeps_an_existing_pair_and_never_replaces_half_of_one() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = ConfigDir::from_path_unchecked(tmp.path());
        let get = || EcKeyPair::get_or_create(&dir.jwt_pub_key(), &dir.jwt_priv_key());

        let created = get()?;
        assert_eq!(get()?.private_key_bytes, created.private_key_bytes);
        assert_eq!(created.public_key_pem()?.as_bytes(), created.public_key_bytes);

        // A private key in the public key file is not sent.
        std::fs::write(dir.jwt_pub_key(), &created.private_key_bytes)?;
        assert!(!get()?.public_key_pem()?.contains("PRIVATE"));

        std::fs::remove_file(dir.jwt_priv_key())?;
        assert!(get().is_err());
        // A directory can't be read as a key file.
        std::fs::create_dir(dir.jwt_priv_key())?;
        std::fs::remove_file(dir.jwt_pub_key())?;
        assert!(get().is_err());
        Ok(())
    }
}

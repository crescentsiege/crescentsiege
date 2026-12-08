//! Pure Argon2id password hashing and verification functions for the server's hashing pool
//! (ARCH-092, ACC-002, ACC-003).
//!
//! Password hashing runs on a dedicated blocking pool outside the storage thread so login floods
//! never delay character saves. Storage itself accepts and returns only [`EncodedPasswordHash`].

use std::fmt;

use argon2::{
    Algorithm, Argon2, Params, PasswordHash, PasswordHasher as _, PasswordVerifier as _, Version,
    password_hash::phc::{Output, ParamsString, Salt},
};

use crate::PasswordHashError;

/// Default memory cost: 64 MiB expressed in KiB (ACC-002).
pub const DEFAULT_MEMORY_KIB: u32 = 64 * 1024;

/// Default number of passes / time cost (ACC-002).
pub const DEFAULT_ITERATIONS: u32 = 3;

/// Default parallelism (ACC-002).
pub const DEFAULT_PARALLELISM: u32 = 1;

/// Default random salt length in bytes (ACC-002).
pub const DEFAULT_SALT_LEN: usize = 16;

/// Default Argon2id digest output length in bytes.
pub const DEFAULT_OUTPUT_LEN: usize = Params::DEFAULT_OUTPUT_LEN;

/// Configurable Argon2id hashing parameters (ARCH-092, ACC-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordHashConfig {
    /// Memory cost in KiB (default: 65,536 KiB = 64 MiB).
    pub memory_kib: u32,
    /// Number of iterations / passes (default: 3).
    pub iterations: u32,
    /// Parallelism (default: 1).
    pub parallelism: u32,
    /// Random salt length in bytes (default: 16).
    pub salt_len: usize,
    /// Output digest length in bytes (default: 32).
    pub output_len: usize,
}

impl Default for PasswordHashConfig {
    fn default() -> Self {
        Self {
            memory_kib: DEFAULT_MEMORY_KIB,
            iterations: DEFAULT_ITERATIONS,
            parallelism: DEFAULT_PARALLELISM,
            salt_len: DEFAULT_SALT_LEN,
            output_len: DEFAULT_OUTPUT_LEN,
        }
    }
}

impl PasswordHashConfig {
    /// Builds validated [`argon2::Params`] for this configuration.
    fn to_argon2_params(self) -> Result<Params, PasswordHashError> {
        if self.salt_len < argon2::MIN_SALT_LEN || self.salt_len > Salt::MAX_LENGTH {
            return Err(PasswordHashError::InvalidSaltLength {
                actual: self.salt_len,
                min: argon2::MIN_SALT_LEN,
                max: Salt::MAX_LENGTH,
            });
        }
        if self.output_len < Params::MIN_OUTPUT_LEN || self.output_len > Output::MAX_LENGTH {
            return Err(PasswordHashError::InvalidOutputLength {
                actual: self.output_len,
                min: Params::MIN_OUTPUT_LEN,
                max: Output::MAX_LENGTH,
            });
        }
        Params::new(
            self.memory_kib,
            self.iterations,
            self.parallelism,
            Some(self.output_len),
        )
        .map_err(|err| PasswordHashError::InvalidParams(err.to_string()))
    }
}

/// Non-secret metadata parsed from a stored PHC password hash.
///
/// Safe to log or inspect without exposing any secret hash material (ARCH-123).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordHashParams {
    pub algorithm: String,
    pub version: Option<u32>,
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
    pub salt_len: usize,
    pub output_len: usize,
}

/// Encoded PHC password hash string whose [`fmt::Debug`] redacts its value (ARCH-123).
#[derive(Clone, PartialEq, Eq)]
pub struct EncodedPasswordHash(String);

impl EncodedPasswordHash {
    /// Validates PHC syntax and wraps `phc`. Does not perform any Argon2 computation.
    pub fn from_phc(phc: impl Into<String>) -> Result<Self, PasswordHashError> {
        let raw = phc.into();
        let parsed = PasswordHash::new(&raw).map_err(|_| PasswordHashError::InvalidStoredHash)?;
        let _ = extract_params(&parsed)?;
        Ok(Self(raw))
    }

    /// Returns the raw PHC string for persistence in storage.
    #[must_use]
    pub fn as_phc(&self) -> &str {
        &self.0
    }

    /// Consumes the wrapper and returns the PHC string for persistence in storage.
    #[must_use]
    pub fn into_phc(self) -> String {
        self.0
    }

    /// Parses and returns non-secret parameters recorded in this PHC hash.
    pub fn params(&self) -> Result<PasswordHashParams, PasswordHashError> {
        inspect_params(&self.0)
    }
}

impl fmt::Debug for EncodedPasswordHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EncodedPasswordHash([REDACTED])")
    }
}

/// Outcome of verifying a password against a stored PHC hash (ACC-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordVerifyOutcome {
    /// Password matched. `needs_upgrade` is `true` when the stored hash should be rehashed
    /// under the current configuration without downgrading any parameter.
    Valid { needs_upgrade: bool },
    /// Password did not match.
    Invalid,
}

/// Hashes `password` with Argon2id (v0x13) and a fresh cryptographically random salt (ARCH-092, ACC-002).
pub fn hash(password: &str, config: &PasswordHashConfig) -> Result<EncodedPasswordHash, PasswordHashError> {
    let params = config.to_argon2_params()?;
    let mut salt = vec![0u8; config.salt_len];
    getrandom::fill(&mut salt).map_err(|_| PasswordHashError::SaltGenerationFailed)?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let encoded = argon2
        .hash_password_with_salt(password.as_bytes(), &salt)
        .map_err(|_| PasswordHashError::HashFailed)?;
    Ok(EncodedPasswordHash(encoded.to_string()))
}

/// Verifies `password` against a stored PHC hash (constant-time digest comparison).
pub fn verify(password: &str, stored: &EncodedPasswordHash) -> Result<bool, PasswordHashError> {
    verify_phc(password, stored.as_phc())
}

/// Verifies `password` against a raw PHC string (constant-time digest comparison).
pub fn verify_phc(password: &str, phc: &str) -> Result<bool, PasswordHashError> {
    let parsed = PasswordHash::new(phc).map_err(|_| PasswordHashError::InvalidStoredHash)?;
    let _ = extract_params(&parsed)?;
    let verifier = Argon2::default();
    match verifier.verify_password(password.as_bytes(), &parsed) {
        Ok(()) => Ok(true),
        Err(argon2::password_hash::Error::PasswordInvalid) => Ok(false),
        Err(_) => Err(PasswordHashError::InvalidStoredHash),
    }
}

/// Returns `true` when `stored` should be rehashed under `config` (ACC-002).
///
/// Reports an upgrade only when the configured parameters differ from the stored ones AND none of
/// the configured parameters (memory, passes, parallelism, output length, salt length) is weaker than
/// the stored hash. Configuring weaker parameters never downgrades an existing stronger hash.
pub fn needs_rehash(
    stored: &EncodedPasswordHash,
    config: &PasswordHashConfig,
) -> Result<bool, PasswordHashError> {
    let params = inspect_params(stored.as_phc())?;
    Ok(params_need_upgrade(&params, config))
}

/// Verifies `password` against a fixed dummy Argon2id hash constructed with `config`'s parameters,
/// so an unknown account incurs the same CPU and memory cost as a known account (ACC-002, SES-003).
pub fn verify_dummy(password: &str, config: &PasswordHashConfig) -> Result<(), PasswordHashError> {
    let params = config.to_argon2_params()?;
    let salt_bytes = vec![0xA5_u8; config.salt_len];
    let output_bytes = vec![0x5A_u8; config.output_len];
    let salt = Salt::new(&salt_bytes).map_err(|_| PasswordHashError::InvalidStoredHash)?;
    let output = Output::new(&output_bytes).map_err(|_| PasswordHashError::InvalidStoredHash)?;
    let params_string = ParamsString::try_from(&params).map_err(|_| PasswordHashError::HashFailed)?;

    let dummy_hash = PasswordHash {
        algorithm: Algorithm::Argon2id.ident(),
        version: Some(u32::from(Version::V0x13)),
        params: params_string,
        salt: Some(salt),
        hash: Some(output),
    };

    let verifier = Argon2::default();
    match verifier.verify_password(password.as_bytes(), &dummy_hash) {
        Ok(()) | Err(argon2::password_hash::Error::PasswordInvalid) => Ok(()),
        Err(_) => Err(PasswordHashError::HashFailed),
    }
}

/// Inspects non-secret parameters of a stored PHC string without revealing hash material.
pub fn inspect_params(phc: &str) -> Result<PasswordHashParams, PasswordHashError> {
    let parsed = PasswordHash::new(phc).map_err(|_| PasswordHashError::InvalidStoredHash)?;
    extract_params(&parsed)
}

/// Returns `true` when `target` is an upgrade over `stored` and is not weaker in any dimension
/// (memory, passes, parallelism, output length, salt length).
#[must_use]
pub fn params_need_upgrade(stored: &PasswordHashParams, target: &PasswordHashConfig) -> bool {
    if target.memory_kib < stored.memory_kib
        || target.iterations < stored.iterations
        || target.parallelism < stored.parallelism
        || target.output_len < stored.output_len
        || target.salt_len < stored.salt_len
    {
        return false;
    }

    stored.algorithm != Algorithm::Argon2id.as_str()
        || stored.version != Some(u32::from(Version::V0x13))
        || target.memory_kib > stored.memory_kib
        || target.iterations > stored.iterations
        || target.parallelism > stored.parallelism
        || target.output_len > stored.output_len
        || target.salt_len > stored.salt_len
}

/// Convenience wrapper binding a [`PasswordHashConfig`] for the server's hashing pool.
#[derive(Debug, Clone, Default)]
pub struct PasswordHasher {
    config: PasswordHashConfig,
}

impl PasswordHasher {
    /// Creates a new password hasher with the given configuration.
    #[must_use]
    pub const fn new(config: PasswordHashConfig) -> Self {
        Self { config }
    }

    /// Returns the active configuration.
    #[must_use]
    pub const fn config(&self) -> PasswordHashConfig {
        self.config
    }

    /// Hashes `password` using this hasher's configuration.
    pub fn hash_password(&self, password: &str) -> Result<EncodedPasswordHash, PasswordHashError> {
        hash(password, &self.config)
    }

    /// Verifies `password` against a PHC string and reports whether the hash should be upgraded.
    pub fn verify_password(
        &self,
        password: &str,
        phc: &str,
    ) -> Result<PasswordVerifyOutcome, PasswordHashError> {
        let parsed = PasswordHash::new(phc).map_err(|_| PasswordHashError::InvalidStoredHash)?;
        let stored_params = extract_params(&parsed)?;
        let verifier = Argon2::default();
        match verifier.verify_password(password.as_bytes(), &parsed) {
            Ok(()) => {
                let needs_upgrade = params_need_upgrade(&stored_params, &self.config);
                Ok(PasswordVerifyOutcome::Valid { needs_upgrade })
            }
            Err(argon2::password_hash::Error::PasswordInvalid) => Ok(PasswordVerifyOutcome::Invalid),
            Err(_) => Err(PasswordHashError::InvalidStoredHash),
        }
    }

    /// Verifies `password` against a fixed dummy hash using this hasher's parameters.
    pub fn verify_dummy(&self, password: &str) -> Result<(), PasswordHashError> {
        verify_dummy(password, &self.config)
    }

    /// Inspects non-secret parameters of a stored PHC string.
    pub fn inspect_params(phc: &str) -> Result<PasswordHashParams, PasswordHashError> {
        inspect_params(phc)
    }

    /// Returns `true` when `stored` should be upgraded under this hasher's configuration.
    #[must_use]
    pub fn params_need_upgrade(&self, stored: &PasswordHashParams) -> bool {
        params_need_upgrade(stored, &self.config)
    }
}

fn extract_params(parsed: &PasswordHash) -> Result<PasswordHashParams, PasswordHashError> {
    let argon_params = Params::try_from(parsed).map_err(|_| PasswordHashError::InvalidStoredHash)?;
    let salt_len = parsed
        .salt
        .as_ref()
        .map(|s| s.as_ref().len())
        .ok_or(PasswordHashError::InvalidStoredHash)?;
    let output_len = parsed
        .hash
        .as_ref()
        .map(|h| h.as_ref().len())
        .ok_or(PasswordHashError::InvalidStoredHash)?;
    Ok(PasswordHashParams {
        algorithm: parsed.algorithm.as_str().to_owned(),
        version: parsed.version,
        memory_kib: argon_params.m_cost(),
        iterations: argon_params.t_cost(),
        parallelism: argon_params.p_cost(),
        salt_len,
        output_len,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// ARCH-092: passwords are hashed with Argon2id, and the memory, passes, parallelism, salt and
    /// output sizes are configuration.
    #[test]
    fn arch_092_passwords_are_hashed_with_argon2id_under_the_configured_parameters() {
        let defaults = PasswordHashConfig::default();
        assert_eq!(
            (defaults.memory_kib, defaults.iterations, defaults.parallelism),
            (64 * 1024, 3, 1)
        );
        defaults.to_argon2_params().unwrap();

        let small = PasswordHashConfig {
            memory_kib: 64,
            iterations: 2,
            parallelism: 1,
            salt_len: 16,
            output_len: 24,
        };
        let stored = hash("correct horse battery", &small).unwrap();
        // The stored form names the algorithm, its version and the configured costs.
        assert!(
            stored.as_phc().starts_with("$argon2id$v=19$m=64,t=2,p=1$"),
            "{}",
            stored.as_phc()
        );
        assert_eq!(
            stored.params().unwrap(),
            PasswordHashParams {
                algorithm: "argon2id".to_owned(),
                version: Some(19),
                memory_kib: 64,
                iterations: 2,
                parallelism: 1,
                salt_len: 16,
                output_len: 24,
            }
        );
        assert!(verify("correct horse battery", &stored).unwrap());
        assert!(!verify("correct horse batterz", &stored).unwrap());
        // The password is not in the stored form, and a fresh salt makes each hash differ.
        assert!(!stored.as_phc().contains("correct"));
        assert_ne!(
            hash("correct horse battery", &small).unwrap().as_phc(),
            stored.as_phc()
        );
        assert!(!needs_rehash(&stored, &small).unwrap());

        // Other configured parameters give another hash of the same kind, and the old one is
        // then due for an upgrade.
        let larger = PasswordHashConfig {
            memory_kib: 128,
            iterations: 3,
            parallelism: 2,
            salt_len: 24,
            output_len: 32,
        };
        let upgraded = hash("correct horse battery", &larger).unwrap();
        let params = upgraded.params().unwrap();
        assert_eq!(params.algorithm, "argon2id");
        assert_eq!(
            (
                params.memory_kib,
                params.iterations,
                params.parallelism,
                params.salt_len,
                params.output_len
            ),
            (128, 3, 2, 24, 32)
        );
        assert!(verify("correct horse battery", &upgraded).unwrap());
        assert!(needs_rehash(&stored, &larger).unwrap());

        // Parameters Argon2 cannot run with are refused, not adjusted.
        for invalid in [
            PasswordHashConfig {
                memory_kib: 4,
                ..small
            },
            PasswordHashConfig {
                iterations: 0,
                ..small
            },
            PasswordHashConfig { salt_len: 2, ..small },
        ] {
            assert!(hash("correct horse battery", &invalid).is_err(), "{invalid:?}");
        }
        // A stored hash of another algorithm does not verify as a password.
        assert!(verify_phc("password", "$pbkdf2-sha256$i=1000$c2FsdHNhbHQ$aGFzaGhhc2g").is_err());
    }
}

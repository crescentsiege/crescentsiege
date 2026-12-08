//! Unicode case folding (CHA-003) and configurable account rules (ACC-001).

use icu_casemap::CaseMapper;
use icu_normalizer::ComposingNormalizer;

use crate::AccountRuleError;

/// Applies NFC normalization and full Unicode case folding (CHA-003, STR-032).
///
/// Used as the canonical uniqueness key for character names (per world) and
/// account names, as well as case-insensitive name confirmation (SES-013).
#[must_use]
pub fn fold_name(name: &str) -> String {
    let normalizer = ComposingNormalizer::new_nfc();
    let nfc = normalizer.normalize(name);
    let folded = CaseMapper::new().fold_string(&nfc);
    normalizer.normalize(&folded).into_owned()
}

/// Compares two names for equality under full Unicode case folding (CHA-003, SES-013).
#[must_use]
pub fn names_match(left: &str, right: &str) -> bool {
    fold_name(left) == fold_name(right)
}

/// Configurable rule for account names (ACC-001).
///
/// Default: 3 to 20 characters from `[A-Za-z0-9_]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountNameRule {
    pub min_chars: usize,
    pub max_chars: usize,
    pub allow_ascii_letters: bool,
    pub allow_ascii_digits: bool,
    /// Extra individual characters permitted in addition to ASCII letters/digits.
    pub extra_allowed: String,
}

impl Default for AccountNameRule {
    fn default() -> Self {
        Self {
            min_chars: 3,
            max_chars: 20,
            allow_ascii_letters: true,
            allow_ascii_digits: true,
            extra_allowed: "_".to_owned(),
        }
    }
}

impl AccountNameRule {
    /// Validates `name` against this rule.
    pub fn validate(&self, name: &str) -> Result<(), AccountRuleError> {
        let len = name.chars().count();
        if len < self.min_chars || len > self.max_chars {
            return Err(AccountRuleError::NameLength {
                actual: len,
                min: self.min_chars,
                max: self.max_chars,
            });
        }
        for ch in name.chars() {
            let ok = (self.allow_ascii_letters && ch.is_ascii_alphabetic())
                || (self.allow_ascii_digits && ch.is_ascii_digit())
                || self.extra_allowed.contains(ch);
            if !ok {
                return Err(AccountRuleError::NameDisallowedChar);
            }
        }
        Ok(())
    }
}

/// Configurable rule for account passwords (ACC-001).
///
/// Default: 8 to 128 UTF-8 bytes, any characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordRule {
    pub min_bytes: usize,
    pub max_bytes: usize,
    pub require_uppercase: bool,
    pub require_lowercase: bool,
    pub require_digit: bool,
    pub require_symbol: bool,
}

impl Default for PasswordRule {
    fn default() -> Self {
        Self {
            min_bytes: 8,
            max_bytes: 128,
            require_uppercase: false,
            require_lowercase: false,
            require_digit: false,
            require_symbol: false,
        }
    }
}

impl PasswordRule {
    /// Validates `password` against this rule. Never includes the password in the error (ARCH-123).
    pub fn validate(&self, password: &str) -> Result<(), AccountRuleError> {
        let byte_len = password.len();
        if byte_len < self.min_bytes || byte_len > self.max_bytes {
            return Err(AccountRuleError::PasswordLength {
                actual: byte_len,
                min: self.min_bytes,
                max: self.max_bytes,
            });
        }
        if self.require_uppercase && !password.chars().any(char::is_uppercase) {
            return Err(AccountRuleError::PasswordMissingClass {
                requirement: "uppercase",
            });
        }
        if self.require_lowercase && !password.chars().any(char::is_lowercase) {
            return Err(AccountRuleError::PasswordMissingClass {
                requirement: "lowercase",
            });
        }
        if self.require_digit && !password.chars().any(|c| c.is_ascii_digit()) {
            return Err(AccountRuleError::PasswordMissingClass { requirement: "digit" });
        }
        if self.require_symbol
            && !password
                .chars()
                .any(|c| !c.is_alphanumeric() && !c.is_whitespace())
        {
            return Err(AccountRuleError::PasswordMissingClass {
                requirement: "symbol",
            });
        }
        Ok(())
    }
}

/// Combined configurable rules for accounts (ACC-001).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccountRules {
    pub name: AccountNameRule,
    pub password: PasswordRule,
}

impl AccountRules {
    pub fn validate_name(&self, name: &str) -> Result<(), AccountRuleError> {
        self.name.validate(name)
    }

    pub fn validate_password(&self, password: &str) -> Result<(), AccountRuleError> {
        self.password.validate(password)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{PasswordHashConfig, SqliteStorage, Storage, StorageConfig, StorageError, password};

    fn cheap_hash() -> crate::EncodedPasswordHash {
        let config = PasswordHashConfig {
            memory_kib: 64,
            iterations: 1,
            ..PasswordHashConfig::default()
        };
        password::hash("synthetic password", &config).unwrap()
    }

    /// ACC-001: account names are 3 to 20 characters from `[A-Za-z0-9_]` and unique ignoring
    /// case; passwords are 8 to 128 bytes of any characters; both rules are configuration, and
    /// the storage applies the configured name rule when it creates an account.
    #[test]
    fn acc_001_name_and_password_rules_are_configurable_and_names_unique_ignoring_case() {
        let rules = AccountRules::default();
        for name in ["abc", "A_9", "Abc_0123456789_XYZ_1"] {
            assert_eq!(rules.validate_name(name), Ok(()), "{name}");
        }
        for (name, actual) in [("ab", 2), ("Abc_0123456789_XYZ_12", 21)] {
            assert_eq!(
                rules.validate_name(name),
                Err(AccountRuleError::NameLength {
                    actual,
                    min: 3,
                    max: 20
                }),
                "{name}"
            );
        }
        for name in ["bad-name", "bad name", "üser", "dot.ted"] {
            assert_eq!(
                rules.validate_name(name),
                Err(AccountRuleError::NameDisallowedChar),
                "{name}"
            );
        }
        // Bytes, not characters, and any character at all.
        for password in ["12345678", "p@ss word! 日本", &"x".repeat(128)] {
            assert_eq!(rules.validate_password(password), Ok(()), "{password}");
        }
        for (password, actual) in [
            ("1234567".to_owned(), 7),
            ("x".repeat(129), 129),
            ("日本語".repeat(15), 135),
        ] {
            assert_eq!(
                rules.validate_password(&password),
                Err(AccountRuleError::PasswordLength {
                    actual,
                    min: 8,
                    max: 128
                })
            );
        }

        // Configured rules replace the defaults.
        let custom = AccountRules {
            name: AccountNameRule {
                min_chars: 5,
                max_chars: 8,
                allow_ascii_letters: true,
                allow_ascii_digits: false,
                extra_allowed: "-".to_owned(),
            },
            password: PasswordRule {
                min_bytes: 4,
                max_bytes: 6,
                ..PasswordRule::default()
            },
        };
        assert_eq!(custom.validate_name("hero-x"), Ok(()));
        assert_eq!(
            custom.validate_name("hero_x"),
            Err(AccountRuleError::NameDisallowedChar)
        );
        assert_eq!(
            custom.validate_name("hero1"),
            Err(AccountRuleError::NameDisallowedChar)
        );
        assert!(matches!(
            custom.validate_name("hero"),
            Err(AccountRuleError::NameLength { .. })
        ));
        assert_eq!(custom.validate_password("1234"), Ok(()));
        assert!(matches!(
            custom.validate_password("1234567"),
            Err(AccountRuleError::PasswordLength {
                actual: 7,
                min: 4,
                max: 6
            })
        ));

        // The storage creates accounts under the configured name rule, and a name is taken
        // whatever its case.
        let storage = SqliteStorage::open_in_memory(
            StorageConfig {
                account_rules: custom,
                ..StorageConfig::default()
            },
            std::sync::Arc::new(crate::SystemClock),
        )
        .unwrap();
        assert_eq!(
            storage.create_account("hero_x", &cheap_hash()),
            Err(StorageError::AccountRule(AccountRuleError::NameDisallowedChar))
        );
        let created = storage.create_account("Hero-X", &cheap_hash()).unwrap();
        for other in ["hero-x", "HERO-X", "hErO-x"] {
            assert_eq!(
                storage.create_account(other, &cheap_hash()),
                Err(StorageError::AccountNameTaken),
                "{other}"
            );
        }
        let found = storage.get_account_by_name("HERO-x").unwrap().unwrap();
        assert_eq!((found.id, found.name.as_str()), (created.id, "Hero-X"));
        assert_eq!(storage.list_accounts().unwrap().len(), 1);
    }
}

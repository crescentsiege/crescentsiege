//! The profile API version (ARCH-043).
//!
//! A profile states, in `profile/profile.toml`, the profile API version it targets as `"major.minor"`. The
//! engine loads a profile when its major version equals [`PROFILE_API`]'s major and its minor is not newer
//! than [`PROFILE_API`]'s minor; it refuses every other profile with a message stating both versions.
//!
//! A package manifest (PKG-031) records the profile API as an integer: that integer is the MAJOR version
//! ([`ApiVersion::check_package_major`]).

use std::fmt;

/// A profile API version, `major.minor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ApiVersion {
    /// Incompatible changes: an entry, file or rule removed, renamed or changed in type or meaning.
    pub major: u32,
    /// Compatible additions: new entries, switches, bindings, engine tables or columns with defaults.
    pub minor: u32,
}

/// The profile API version this engine implements.
pub const PROFILE_API: ApiVersion = ApiVersion { major: 1, minor: 28 };

/// Why a profile's API version is not loadable by this engine.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ApiVersionError {
    /// The text is not `major.minor`.
    #[error("`{0}` is not a profile API version; expected \"major.minor\" such as \"1.0\"")]
    Syntax(String),
    /// Another major version.
    #[error(
        "the profile targets profile API {found}, but this engine implements profile API {engine} and \
         loads only {}.x profiles", engine.major
    )]
    WrongMajor {
        /// The version the profile targets.
        found: ApiVersion,
        /// The engine's version.
        engine: ApiVersion,
    },
    /// The same major version but a newer minor version.
    #[error(
        "the profile targets profile API {found}, which is newer than this engine's profile API {engine}; \
         use an engine that implements {found} or later"
    )]
    NewerMinor {
        /// The version the profile targets.
        found: ApiVersion,
        /// The engine's version.
        engine: ApiVersion,
    },
    /// A package manifest's integer `profile_api` (the major version) is not this engine's major version.
    #[error(
        "the package targets profile API major version {found}, but this engine implements profile API \
         {engine} and loads only {}.x profiles", engine.major
    )]
    WrongPackageMajor {
        /// The package manifest's `profile_api`.
        found: u32,
        /// The engine's version.
        engine: ApiVersion,
    },
}

impl ApiVersion {
    /// Parses `"major.minor"`: two decimal numbers without signs, spaces or leading zeros.
    ///
    /// # Errors
    /// [`ApiVersionError::Syntax`].
    pub fn parse(text: &str) -> Result<ApiVersion, ApiVersionError> {
        let bad = || ApiVersionError::Syntax(text.to_owned());
        let (major, minor) = text.split_once('.').ok_or_else(bad)?;
        let number = |s: &str| -> Option<u32> {
            let canonical =
                !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'));
            if canonical { s.parse().ok() } else { None }
        };
        Ok(ApiVersion {
            major: number(major).ok_or_else(bad)?,
            minor: number(minor).ok_or_else(bad)?,
        })
    }

    /// Checks that an engine implementing `self` loads a profile targeting `profile` (ARCH-043).
    ///
    /// # Errors
    /// [`ApiVersionError::WrongMajor`] or [`ApiVersionError::NewerMinor`].
    pub fn check_profile(self, profile: ApiVersion) -> Result<(), ApiVersionError> {
        if profile.major != self.major {
            return Err(ApiVersionError::WrongMajor {
                found: profile,
                engine: self,
            });
        }
        if profile.minor > self.minor {
            return Err(ApiVersionError::NewerMinor {
                found: profile,
                engine: self,
            });
        }
        Ok(())
    }

    /// Checks a package manifest's integer `profile_api` field, which is the major version (PKG-031).
    ///
    /// # Errors
    /// [`ApiVersionError::WrongPackageMajor`].
    pub fn check_package_major(self, major: u32) -> Result<(), ApiVersionError> {
        if major == self.major {
            Ok(())
        } else {
            Err(ApiVersionError::WrongPackageMajor {
                found: major,
                engine: self,
            })
        }
    }
}

impl fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse() {
        assert_eq!(ApiVersion::parse("1.0"), Ok(ApiVersion { major: 1, minor: 0 }));
        assert_eq!(
            ApiVersion::parse("12.34"),
            Ok(ApiVersion { major: 12, minor: 34 })
        );
        for bad in [
            "", "1", "1.", ".1", "1.0.0", "01.0", "1.00", "+1.0", " 1.0", "1.0 ", "a.b", "-1.0",
        ] {
            assert!(ApiVersion::parse(bad).is_err(), "{bad}");
        }
        assert!(ApiVersion::parse("99999999999.0").is_err());
    }

    #[test]
    fn compatibility() {
        let engine = PROFILE_API;
        assert!(engine.check_profile(ApiVersion { major: 1, minor: 0 }).is_ok());
        assert!(engine.check_profile(ApiVersion { major: 1, minor: 2 }).is_ok());
        assert!(engine.check_profile(ApiVersion { major: 1, minor: 4 }).is_ok());
        assert!(engine.check_profile(ApiVersion { major: 1, minor: 6 }).is_ok());
        assert!(engine.check_profile(PROFILE_API).is_ok());
        assert!(matches!(
            engine.check_profile(ApiVersion {
                minor: engine.minor + 1,
                ..engine
            }),
            Err(ApiVersionError::NewerMinor { .. })
        ));
        assert!(matches!(
            engine.check_profile(ApiVersion { major: 2, minor: 0 }),
            Err(ApiVersionError::WrongMajor { .. })
        ));
        assert!(matches!(
            engine.check_profile(ApiVersion { major: 0, minor: 9 }),
            Err(ApiVersionError::WrongMajor { .. })
        ));
        assert!(engine.check_package_major(1).is_ok());
        let e = engine.check_package_major(2).unwrap_err().to_string();
        assert!(e.contains('2') && e.contains(&engine.to_string()), "{e}");
    }
}

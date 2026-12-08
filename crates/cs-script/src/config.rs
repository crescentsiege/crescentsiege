//! The `[script]` configuration section (ARCH-055, ARCH-060, ARCH-061) of each program that runs rules.

use cs_platform::config::{Config, Key, Kind, Value as ConfigValue};

/// The configuration section.
pub const SECTION: &str = "script";

/// Default instruction budget per call, in Luau interrupts (ARCH-055).
pub const DEFAULT_BUDGET: u64 = 1_000_000;
/// Default memory limit per sandbox, in MiB (ARCH-055).
pub const DEFAULT_MEMORY_MB: u32 = 16;
/// Default number of consecutive failed calls after which a rule is disabled (ARCH-055).
pub const DEFAULT_DISABLE_AFTER: u32 = 10;
/// Default allowance for converting one value out of Luau, in bytes (ARCH-052).
pub const DEFAULT_MAX_RESULT_BYTES: u64 = 1024 * 1024;
/// Default wall-clock limit per call, in milliseconds (ARCH-052).
pub const DEFAULT_TIME_LIMIT_MS: u32 = 50;
/// Default memory one call may leave behind in the sandbox, in bytes (ARCH-052, ARCH-053).
pub const DEFAULT_MAX_RETAINED_BYTES: u64 = 64 * 1024;

/// Largest accepted `budget`.
pub const MAX_BUDGET: u64 = 1_000_000_000_000;
/// Largest accepted `memory_mb`.
pub const MAX_MEMORY_MB: u32 = 4096;
/// Largest accepted `disable_after`.
pub const MAX_DISABLE_AFTER: u32 = 1_000_000;
/// Smallest accepted `max_result_bytes`.
pub const MIN_RESULT_BYTES: u64 = 1024;
/// Largest accepted `max_result_bytes` and `max_retained_bytes`.
pub const MAX_BYTES: u64 = 1 << 30;
/// Largest accepted `time_limit_ms`.
pub const MAX_TIME_LIMIT_MS: u32 = 60_000;

/// Script host limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptConfig {
    /// Instruction budget per call, in Luau interrupts (the interrupt fires on calls, loop back-edges and
    /// pattern-matching steps; some C builtins are charged for their worst-case work too).
    pub budget: u64,
    /// Memory limit of the sandbox, in MiB.
    pub memory_mb: u32,
    /// Consecutive failed calls of one rule after which it is disabled until restart; a success resets the
    /// count.
    pub disable_after: u32,
    /// Allowance for converting one value out of Luau (a result, or the inputs of a nested rule call): each
    /// value costs its in-memory size and each string its length every time it is copied.
    pub max_result_bytes: u64,
    /// Wall-clock limit per call, in milliseconds, checked by a watchdog in the interrupt.
    pub time_limit_ms: u32,
    /// Memory a call may leave behind in the sandbox after a garbage collection, in bytes.
    pub max_retained_bytes: u64,
}

impl Default for ScriptConfig {
    fn default() -> Self {
        ScriptConfig {
            budget: DEFAULT_BUDGET,
            memory_mb: DEFAULT_MEMORY_MB,
            disable_after: DEFAULT_DISABLE_AFTER,
            max_result_bytes: DEFAULT_MAX_RESULT_BYTES,
            time_limit_ms: DEFAULT_TIME_LIMIT_MS,
            max_retained_bytes: DEFAULT_MAX_RETAINED_BYTES,
        }
    }
}

/// A `[script]` value missing from a configuration or of the wrong kind.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("configuration key `{0}` is missing or not an integer in range")]
pub struct ConfigError(pub &'static str);

/// The `[script]` keys, to include in the program's `cs_platform::config::Registry` (ARCH-061).
pub fn config_keys() -> impl IntoIterator<Item = Key> {
    [
        Key::new(
            SECTION,
            "budget",
            Kind::Integer(1..=1_000_000_000_000),
            "1000000",
            "Instruction budget per rule call, in Luau interrupts (calls and loop back-edges).",
        ),
        Key::new(
            SECTION,
            "memory_mb",
            Kind::Integer(1..=4096),
            "16",
            "Memory limit of each rule-script sandbox, in MiB.",
        ),
        Key::new(
            SECTION,
            "disable_after",
            Kind::Integer(1..=1_000_000),
            "10",
            "Consecutive failed calls after which a rule is disabled until restart.",
        ),
        Key::new(
            SECTION,
            "max_result_bytes",
            Kind::Integer(1024..=1_073_741_824),
            "1048576",
            "Bytes one value converted out of a rule script may cost (each value and each copied string).",
        ),
        Key::new(
            SECTION,
            "time_limit_ms",
            Kind::Integer(1..=60_000),
            "50",
            "Wall-clock limit of one rule call in milliseconds (a safety net besides the budget).",
        ),
        Key::new(
            SECTION,
            "max_retained_bytes",
            Kind::Integer(0..=1_073_741_824),
            "65536",
            "Memory one rule call may leave behind in the sandbox after garbage collection, in bytes.",
        ),
    ]
}

impl ScriptConfig {
    /// Reads the `[script]` keys from a loaded configuration whose registry includes [`config_keys`].
    ///
    /// # Errors
    /// The first key that is missing or out of range.
    pub fn from_config<S>(config: &Config<S>) -> Result<Self, ConfigError> {
        fn int<S, T: TryFrom<i64>>(config: &Config<S>, key: &'static str) -> Result<T, ConfigError> {
            let qualified = format!("{SECTION}.{key}");
            match config.get(&qualified).map(cs_platform::config::Entry::value) {
                Some(ConfigValue::Integer(n)) => T::try_from(*n).map_err(|_| ConfigError(key)),
                _ => Err(ConfigError(key)),
            }
        }
        let c = ScriptConfig {
            budget: int(config, "budget")?,
            memory_mb: int(config, "memory_mb")?,
            disable_after: int(config, "disable_after")?,
            max_result_bytes: int(config, "max_result_bytes")?,
            time_limit_ms: int(config, "time_limit_ms")?,
            max_retained_bytes: int(config, "max_retained_bytes")?,
        };
        c.validate()?;
        Ok(c)
    }

    /// Checks the ranges [`config_keys`] declares.
    ///
    /// # Errors
    /// The first key out of range.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !(1..=MAX_BUDGET).contains(&self.budget) {
            return Err(ConfigError("budget"));
        }
        if !(1..=MAX_MEMORY_MB).contains(&self.memory_mb) {
            return Err(ConfigError("memory_mb"));
        }
        if !(1..=MAX_DISABLE_AFTER).contains(&self.disable_after) {
            return Err(ConfigError("disable_after"));
        }
        if !(MIN_RESULT_BYTES..=MAX_BYTES).contains(&self.max_result_bytes) {
            return Err(ConfigError("max_result_bytes"));
        }
        if !(1..=MAX_TIME_LIMIT_MS).contains(&self.time_limit_ms) {
            return Err(ConfigError("time_limit_ms"));
        }
        if self.max_retained_bytes > MAX_BYTES {
            return Err(ConfigError("max_retained_bytes"));
        }
        Ok(())
    }

    /// The memory limit in bytes.
    #[must_use]
    pub fn memory_bytes(&self) -> usize {
        usize::try_from(u64::from(self.memory_mb) * 1024 * 1024).unwrap_or(usize::MAX)
    }

    /// The conversion allowance in bytes.
    #[must_use]
    pub fn result_bytes(&self) -> usize {
        usize::try_from(self.max_result_bytes).unwrap_or(usize::MAX)
    }

    /// The retained-memory limit in bytes.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        usize::try_from(self.max_retained_bytes).unwrap_or(usize::MAX)
    }

    /// The time limit in nanoseconds.
    #[must_use]
    pub fn time_limit_ns(&self) -> u64 {
        u64::from(self.time_limit_ms) * 1_000_000
    }
}

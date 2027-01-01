//! The rule-script host and its sandbox (02-architecture §5.2, ARCH-050 to ARCH-055).
//!
//! Profiles override game rules (damage, hit chance, regeneration, experience and so on) with Luau scripts
//! under `profile/rules/`. This crate runs them:
//!
//! - **Sandbox** (ARCH-050): one Luau state per [`ScriptHost`], in Luau's sandbox mode, with only the
//!   `string`, `table`, `math`, `utf8`, `bit32`, `buffer` and `vector` libraries. Module and code loading,
//!   environment access, the garbage collector, error catching, `os`, `io`, `debug` and `coroutine` are
//!   removed ([`REMOVED_GLOBALS`]), as are `math.random` and `math.randomseed`. Binary chunks are refused.
//!   `print` logs at debug level. The engine API is `tables.<name>` and `rules.<name>`.
//! - **Signatures** (ARCH-051, ARCH-054): [`RuleSignature`] is plain data supplied by the rule registry,
//!   so the host does not know which rules exist. Each has typed inputs and outputs ([`ValueType`]), a
//!   client-side flag, and a [`DefaultRule`] in Rust.
//! - **Binding** (ARCH-055): [`ScriptHost::load`] runs each chunk once; it returns a table of rule name →
//!   function. Unknown and duplicate names fail the load naming file and rule; rules no chunk defines use
//!   their default.
//! - **Calls** (ARCH-051, ARCH-052): [`ScriptHost::call`] converts inputs (views and rows are read-only
//!   userdata, lists, records and flags frozen tables; an integer beyond ±2^53 fails the call when it is an
//!   input itself and is left out, reading `nil`, inside a row, view or record, Q-1626), runs the rule within
//!   the instruction budget (Luau interrupts, which fire on calls, loop back-edges and pattern-matching
//!   steps), the wall-clock time limit and the memory limit, and validates the result. Converting a result out of Luau is bounded by
//!   [`ScriptConfig::max_result_bytes`] (every value, and every string each time it is copied); a call
//!   that leaves more than [`ScriptConfig::max_retained_bytes`] behind fails too. Any failure is logged and
//!   the default's result returned; a rule failing [`ScriptConfig::disable_after`] times in a row is
//!   disabled until restart, with an alert in the log, and its function is dropped and collected.
//! - **Nested rules** (ARCH-055): `rules.<name>(…)` calls another rule within the same call's limits. The
//!   callee's inputs are converted and frozen exactly like a direct call's. Calls may nest
//!   [`MAX_RULE_DEPTH`] deep; a rule recursing deeper (for example `rules.a` calling itself without end)
//!   fails the whole call cleanly with [`Failure::Depth`] long before the native stack is at risk.
//! - **Randomness** (ARCH-053): [`Rng`], a seeded deterministic generator passed in as the `rng` input.
//! - **Tables** (TBL-040): rules read tables through [`TableSource`]; [`CompiledTables`] adapts the
//!   compiled tables a profile loads. A table's key has the parts its compiled table declares (one, or 2
//!   to 4 for a compound key, TBL-005): `:get(k1, …)` takes exactly that many, in key-part order, and any
//!   other count fails the call; `:find(k1, …)` takes 1 to that many leading parts. Rows expose every key
//!   part as an ordinary column. A key Luau cannot hold exactly (an integer beyond ±2^53, such as a large
//!   `u64`) fails the call instead of finding nothing.
//! - **Profile binding** ([`profile`], ARCH-051 to ARCH-055, WLD-111): the profile's rule registry
//!   (`cs_profile::rules`) mapped to signatures with their output ranges and client-side flags, every
//!   registry default implemented from its data, and [`profile::RuleLoader`], which reports a release's
//!   chunk exports to `cs_profile::Profile::load_with_rule_exports` and loads the chunks for a [`Side`] with
//!   `tables.<name>` wired to the profile's effective tables.
//! - **Configuration** (ARCH-055, ARCH-060): the `[script]` keys `budget`, `memory_mb`, `disable_after`,
//!   `max_result_bytes`, `time_limit_ms` and `max_retained_bytes` ([`config_keys`], [`ScriptConfig`]).
//!
//! # Determinism and its limits (ARCH-053)
//!
//! A rule's result depends only on its inputs: no clock, no `math.random`, and after load every table
//! reachable from the globals and from the tables the chunks returned is frozen, so rules cannot share
//! state through them. Two things fall outside that:
//!
//! - **Upvalues.** A local declared at chunk level and captured by a rule function is an upvalue. Luau
//!   offers no safe API to reach upvalues, so they cannot be frozen: a rule can keep a counter or a cache
//!   in one and see it on the next call. Scalar upvalues are unbounded state; table upvalues are bounded by
//!   the retained-memory check, which fails a call that grows them by more than `max_retained_bytes`.
//!   Profile review must reject chunk-level mutable locals.
//! - **The time limit.** Every other failure (budget, memory, result size, retained memory, nesting) is a
//!   pure function of the script and its inputs. The wall-clock watchdog (`time_limit_ms`) is a safety net
//!   for work Luau's C builtins do without interrupts; whether a call near the limit fails depends on the
//!   host. A call that succeeds still returns the deterministic result.
//!
//! ```
//! use cs_script::{DefaultRule, HostOptions, RuleSignature, ScriptHost, Value, ValueType};
//!
//! let damage = RuleSignature::new(
//!     "damage",
//!     &[("attack", ValueType::int()), ("armour", ValueType::int())],
//!     ValueType::int_range(0, 10_000),
//!     DefaultRule::new(|i| Value::Int((i[0].as_int().unwrap_or(0) - i[1].as_int().unwrap_or(0)).max(0))),
//! );
//! let chunk = ("profile/rules/combat.luau", "return { damage = function(a, d) return math.max(1, a - d // 2) end }");
//! let mut host = ScriptHost::load(&[chunk], vec![damage], HostOptions::default()).unwrap();
//! assert_eq!(host.call("damage", &[Value::Int(10), Value::Int(4)]).unwrap(), Value::Int(8));
//! ```

mod config;
mod convert;
mod error;
mod host;
pub mod profile;
mod rng;
mod signature;
mod tables;
mod value;

pub use config::{
    ConfigError, DEFAULT_BUDGET, DEFAULT_DISABLE_AFTER, DEFAULT_MAX_RESULT_BYTES, DEFAULT_MAX_RETAINED_BYTES,
    DEFAULT_MEMORY_MB, DEFAULT_TIME_LIMIT_MS, MAX_BUDGET, MAX_BYTES, MAX_DISABLE_AFTER, MAX_MEMORY_MB,
    MAX_TIME_LIMIT_MS, MIN_RESULT_BYTES, SECTION, ScriptConfig, config_keys,
};
pub use error::{CallError, LoadError, LoadProblem};
pub use host::{
    Failure, HostOptions, MAX_RULE_DEPTH, PRINT_LIMIT, REMOVED_GLOBALS, REMOVED_MATH, ScriptHost,
};
pub use rng::{RNG_TRACE, Rng};
pub use signature::{DefaultRule, RuleSignature, Side, is_valid_rule_name};
pub use tables::{CompiledTable, CompiledTables, NoTables, ScriptTable, TableSource};
pub use value::{
    DEFAULT_MAX_LIST_ITEMS, DEFAULT_MAX_STRING_LEN, Field, MAX_SAFE_INTEGER, RowValue, Value, ValueType,
    View, check,
};

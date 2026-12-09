//! The script host (ARCH-050 to ARCH-055): one Luau sandbox holding a profile's rule scripts.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use mlua::chunk::ChunkMode;
use mlua::{
    Error as LuaError, Function, Lua, LuaOptions, MultiValue, Result as LuaResult, StdLib, Table,
    Value as LuaValue, Variadic, VmState,
};

use crate::config::ScriptConfig;
use crate::convert::{
    Allowance, NEXT_KEY, TableUd, from_lua, luau_type, number_to_real, prime_userdata, result_from_lua,
    to_lua,
};
use crate::error::{CallError, LoadError, LoadProblem};
use crate::signature::{RuleSignature, Side, validate_all};
use crate::tables::{NoTables, TableSource};
use crate::value::{Value, check, is_left_out};

/// Globals removed from the sandbox (ARCH-050): module loading and code loading, environment access, the
/// garbage collector, error catching (a caught budget or memory error must still fail the call), and every
/// library that reaches the file system, the network, the OS, the clock or the debugger. Luau has no `io` or
/// `package` libraries; they are listed so that a future Luau cannot bring them back unnoticed.
pub const REMOVED_GLOBALS: &[&str] = &[
    "require",
    "load",
    "loadstring",
    "loadfile",
    "dofile",
    "module",
    "package",
    "getfenv",
    "setfenv",
    "collectgarbage",
    "gcinfo",
    "newproxy",
    "pcall",
    "xpcall",
    "io",
    "os",
    "debug",
    "coroutine",
];

/// `math` functions removed so that rules draw randomness only from the `rng` input (ARCH-053).
pub const REMOVED_MATH: &[&str] = &["random", "randomseed"];

/// How deep `rules.<name>(…)` calls may nest within one call, counting the outermost nested call as 1. A
/// rule that calls itself (directly or through others) more deeply fails the whole call cleanly, well
/// before Luau's C-stack limit.
pub const MAX_RULE_DEPTH: u32 = 32;

/// `print` output is cut to this many bytes.
pub const PRINT_LIMIT: usize = 512;

/// The registry key of the host's rule-name → function table, which `rules.<name>(…)` reads on each call.
///
/// The callbacks fetch the table from the registry instead of each holding a handle on it: an mlua handle
/// that is cloned shares a separately allocated reference count, which a long-lived clone inside a Lua
/// callback would keep allocated for the life of the host, out of sight of leak checkers.
const FUNCTIONS_KEY: &str = "cs_script.functions";

/// The watchdog reads the clock once every this many interrupts.
const TIME_CHECK_EVERY: u64 = 64;

/// Worst-case byte comparisons of a plain `string.find` or a multi-byte `string.split` charged as one
/// interrupt. Luau runs these searches in C (O(#s × #p)) without firing interrupts.
const WORK_BYTES_PER_INTERRUPT: u64 = 64;

/// Elements `table.move` copies per interrupt charged. Luau copies them in C without firing interrupts.
const MOVE_ELEMENTS_PER_INTERRUPT: u64 = 4;

/// The libraries the sandbox opens. `print` is replaced by a function that logs at debug level.
fn libraries() -> StdLib {
    StdLib::TABLE
        | StdLib::STRING
        | StdLib::UTF8
        | StdLib::MATH
        | StdLib::BIT
        | StdLib::BUFFER
        | StdLib::VECTOR
}

/// How a host is set up besides its chunks and signatures.
#[derive(Debug, Clone)]
pub struct HostOptions {
    /// The `[script]` limits.
    pub config: ScriptConfig,
    /// Which program runs the rules (ARCH-054).
    pub side: Side,
    /// The tables rules read as `tables.<name>`.
    pub tables: Arc<dyn TableSource>,
}

impl Default for HostOptions {
    fn default() -> Self {
        HostOptions {
            config: ScriptConfig::default(),
            side: Side::Server,
            tables: Arc::new(NoTables),
        }
    }
}

impl HostOptions {
    /// Sets the limits.
    #[must_use]
    pub fn with_config(mut self, config: ScriptConfig) -> Self {
        self.config = config;
        self
    }

    /// Sets the side.
    #[must_use]
    pub fn with_side(mut self, side: Side) -> Self {
        self.side = side;
        self
    }

    /// Sets the tables.
    #[must_use]
    pub fn with_tables(mut self, tables: Arc<dyn TableSource>) -> Self {
        self.tables = tables;
        self
    }
}

/// Why a script call failed (ARCH-052). The call falls back to the default rule.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Failure {
    /// The script raised an error.
    Error(String),
    /// The call used more than its instruction budget.
    Budget,
    /// The call ran longer than `time_limit_ms` (wall clock; depends on the host, unlike every other
    /// failure).
    Time,
    /// The sandbox ran out of its memory limit.
    Memory,
    /// The call left more than `max_retained_bytes` behind in the sandbox.
    Retained(usize),
    /// `rules.<name>(…)` calls nested deeper than [`MAX_RULE_DEPTH`].
    Depth,
    /// The script returned a value of the wrong type, out of range, or over `max_result_bytes`.
    Invalid(String),
}

impl Failure {
    /// Whether the failure is a limit of the whole call, which a nested rule call passes on to its caller
    /// instead of falling back to its own default.
    fn is_call_limit(&self) -> bool {
        matches!(
            self,
            Failure::Budget | Failure::Time | Failure::Memory | Failure::Depth
        )
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Error(m) => write!(f, "error: {m}"),
            Failure::Budget => f.write_str("instruction budget exceeded"),
            Failure::Time => f.write_str("time limit exceeded"),
            Failure::Memory => f.write_str("memory limit exceeded"),
            Failure::Retained(n) => write!(f, "the call retained {n} bytes, more than max_retained_bytes"),
            Failure::Depth => write!(f, "rule calls nested deeper than {MAX_RULE_DEPTH}"),
            Failure::Invalid(m) => write!(f, "invalid result: {m}"),
        }
    }
}

struct RuleState {
    sig: RuleSignature,
    failures: AtomicU32,
    warned_invalid_distance: AtomicBool,
    disabled: AtomicBool,
}

impl RuleState {
    fn result(&self, mut ret: MultiValue, max_bytes: usize) -> Result<Value, String> {
        if self.sig.name != "attack_distance" || ret.len() > 1 {
            return result_from_lua(&self.sig.outputs, ret, max_bytes);
        }
        let number = number_to_real(&ret.pop_front().unwrap_or(LuaValue::Nil)).unwrap_or(f64::NAN);
        if number.is_nan() {
            if !self.warned_invalid_distance.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    rule = "attack_distance",
                    "expected a numeric distance; using the default rule"
                );
            }
            return Ok(Value::Nil);
        }
        Ok(Value::Real(number.clamp(0.0, 100.0)))
    }
}

/// State shared by the host and the callbacks inside the Luau state.
struct Shared {
    rules: Vec<RuleState>,
    index: HashMap<String, usize>,
    side: Side,
    config: ScriptConfig,
    /// Interrupts used by the current call.
    used: AtomicU64,
    /// Set when the current call ran over its budget.
    exhausted: AtomicBool,
    /// Reference point of [`Shared::start_ns`].
    epoch: Instant,
    /// When the current call started, in nanoseconds after `epoch`.
    start_ns: AtomicU64,
    /// Set when the current call ran over its time limit.
    timed_out: AtomicBool,
    /// Current nesting of `rules.<name>(…)` calls.
    depth: AtomicU32,
    /// Set when the current call nested too deeply.
    too_deep: AtomicBool,
}

/// The error's message on one line: the innermost cause, without the stack traceback.
fn error_message(e: &LuaError) -> String {
    match e {
        LuaError::CallbackError { cause, .. }
        | LuaError::WithContext { cause, .. }
        | LuaError::BadArgument { cause, .. } => error_message(cause),
        LuaError::RuntimeError(m) | LuaError::MemoryError(m) => one_line(m),
        LuaError::SyntaxError { message, .. } => one_line(message),
        other => one_line(&other.to_string()),
    }
}

fn one_line(m: &str) -> String {
    let m = m.split("\nstack traceback:").next().unwrap_or(m);
    m.trim().replace(['\n', '\r'], " ")
}

fn is_memory(e: &LuaError) -> bool {
    match e {
        LuaError::MemoryError(_) => true,
        LuaError::CallbackError { cause, .. }
        | LuaError::WithContext { cause, .. }
        | LuaError::BadArgument { cause, .. } => is_memory(cause),
        _ => false,
    }
}

/// Decrements the nesting depth when a nested rule call returns, however it returns.
struct DepthGuard<'a>(&'a AtomicU32);

impl Drop for DepthGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Shared {
    fn rule(&self, name: &str) -> Option<(usize, &RuleState)> {
        let i = *self.index.get(name)?;
        self.rules.get(i).map(|r| (i, r))
    }

    fn now_ns(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    fn begin(&self) {
        self.used.store(0, Ordering::Relaxed);
        self.exhausted.store(false, Ordering::Relaxed);
        self.timed_out.store(false, Ordering::Relaxed);
        self.depth.store(0, Ordering::Relaxed);
        self.too_deep.store(false, Ordering::Relaxed);
        self.start_ns.store(self.now_ns(), Ordering::Relaxed);
    }

    /// The watchdog: fails the call once it has run longer than `time_limit_ms`.
    fn check_time(&self) -> LuaResult<()> {
        let elapsed = self
            .now_ns()
            .saturating_sub(self.start_ns.load(Ordering::Relaxed));
        if elapsed > self.config.time_limit_ns() {
            self.timed_out.store(true, Ordering::Relaxed);
            return Err(LuaError::runtime("time limit exceeded"));
        }
        Ok(())
    }

    /// Charges `n` interrupts to the call's budget (the interrupt itself charges 1).
    fn charge(&self, n: u64) -> LuaResult<()> {
        let n = n.min(self.config.budget.saturating_add(1));
        let used = self.used.fetch_add(n, Ordering::Relaxed).saturating_add(n);
        if used > self.config.budget {
            self.exhausted.store(true, Ordering::Relaxed);
            return Err(LuaError::runtime("instruction budget exceeded"));
        }
        Ok(())
    }

    /// Charges worst-case work a C builtin does without interrupts, then checks the clock.
    fn charge_work(&self, units: u64, per_interrupt: u64) -> LuaResult<()> {
        self.charge(units / per_interrupt)?;
        self.check_time()
    }

    fn classify(&self, e: &LuaError) -> Failure {
        if self.exhausted.load(Ordering::Relaxed) {
            Failure::Budget
        } else if self.timed_out.load(Ordering::Relaxed) {
            Failure::Time
        } else if self.too_deep.load(Ordering::Relaxed) {
            Failure::Depth
        } else if is_memory(e) {
            Failure::Memory
        } else {
            Failure::Error(error_message(e))
        }
    }

    fn succeeded(&self, rule: &RuleState) {
        rule.failures.store(0, Ordering::Relaxed);
    }

    /// Logs a failed call and disables the rule after `disable_after` consecutive failures (ARCH-052).
    /// Returns whether this failure disabled it.
    fn failed(&self, rule: &RuleState, failure: &Failure) -> bool {
        let n = rule.failures.fetch_add(1, Ordering::Relaxed).saturating_add(1);
        let name = rule.sig.name.as_str();
        tracing::warn!(
            rule = name,
            consecutive_failures = n,
            "rule script failed ({failure}); using the default rule"
        );
        if n >= self.config.disable_after && !rule.disabled.swap(true, Ordering::Relaxed) {
            tracing::error!(
                rule = name,
                consecutive_failures = n,
                "ALERT: rule script `{name}` disabled until restart after {n} consecutive failed calls; \
                 the default rule is used"
            );
            return true;
        }
        false
    }
}

/// Drops a disabled rule's function and collects the garbage it held (its upvalues included).
fn unload(lua: &Lua, functions: &Table, name: &str) {
    if let Err(e) = functions.raw_set(name, LuaValue::Nil) {
        tracing::debug!("dropping disabled rule `{name}` failed: {e}");
    }
    if let Err(e) = lua.gc_collect() {
        tracing::debug!("garbage collection after disabling `{name}` failed: {e}");
    }
}

/// Freezes every table reachable from `roots` through keys, values and metatables (ARCH-053). Tables held
/// only in function upvalues are out of reach: Luau offers no safe way to enumerate upvalues.
fn deep_freeze(roots: Vec<LuaValue>) -> LuaResult<()> {
    let mut seen: HashSet<usize> = HashSet::new();
    let mut stack = roots;
    while let Some(v) = stack.pop() {
        let LuaValue::Table(t) = v else { continue };
        if !seen.insert(t.to_pointer() as usize) {
            continue;
        }
        if let Some(mt) = t.metatable() {
            stack.push(LuaValue::Table(mt));
        }
        for pair in t.pairs::<LuaValue, LuaValue>() {
            let (k, v) = pair?;
            stack.push(k);
            stack.push(v);
        }
        t.set_readonly(true);
    }
    Ok(())
}

/// A loaded set of rule scripts in one sandbox (ARCH-050 to ARCH-055).
///
/// [`load`](Self::load) runs each chunk once and binds the functions it returns to the signatures;
/// [`call`](Self::call) runs a rule within the instruction budget, time limit and memory limit and falls back
/// to the rule's default when the script fails.
pub struct ScriptHost {
    lua: Lua,
    functions: Table,
    shared: Arc<Shared>,
}

impl fmt::Debug for ScriptHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScriptHost")
            .field("rules", &self.shared.rules.len())
            .field("side", &self.shared.side)
            .field("config", &self.shared.config)
            .finish_non_exhaustive()
    }
}

fn setup_err(e: &LuaError) -> LoadError {
    LoadError {
        problems: vec![LoadProblem::Setup(e.to_string())],
    }
}

/// `print`'s line: the arguments separated by tabs, cut to [`PRINT_LIMIT`] bytes without copying more of a
/// long string than fits.
fn print_line(args: &[LuaValue]) -> String {
    let mut out = String::new();
    let mut cut = false;
    for (i, v) in args.iter().enumerate() {
        if out.len() >= PRINT_LIMIT {
            cut = true;
            break;
        }
        if i > 0 {
            out.push('\t');
        }
        let room = PRINT_LIMIT.saturating_sub(out.len());
        match v {
            LuaValue::String(s) => {
                let bytes = s.as_bytes();
                let take = bytes.len().min(room);
                cut |= take < bytes.len();
                out.push_str(&String::from_utf8_lossy(bytes.get(..take).unwrap_or_default()));
            }
            LuaValue::Nil => out.push_str("nil"),
            LuaValue::Boolean(b) => out.push_str(if *b { "true" } else { "false" }),
            LuaValue::Integer(n) => out.push_str(&n.to_string()),
            LuaValue::Number(n) => out.push_str(&n.to_string()),
            other => out.push_str(luau_type(other)),
        }
    }
    if out.len() > PRINT_LIMIT {
        cut = true;
        let mut n = PRINT_LIMIT;
        while !out.is_char_boundary(n) {
            n -= 1;
        }
        out.truncate(n);
    }
    if cut {
        out.push_str(" […]");
    }
    out
}

/// Whether a `string.find` pattern takes Luau's plain-search path (no magic characters).
fn no_specials(p: &[u8]) -> bool {
    !p.iter().any(|b| b"^$*+?.([%-".contains(b))
}

fn number(v: Option<&LuaValue>) -> Option<f64> {
    match v {
        #[allow(clippy::cast_precision_loss)]
        Some(LuaValue::Integer(i)) => Some(*i as f64),
        Some(LuaValue::Number(f)) => Some(*f),
        _ => None,
    }
}

fn str_len(v: Option<&LuaValue>) -> Option<u64> {
    match v {
        Some(LuaValue::String(s)) => u64::try_from(s.as_bytes().len()).ok(),
        _ => None,
    }
}

/// Replaces `lib.name` with a function that runs `guard` on the arguments, then the original.
fn wrap(
    lua: &Lua,
    lib: &Table,
    name: &str,
    guard: impl Fn(&Lua, &MultiValue) -> LuaResult<()> + Send + 'static,
) -> LuaResult<()> {
    let original: Function = lib.raw_get(name)?;
    lib.raw_set(
        name,
        lua.create_function(move |lua, args: MultiValue| {
            guard(lua, &args)?;
            original.call::<MultiValue>(args)
        })?,
    )
}

impl ScriptHost {
    /// Creates the sandbox and runs each chunk `(path, source)` once (ARCH-055). Each chunk returns a table
    /// of rule name → function; a name no signature has, or one that two chunks return, fails the load
    /// naming the file and the rule. A rule no chunk returns uses its default. On [`Side::Client`], entries
    /// for rules that are not client-side are ignored. Afterwards every table reachable from the globals and
    /// from the chunks' returned tables is frozen (ARCH-053).
    ///
    /// # Errors
    /// Every problem found: invalid signatures, chunks that fail to compile or run (including over budget,
    /// time or memory), and the binding errors above.
    pub fn load<P: AsRef<str>, S: AsRef<str>>(
        chunks: &[(P, S)],
        signatures: Vec<RuleSignature>,
        options: HostOptions,
    ) -> Result<ScriptHost, LoadError> {
        let host = Self::create(signatures, options)?;
        let (mut problems, returned) = host.run_chunks(chunks);
        // Chunks may not leave state behind for rules to share: everything reachable from the environment and
        // from the returned tables is frozen after load.
        let mut roots: Vec<LuaValue> = returned.into_iter().map(LuaValue::Table).collect();
        roots.push(LuaValue::Table(host.lua.globals()));
        if let Err(e) = deep_freeze(roots) {
            problems.push(LoadProblem::Setup(format!(
                "freezing the environment failed: {e}"
            )));
        }
        if let Err(e) = prime_userdata(&host.lua) {
            problems.push(LoadProblem::Setup(e.to_string()));
        }
        if let Err(e) = host.lua.gc_collect() {
            tracing::debug!("garbage collection after load failed: {e}");
        }
        if problems.is_empty() {
            Ok(host)
        } else {
            Err(LoadError { problems })
        }
    }

    /// Checks the limits and signatures and creates the sandbox, without running any chunk.
    fn create(signatures: Vec<RuleSignature>, options: HostOptions) -> Result<ScriptHost, LoadError> {
        if let Err(e) = options.config.validate() {
            return Err(LoadError {
                problems: vec![LoadProblem::Setup(e.to_string())],
            });
        }
        let bad = validate_all(&signatures);
        if !bad.is_empty() {
            return Err(LoadError {
                problems: bad
                    .into_iter()
                    .map(|(rule, message)| LoadProblem::Signature { rule, message })
                    .collect(),
            });
        }
        let index = signatures
            .iter()
            .enumerate()
            .map(|(i, s)| (s.name.clone(), i))
            .collect();
        let shared = Arc::new(Shared {
            rules: signatures
                .into_iter()
                .map(|sig| RuleState {
                    sig,
                    failures: AtomicU32::new(0),
                    warned_invalid_distance: AtomicBool::new(false),
                    disabled: AtomicBool::new(false),
                })
                .collect(),
            index,
            side: options.side,
            config: options.config,
            used: AtomicU64::new(0),
            exhausted: AtomicBool::new(false),
            epoch: Instant::now(),
            start_ns: AtomicU64::new(0),
            timed_out: AtomicBool::new(false),
            depth: AtomicU32::new(0),
            too_deep: AtomicBool::new(false),
        });

        let lua = Lua::new_with(libraries(), LuaOptions::new()).map_err(|e| setup_err(&e))?;
        let functions = lua.create_table().map_err(|e| setup_err(&e))?;
        Self::prepare(&lua, &shared, &functions, options.tables.as_ref()).map_err(|e| setup_err(&e))?;

        Ok(ScriptHost {
            lua,
            functions,
            shared,
        })
    }

    /// Strips the globals, installs `print`, `tables` and `rules`, guards the C builtins that do unbounded
    /// work without interrupts, installs the interrupt (budget and watchdog) and the memory limit, and
    /// enables Luau's sandbox mode.
    fn prepare(
        lua: &Lua,
        shared: &Arc<Shared>,
        functions: &Table,
        tables: &dyn TableSource,
    ) -> LuaResult<()> {
        let globals = lua.globals();
        // The real `next`, captured before any script runs.
        lua.set_named_registry_value(NEXT_KEY, globals.raw_get::<Function>("next")?)?;
        for name in REMOVED_GLOBALS {
            globals.raw_set(*name, LuaValue::Nil)?;
        }
        let math: Table = globals.raw_get("math")?;
        for name in REMOVED_MATH {
            math.raw_set(*name, LuaValue::Nil)?;
        }
        globals.raw_set(
            "print",
            lua.create_function(|_, args: Variadic<LuaValue>| {
                tracing::debug!(target: "cs_script::print", "{}", print_line(&args));
                Ok(())
            })?,
        )?;
        Self::guard_builtins(lua, shared)?;

        let t = lua.create_table()?;
        for name in tables.names() {
            if let Some(table) = tables.table(&name) {
                let ud = lua.create_userdata(TableUd {
                    name: Arc::from(name.as_str()),
                    table,
                })?;
                t.raw_set(name, ud)?;
            }
        }
        t.set_readonly(true);
        globals.raw_set("tables", t)?;

        lua.set_named_registry_value(FUNCTIONS_KEY, functions)?;
        let rules = lua.create_table()?;
        for (i, r) in shared.rules.iter().enumerate() {
            if shared.side.runs(&r.sig) {
                rules.raw_set(
                    r.sig.name.as_str(),
                    Self::nested_rule(lua, Arc::clone(shared), i)?,
                )?;
            }
        }
        rules.set_readonly(true);
        globals.raw_set("rules", rules)?;

        let counter = Arc::clone(shared);
        lua.set_interrupt(move |_| {
            let used = counter.used.fetch_add(1, Ordering::Relaxed).saturating_add(1);
            if used > counter.config.budget {
                counter.exhausted.store(true, Ordering::Relaxed);
                return Err(LuaError::runtime("instruction budget exceeded"));
            }
            if used.is_multiple_of(TIME_CHECK_EVERY) {
                counter.check_time()?;
            }
            Ok(VmState::Continue)
        });
        lua.set_memory_limit(shared.config.memory_bytes())?;
        lua.sandbox(true)
    }

    /// Guards the C builtins that can do unbounded work without firing interrupts:
    ///
    /// - plain `string.find` and multi-byte `string.split` search in O(#s × #p); the worst case is charged to
    ///   the budget before the search;
    /// - `table.move` copies its range in C; the range is charged to the budget;
    /// - `string.rep` is refused before allocating when its result cannot fit in the memory limit.
    ///
    /// `table.create` and `buffer.create` allocate their whole size first, so the memory limit refuses
    /// oversized ones before any work; `table.sort` is O(n log n) in Luau (it falls back to heap sort). Every
    /// other builtin is linear in memory the limit bounds, and the watchdog catches loops of them.
    fn guard_builtins(lua: &Lua, shared: &Arc<Shared>) -> LuaResult<()> {
        let globals = lua.globals();
        let string: Table = globals.raw_get("string")?;
        let table: Table = globals.raw_get("table")?;

        let s = Arc::clone(shared);
        wrap(lua, &string, "find", move |_, args| {
            if let (Some(hay), Some(LuaValue::String(p))) = (str_len(args.front()), args.get(1)) {
                let plain =
                    matches!(args.get(3), Some(v) if !matches!(v, LuaValue::Nil | LuaValue::Boolean(false)));
                let p = p.as_bytes();
                if plain || no_specials(&p) {
                    let needle = u64::try_from(p.len()).unwrap_or(u64::MAX);
                    s.charge_work(hay.saturating_mul(needle), WORK_BYTES_PER_INTERRUPT)?;
                }
            }
            Ok(())
        })?;

        let s = Arc::clone(shared);
        wrap(lua, &string, "split", move |_, args| {
            if let (Some(hay), Some(sep)) = (str_len(args.front()), str_len(args.get(1)))
                && sep > 1
            {
                s.charge_work(hay.saturating_mul(sep), WORK_BYTES_PER_INTERRUPT)?;
            }
            Ok(())
        })?;

        let s = Arc::clone(shared);
        wrap(lua, &table, "move", move |_, args| {
            if let (Some(f), Some(e)) = (number(args.get(1)), number(args.get(2)))
                && e >= f
            {
                // Saturating float-to-int conversion: a huge range charges the whole budget.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let n = (e - f + 1.0) as u64;
                s.charge_work(n, MOVE_ELEMENTS_PER_INTERRUPT)?;
            }
            Ok(())
        })?;

        let s = Arc::clone(shared);
        wrap(lua, &string, "rep", move |lua, args| {
            if let (Some(len), Some(n)) = (str_len(args.front()), number(args.get(1)))
                && n >= 1.0
                && n <= f64::from(i32::MAX)
            {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let need = len.saturating_mul(n as u64);
                let room = s.config.memory_bytes().saturating_sub(lua.used_memory());
                if need > u64::try_from(room).unwrap_or(u64::MAX) {
                    return Err(LuaError::MemoryError(format!(
                        "string.rep would need {need} bytes; the sandbox has {room} left"
                    )));
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    /// `rules.<name>(…)` (ARCH-055, WLD-110): a rule calling another within the same call's budget. The
    /// callee receives its inputs converted and frozen like a direct call's (ARCH-051), not the caller's Luau
    /// values. A failure of the inner script falls back to its default like a direct call, except a limit of
    /// the whole call (budget, time, memory, nesting deeper than [`MAX_RULE_DEPTH`]), which fails the outer
    /// call too.
    ///
    /// The callback reads the rule table from the registry ([`FUNCTIONS_KEY`]) on each call rather than
    /// holding a handle on it.
    fn nested_rule(lua: &Lua, shared: Arc<Shared>, index: usize) -> LuaResult<Function> {
        lua.create_function(move |lua, args: MultiValue| {
            let Some(rule) = shared.rules.get(index) else {
                return Err(LuaError::runtime("unknown rule"));
            };
            let sig = &rule.sig;
            let depth = shared.depth.fetch_add(1, Ordering::Relaxed).saturating_add(1);
            let _guard = DepthGuard(&shared.depth);
            if depth > MAX_RULE_DEPTH {
                shared.too_deep.store(true, Ordering::Relaxed);
                return Err(LuaError::runtime(format!(
                    "rules.{}: rule calls nested deeper than {MAX_RULE_DEPTH}",
                    sig.name
                )));
            }
            if args.len() > sig.inputs.len() {
                return Err(LuaError::runtime(format!(
                    "rules.{} takes {} input(s), got {}",
                    sig.name,
                    sig.inputs.len(),
                    args.len()
                )));
            }
            let mut allowance = Allowance::new(shared.config.result_bytes());
            let mut inputs = Vec::with_capacity(sig.inputs.len());
            for (i, (name, ty)) in sig.inputs.iter().enumerate() {
                let a = args.get(i).cloned().unwrap_or(LuaValue::Nil);
                inputs
                    .push(from_lua(ty, &a, &mut allowance).map_err(|e| {
                        LuaError::runtime(format!("rules.{}: input `{name}`: {e}", sig.name))
                    })?);
            }
            drop(args);
            let default = |inputs: &[Value]| to_lua(lua, &sig.default.call(inputs));
            if rule.disabled.load(Ordering::Relaxed) {
                return default(&inputs);
            }
            let functions: Table = lua.named_registry_value(FUNCTIONS_KEY)?;
            let Some(f) = functions.raw_get::<Option<Function>>(sig.name.as_str())? else {
                return default(&inputs);
            };
            let mut call_args = MultiValue::new();
            for v in &inputs {
                call_args.push_back(to_lua(lua, v)?);
            }
            let failure = match f.call::<MultiValue>(call_args) {
                Ok(ret) => match rule.result(ret, shared.config.result_bytes()) {
                    Ok(v) => {
                        shared.succeeded(rule);
                        return to_lua(lua, &v);
                    }
                    Err(m) => Failure::Invalid(m),
                },
                Err(e) => {
                    let failure = shared.classify(&e);
                    if failure.is_call_limit() {
                        return Err(e);
                    }
                    failure
                }
            };
            if shared.failed(rule, &failure) {
                unload(lua, &functions, &sig.name);
            }
            default(&inputs)
        })
    }

    /// Runs one chunk in a sandbox set up exactly as [`load`](Self::load) sets it up (the same signatures,
    /// side, tables and limits), and returns the rule names its table exports, sorted (ARCH-055). This is
    /// the export check `cs_profile::Profile::load_with_rule_exports` asks for: the names are not checked
    /// against the signatures here, so that the profile loader reports unknown and duplicate names with the
    /// file and the rule. The sandbox is dropped afterwards.
    ///
    /// # Errors
    /// Invalid signatures or limits; a chunk that fails to compile or run (including over budget, time or
    /// memory), returns something other than a table, or exports a non-string name or a non-function value.
    pub fn chunk_exports(
        file: &str,
        source: &str,
        signatures: Vec<RuleSignature>,
        options: HostOptions,
    ) -> Result<Vec<String>, LoadError> {
        let host = Self::create(signatures, options)?;
        let mut problems = Vec::new();
        let mut names = Vec::new();
        if let Some((_, entries)) = host.run_chunk(file, source, &mut problems) {
            for (rule, v) in entries {
                if let LuaValue::Function(_) = v {
                    names.push(rule);
                } else {
                    problems.push(LoadProblem::NotAFunction {
                        file: file.to_owned(),
                        rule,
                        found: luau_type(&v).to_owned(),
                    });
                }
            }
        }
        if problems.is_empty() {
            Ok(names)
        } else {
            Err(LoadError { problems })
        }
    }

    fn run_chunks<P: AsRef<str>, S: AsRef<str>>(&self, chunks: &[(P, S)]) -> (Vec<LoadProblem>, Vec<Table>) {
        let mut problems = Vec::new();
        let mut returned = Vec::new();
        let mut owner: BTreeMap<String, String> = BTreeMap::new();
        for (path, source) in chunks {
            let file = path.as_ref();
            let Some((t, entries)) = self.run_chunk(file, source.as_ref(), &mut problems) else {
                continue;
            };
            returned.push(t);
            for (rule, v) in entries {
                problems.extend(self.bind(file, rule, v, &mut owner));
            }
        }
        (problems, returned)
    }

    /// Runs one chunk and returns its table and the table's string-keyed entries, sorted by name. Problems
    /// are added to `problems`; `None` when the chunk failed or returned no table.
    fn run_chunk(
        &self,
        file: &str,
        source: &str,
        problems: &mut Vec<LoadProblem>,
    ) -> Option<(Table, Vec<(String, LuaValue)>)> {
        self.shared.begin();
        let ret = self
            .lua
            .load(source)
            .set_name(format!("={file}"))
            .set_mode(ChunkMode::Text)
            .call::<LuaValue>(());
        let ret = match ret {
            Ok(v) => v,
            Err(e) => {
                problems.push(LoadProblem::Chunk {
                    file: file.to_owned(),
                    message: self.shared.classify(&e).to_string(),
                });
                return None;
            }
        };
        let LuaValue::Table(t) = ret else {
            problems.push(LoadProblem::NotATable {
                file: file.to_owned(),
                found: luau_type(&ret).to_owned(),
            });
            return None;
        };
        let mut entries: Vec<(String, LuaValue)> = Vec::new();
        for pair in t.pairs::<LuaValue, LuaValue>() {
            match pair {
                Ok((LuaValue::String(k), v)) => entries.push((k.to_string_lossy(), v)),
                Ok((k, _)) => problems.push(LoadProblem::Chunk {
                    file: file.to_owned(),
                    message: format!("a rule name must be a string, found {}", luau_type(&k)),
                }),
                Err(e) => problems.push(LoadProblem::Chunk {
                    file: file.to_owned(),
                    message: e.to_string(),
                }),
            }
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        Some((t, entries))
    }

    fn bind(
        &self,
        file: &str,
        rule: String,
        v: LuaValue,
        owner: &mut BTreeMap<String, String>,
    ) -> Option<LoadProblem> {
        let Some((_, state)) = self.shared.rule(&rule) else {
            return Some(LoadProblem::UnknownRule {
                file: file.to_owned(),
                rule,
            });
        };
        if let Some(first) = owner.get(&rule) {
            return Some(LoadProblem::DuplicateRule {
                file: file.to_owned(),
                rule,
                first: first.clone(),
            });
        }
        let LuaValue::Function(f) = v else {
            return Some(LoadProblem::NotAFunction {
                file: file.to_owned(),
                rule,
                found: luau_type(&v).to_owned(),
            });
        };
        owner.insert(rule.clone(), file.to_owned());
        if !self.shared.side.runs(&state.sig) {
            tracing::debug!(rule, file, "server-only rule ignored on the client");
            return None;
        }
        match self.functions.raw_set(rule.as_str(), f) {
            Ok(()) => None,
            Err(e) => Some(LoadProblem::Chunk {
                file: file.to_owned(),
                message: e.to_string(),
            }),
        }
    }

    /// Calls a rule with its inputs in signature order (ARCH-051, ARCH-055). The script runs within the
    /// instruction budget, the time limit and the memory limit; if it errors, runs over any of them, returns
    /// a value of the wrong type, out of range or over `max_result_bytes`, or leaves more than
    /// `max_retained_bytes` behind, or an input is an integer beyond ±2^53 or a list holding one (ARCH-055;
    /// inside a row, view or record such a value is left out instead), the failure is logged and the default
    /// rule's result is returned (ARCH-052). After `disable_after` consecutive failures the rule is disabled
    /// until restart, with an alert in the log, and its function is dropped.
    ///
    /// The result is the single output's value, or a [`Value::Record`] keyed by output name.
    ///
    /// # Errors
    /// Only caller mistakes: an unknown rule, a server-only rule on the client, or inputs that do not match
    /// the signature.
    pub fn call(&mut self, rule: &str, inputs: &[Value]) -> Result<Value, CallError> {
        let Some((_, state)) = self.shared.rule(rule) else {
            return Err(CallError::UnknownRule(rule.to_owned()));
        };
        let sig = &state.sig;
        if !self.shared.side.runs(sig) {
            return Err(CallError::NotOnThisSide(rule.to_owned()));
        }
        if inputs.len() != sig.inputs.len() {
            return Err(CallError::BadInput {
                rule: rule.to_owned(),
                message: format!("takes {} input(s), got {}", sig.inputs.len(), inputs.len()),
            });
        }
        // An integer input beyond ±2^53 (or a list input holding one) is not a caller mistake but a failed
        // call, counted towards `disable_after`: converting it for the script fails (ARCH-055, Q-1626).
        for ((name, ty), v) in sig.inputs.iter().zip(inputs).filter(|(_, v)| !is_left_out(v)) {
            check(ty, v).map_err(|e| CallError::BadInput {
                rule: rule.to_owned(),
                message: format!("input `{name}`: {e}"),
            })?;
        }
        if state.disabled.load(Ordering::Relaxed) {
            return Ok(sig.default.call(inputs));
        }
        let f = match self.functions.raw_get::<Option<Function>>(rule) {
            Ok(Some(f)) => f,
            Ok(None) => return Ok(sig.default.call(inputs)),
            Err(e) => {
                // Not reachable with a healthy state; treat it as a failed call.
                self.shared.failed(state, &Failure::Error(e.to_string()));
                return Ok(sig.default.call(inputs));
            }
        };
        self.shared.begin();
        let before = self.lua.used_memory();
        let outcome = self
            .run(&f, state, inputs)
            .and_then(|v| self.check_retained(before).map(|()| v));
        drop(f);
        match outcome {
            Ok(v) => {
                self.shared.succeeded(state);
                Ok(v)
            }
            Err(failure) => {
                if self.shared.failed(state, &failure) {
                    unload(&self.lua, &self.functions, rule);
                } else if let Err(e) = self.lua.gc_collect() {
                    tracing::debug!("garbage collection after a failed call failed: {e}");
                }
                Ok(sig.default.call(inputs))
            }
        }
    }

    fn run(&self, f: &Function, rule: &RuleState, inputs: &[Value]) -> Result<Value, Failure> {
        let mut args = MultiValue::new();
        for v in inputs {
            args.push_back(to_lua(&self.lua, v).map_err(|e| self.shared.classify(&e))?);
        }
        let ret = f.call::<MultiValue>(args).map_err(|e| self.shared.classify(&e))?;
        if self.shared.exhausted.load(Ordering::Relaxed) {
            return Err(Failure::Budget);
        }
        rule.result(ret, self.shared.config.result_bytes())
            .map_err(Failure::Invalid)
    }

    /// Fails a call that left more than `max_retained_bytes` behind (ARCH-052, ARCH-053). The common case
    /// costs two reads of the memory counter; only a call whose growth exceeds the limit pays for a full
    /// collection to tell garbage from retained memory.
    fn check_retained(&self, before: usize) -> Result<(), Failure> {
        let limit = self.shared.config.retained_bytes();
        if self.lua.used_memory().saturating_sub(before) <= limit {
            return Ok(());
        }
        if let Err(e) = self.lua.gc_collect() {
            tracing::debug!("garbage collection after a call failed: {e}");
        }
        let retained = self.lua.used_memory().saturating_sub(before);
        if retained > limit {
            Err(Failure::Retained(retained))
        } else {
            Ok(())
        }
    }

    /// The signatures, in the order given to [`load`](Self::load).
    pub fn signatures(&self) -> impl Iterator<Item = &RuleSignature> {
        self.shared.rules.iter().map(|r| &r.sig)
    }

    /// Whether a script defines the rule on this side and it has not been disabled (otherwise calls use the
    /// default).
    #[must_use]
    pub fn is_scripted(&self, rule: &str) -> bool {
        matches!(self.functions.raw_get::<Option<Function>>(rule), Ok(Some(_)))
    }

    /// Whether the rule has been disabled after repeated failures.
    #[must_use]
    pub fn is_disabled(&self, rule: &str) -> bool {
        self.shared
            .rule(rule)
            .is_some_and(|(_, r)| r.disabled.load(Ordering::Relaxed))
    }

    /// The rule's current count of consecutive failed calls.
    #[must_use]
    pub fn consecutive_failures(&self, rule: &str) -> u32 {
        self.shared
            .rule(rule)
            .map_or(0, |(_, r)| r.failures.load(Ordering::Relaxed))
    }

    /// The limits in force.
    #[must_use]
    pub fn config(&self) -> ScriptConfig {
        self.shared.config
    }

    /// The side the host was loaded for.
    #[must_use]
    pub fn side(&self) -> Side {
        self.shared.side
    }

    /// Bytes the sandbox currently uses.
    #[must_use]
    pub fn used_memory(&self) -> usize {
        self.lua.used_memory()
    }

    /// Runs a full garbage collection (for measurements; calls collect on their own when needed).
    pub fn collect_garbage(&self) {
        if let Err(e) = self.lua.gc_collect() {
            tracing::debug!("garbage collection failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Range;
    use std::sync::Weak;

    use super::*;
    use crate::signature::DefaultRule;
    use crate::tables::ScriptTable;
    use crate::value::ValueType;

    /// A table of three rows and no columns: enough for `tables.items:count()`.
    #[derive(Debug)]
    struct Rows;

    impl ScriptTable for Rows {
        fn len(&self) -> usize {
            3
        }
        fn key_parts(&self) -> usize {
            1
        }
        fn columns(&self) -> &[String] {
            &[]
        }
        fn get(&self, _key: &[Value]) -> Option<usize> {
            None
        }
        fn find(&self, _prefix: &[Value]) -> Range<usize> {
            0..0
        }
        fn cell(&self, _row: usize, _column: &str) -> Result<Option<Value>, String> {
            Ok(None)
        }
    }

    #[derive(Debug)]
    struct OneTable(Arc<dyn ScriptTable>);

    impl TableSource for OneTable {
        fn names(&self) -> Vec<String> {
            vec!["items".to_owned()]
        }
        fn table(&self, name: &str) -> Option<Arc<dyn ScriptTable>> {
            (name == "items").then(|| Arc::clone(&self.0))
        }
    }

    const CHUNK: &str = r#"
        return {
            inner = function(x) return x + 1 end,
            outer = function(x) return rules.inner(x) * 2 end,
            broken = function(x) error("boom") end,
            caller = function(x) return rules.broken(x) end,
            counted = function(x)
                local _ = string.find(string.rep("ab", 4), "ba", 1, true)
                return tables.items:count() + x
            end,
        }
    "#;

    fn load(source: &Arc<OneTable>) -> ScriptHost {
        let int = || ValueType::int_range(-1_000_000, 1_000_000);
        let sigs = ["inner", "outer", "broken", "caller", "counted"]
            .into_iter()
            .map(|name| {
                RuleSignature::new(
                    name,
                    &[("x", int())],
                    int(),
                    DefaultRule::constant(Value::Int(-1)),
                )
            })
            .collect();
        let tables: Arc<dyn TableSource> = Arc::clone(source) as Arc<dyn TableSource>;
        let options = HostOptions::default()
            .with_config(ScriptConfig {
                time_limit_ms: 10_000,
                ..ScriptConfig::default()
            })
            .with_tables(tables);
        match ScriptHost::load(&[("rules.luau", CHUNK)], sigs, options) {
            Ok(host) => host,
            Err(e) => panic!("load failed:\n{e}"),
        }
    }

    /// Runs every callback kind the sandbox installs: nested rule calls, a nested rule that fails until it
    /// is disabled and dropped, two guarded builtins, a table read, and the interrupt on every call.
    fn exercise(host: &mut ScriptHost) {
        assert_eq!(host.call("outer", &[Value::Int(4)]).ok(), Some(Value::Int(10)));
        assert_eq!(host.call("counted", &[Value::Int(1)]).ok(), Some(Value::Int(4)));
        for _ in 0..=host.config().disable_after {
            assert_eq!(host.call("caller", &[Value::Int(0)]).ok(), Some(Value::Int(-1)));
        }
        assert!(host.is_disabled("broken"));
        assert!(!host.is_scripted("broken"));
    }

    /// A dropped host, and the host a reload replaces, releases everything its Lua callbacks held: the
    /// shared state the nested-rule callbacks, the builtin guards and the interrupt captured, and the
    /// tables the `tables` userdata held. Within one host, nested calls take no lasting references and
    /// leave the sandbox's memory where it was.
    #[test]
    fn arch_050_dropped_and_reloaded_hosts_release_everything_their_callbacks_held() {
        let rows: Arc<dyn ScriptTable> = Arc::new(Rows);
        let source = Arc::new(OneTable(Arc::clone(&rows)));
        let baseline = Arc::strong_count(&rows);

        let mut host = load(&source);
        let held = Arc::strong_count(&host.shared);
        exercise(&mut host);
        host.collect_garbage();
        let memory = host.used_memory();
        for _ in 0..200 {
            assert_eq!(host.call("outer", &[Value::Int(1)]).ok(), Some(Value::Int(4)));
        }
        host.collect_garbage();
        assert_eq!(Arc::strong_count(&host.shared), held);
        assert!(
            host.used_memory() <= memory,
            "nested calls left {} bytes behind",
            host.used_memory().saturating_sub(memory)
        );

        // Reloads: each new host replaces the last, as a profile reload's validation and a restart do.
        for _ in 0..50 {
            let previous: Weak<Shared> = Arc::downgrade(&host.shared);
            host = load(&source);
            assert_eq!(
                previous.strong_count(),
                0,
                "a replaced host's state is still referenced"
            );
            assert_eq!(Arc::strong_count(&rows), baseline + 1);
            assert_eq!(Arc::strong_count(&host.shared), held);
            exercise(&mut host);
        }
        let last: Weak<Shared> = Arc::downgrade(&host.shared);
        drop(host);
        assert_eq!(
            last.strong_count(),
            0,
            "a dropped host's state is still referenced"
        );
        assert_eq!(Arc::strong_count(&rows), baseline);
    }
}

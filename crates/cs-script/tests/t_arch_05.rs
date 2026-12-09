//! T-ARCH-05 (ARCH-050 to ARCH-053): rule scripts that try file, network, OS, clock, debug and module access,
//! loop forever, allocate without limit, error, and return the wrong type or out-of-range values are each
//! contained, logged, and fall back to the default rule; a rule that keeps failing is disabled until restart
//! with an alert; a seeded rule gives the same results twice.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::{host, host_with, with_logs};
use cs_script::{
    DefaultRule, HostOptions, REMOVED_GLOBALS, Rng, RuleSignature, ScriptConfig, ScriptHost, Value, ValueType,
};

const DEFAULT: i64 = 7;

/// `name(x: integer) -> integer in 0..=100`, defaulting to 7.
fn probe(name: &str) -> RuleSignature {
    RuleSignature::new(
        name,
        &[("x", ValueType::int())],
        ValueType::int_range(0, 100),
        DefaultRule::constant(Value::Int(DEFAULT)),
    )
}

/// One chunk defining each `(rule, body)` as `function(x) <body> end`.
fn chunk(rules: &[(&str, &str)]) -> String {
    let mut s = String::from("return {\n");
    for (name, body) in rules {
        s.push_str(&format!("  {name} = function(x)\n    {body}\n  end,\n"));
    }
    s.push('}');
    s
}

fn host_of(rules: &[(&str, &str)]) -> ScriptHost {
    let src = chunk(rules);
    host(
        &[("profile/rules/probe.luau", src.as_str())],
        rules.iter().map(|(n, _)| probe(n)).collect(),
    )
}

/// Calls each rule once; each must return the default and log a failure naming it and `reason`.
fn assert_contained(rules: &[(&str, &str, &str)]) {
    let defs: Vec<(&str, &str)> = rules.iter().map(|(n, b, _)| (*n, *b)).collect();
    with_logs(|logs| {
        let mut h = host_of(&defs);
        for (name, _, reason) in rules {
            logs.clear();
            let v = h.call(name, &[Value::Int(1)]).unwrap();
            assert_eq!(v, Value::Int(DEFAULT), "rule {name} did not fall back");
            let lines = logs.lines_with(&["rule script failed", name, "using the default rule"]);
            assert_eq!(
                lines.len(),
                1,
                "rule {name}: expected one failure line in:\n{}",
                logs.text()
            );
            assert!(
                lines[0].contains(reason),
                "rule {name}: `{reason}` not in {}",
                lines[0]
            );
            assert_eq!(h.consecutive_failures(name), 1);
        }
        // The host still works after every failure.
        let mut ok = host_of(&[("fine", "return x + 1")]);
        assert_eq!(ok.call("fine", &[Value::Int(41)]).unwrap(), Value::Int(42));
    });
}

#[test]
fn t_arch_05_file_network_os_clock_debug_and_module_access_are_contained() {
    assert_contained(&[
        // Files.
        ("file_io", "return io.open('/etc/hostname') and 1 or 2", "error"),
        (
            "file_loadfile",
            "return loadfile('/etc/hostname') and 1 or 2",
            "error",
        ),
        ("file_dofile", "dofile('/etc/hostname') return 1", "error"),
        // Network: Luau has no socket library; reaching one would need module loading.
        ("net_require", "local s = require('socket') return 1", "error"),
        (
            "net_package",
            "return package.loadlib('socket', 'open') and 1 or 2",
            "error",
        ),
        // OS.
        ("os_execute", "os.execute('true') return 1", "error"),
        ("os_getenv", "return #os.getenv('HOME')", "error"),
        ("os_exit", "os.exit(1) return 1", "error"),
        // Clock.
        ("clock_time", "return os.time() % 100", "error"),
        ("clock_clock", "return os.clock() % 100", "error"),
        ("clock_tick", "return tick() % 100", "error"),
        // Debug.
        ("debug_info", "return #debug.traceback()", "error"),
        ("debug_getinfo", "return debug.info(1, 's') and 1 or 2", "error"),
        // Module and code loading, environments.
        ("mod_require", "return require('./x')", "error"),
        ("mod_load", "return load('return 1')()", "error"),
        ("mod_loadstring", "return loadstring('return 1')()", "error"),
        ("mod_getfenv", "return getfenv(1).x", "error"),
        ("mod_setfenv", "setfenv(1, {}) return 1", "error"),
        // Error catching, the collector and coroutines (which also catch errors).
        ("catch_pcall", "local ok = pcall(error, 'x') return 1", "error"),
        (
            "catch_xpcall",
            "local ok = xpcall(error, print) return 1",
            "error",
        ),
        ("gc_collect", "collectgarbage('collect') return 1", "error"),
        (
            "co_create",
            "local co = coroutine.create(function() end) return 1",
            "error",
        ),
        // Randomness other than the rng input (ARCH-053).
        ("math_random", "return math.random(1, 10)", "error"),
        ("math_seed", "math.randomseed(1) return 1", "error"),
        // Modifying the sandbox: library tables, the string metatable, globals, the engine API.
        ("lib_write", "string.rep = nil return 1", "readonly"),
        ("meta_write", "getmetatable('').__index = {} return 1", "readonly"),
        ("global_write", "leaked = x return 1", "readonly"),
        ("api_write", "tables.x = 1 return 1", "readonly"),
        ("rules_write", "rules.file_io = nil return 1", "readonly"),
    ]);
}

#[test]
fn t_arch_05_sandbox_has_none_of_the_removed_globals() {
    let checks: Vec<String> = REMOVED_GLOBALS
        .iter()
        .map(|g| format!("{g} == nil"))
        .chain(["math.random == nil".into(), "math.randomseed == nil".into()])
        .collect();
    let body = format!("return if {} then 1 else 0", checks.join(" and "));
    let mut h = host_of(&[("empty", body.as_str())]);
    assert_eq!(h.call("empty", &[Value::Int(0)]).unwrap(), Value::Int(1));
    // What remains works: string, table, math, utf8, bit32 and buffer.
    let mut h = host_of(&[(
        "libs",
        "local t = {3, 1, 2} table.sort(t) \
         return t[1] + #string.rep('a', 2) + math.floor(2.5) + utf8.len('é') + bit32.band(3, 1) \
                + buffer.len(buffer.create(4))",
    )]);
    assert_eq!(
        h.call("libs", &[Value::Int(0)]).unwrap(),
        Value::Int(1 + 2 + 2 + 1 + 1 + 4)
    );
}

#[test]
fn t_arch_05_endless_loops_hit_the_budget() {
    assert_contained(&[
        (
            "loop_while",
            "while true do end return 1",
            "instruction budget exceeded",
        ),
        (
            "loop_repeat",
            "repeat x = x until false return 1",
            "instruction budget exceeded",
        ),
        (
            "loop_for",
            "local n = 0 for i = 1, math.huge do n += 1 end return 1",
            "instruction budget exceeded",
        ),
        (
            "loop_recursion",
            "local function f(n) return 1 + f(n + 1) end return f(0)",
            // Deep recursion ends either by budget or by stack overflow; both fail the call.
            "",
        ),
        (
            "loop_sort",
            "local t = {} for i = 1, 1000 do t[i] = i end \
             table.sort(t, function(a, b) while true do end end) return 1",
            "instruction budget exceeded",
        ),
        (
            // Backtracking inside the C pattern matcher: Luau fires the interrupt on every match step.
            "loop_pattern",
            "return #tostring(string.find(string.rep('a', 5000), string.rep('a-', 150) .. 'b'))",
            "instruction budget exceeded",
        ),
    ]);
}

#[test]
fn t_arch_05_budget_is_configurable_and_counted_per_call() {
    let config = ScriptConfig {
        budget: 1_000,
        ..common::config()
    };
    let src = chunk(&[("count", "local n = 0 for i = 1, x do n += 1 end return n % 100")]);
    let mut h = host_with(
        &[("profile/rules/c.luau", src.as_str())],
        vec![probe("count")],
        HostOptions::default().with_config(config),
    );
    // Each call gets the whole budget: many short calls in a row all succeed.
    for _ in 0..20 {
        assert_eq!(h.call("count", &[Value::Int(500)]).unwrap(), Value::Int(0));
    }
    // A long one does not.
    assert_eq!(
        h.call("count", &[Value::Int(5_000)]).unwrap(),
        Value::Int(DEFAULT)
    );
    assert_eq!(h.consecutive_failures("count"), 1);
    assert_eq!(h.call("count", &[Value::Int(99)]).unwrap(), Value::Int(99));
    assert_eq!(h.consecutive_failures("count"), 0);
}

#[test]
fn t_arch_05_unbounded_allocation_hits_the_memory_limit() {
    assert_contained(&[
        (
            "alloc_grow",
            "local t = {} while true do t[#t + 1] = string.rep('x', 4096) .. #t end return 1",
            "memory limit exceeded",
        ),
        (
            "alloc_huge",
            "local s = string.rep('x', 2^30) return #s % 100",
            "memory limit exceeded",
        ),
        (
            "alloc_table",
            "local t = table.create(2^24, true) return 1",
            "memory limit exceeded",
        ),
        (
            "alloc_buffer",
            "local b = buffer.create(2^30) return 1",
            "memory limit exceeded",
        ),
    ]);
}

#[test]
fn t_arch_05_memory_is_reclaimed_after_a_failure() {
    let config = ScriptConfig {
        memory_mb: 4,
        ..common::config()
    };
    let src = chunk(&[
        (
            "hog",
            "local t = {} while true do t[#t + 1] = string.rep('y', 1024) .. #t end return 1",
        ),
        (
            "mid",
            "local t = {} for i = 1, x do t[i] = string.rep('z', 1024) .. i end return #t % 100",
        ),
    ]);
    let mut h = host_with(
        &[("profile/rules/m.luau", src.as_str())],
        vec![probe("hog"), probe("mid")],
        HostOptions::default().with_config(config),
    );
    for _ in 0..3 {
        assert_eq!(h.call("hog", &[Value::Int(0)]).unwrap(), Value::Int(DEFAULT));
        // About 2 MiB of strings fits once the failed call's garbage is gone.
        assert_eq!(h.call("mid", &[Value::Int(1_500)]).unwrap(), Value::Int(0));
    }
    assert!(h.used_memory() < 4 * 1024 * 1024);
}

#[test]
fn t_arch_05_errors_are_contained() {
    assert_contained(&[
        ("err_error", "error('boom') return 1", "boom"),
        ("err_nil_call", "local f = nil f() return 1", "error"),
        ("err_arith", "return x + {}", "error"),
        ("err_index", "return x.y.z", "error"),
        ("err_assert", "assert(false, 'nope') return 1", "nope"),
    ]);
}

#[test]
fn t_arch_05_wrong_types_and_out_of_range_values_are_contained() {
    assert_contained(&[
        (
            "bad_string",
            "return 'ten'",
            "invalid result: expected an integer, found string",
        ),
        (
            "bad_nil",
            "return nil",
            "invalid result: expected an integer, found nil",
        ),
        ("bad_none", "return", "invalid result"),
        ("bad_bool", "return true", "invalid result"),
        ("bad_table", "return {}", "invalid result"),
        (
            "bad_fraction",
            "return 1.5",
            "invalid result: 1.5 is not an integer",
        ),
        (
            "bad_high",
            "return 101",
            "invalid result: 101 is out of range 0..=100",
        ),
        (
            "bad_low",
            "return -1",
            "invalid result: -1 is out of range 0..=100",
        ),
        ("bad_huge", "return 2^60", "beyond ±2^53"),
        ("bad_nan", "return 0/0", "invalid result"),
        ("bad_inf", "return math.huge", "invalid result"),
        ("bad_two", "return 1, 2", "returned 2 values"),
        ("bad_func", "return print", "invalid result"),
    ]);
}

#[test]
fn t_arch_05_wrong_types_of_every_output_kind_are_refused() {
    // Each (type, Luau expression) pair is invalid; the default (nil-able optional) is used.
    let cases: [(&str, ValueType, &str); 12] = [
        ("r_real", ValueType::real_range(0.0, 1.0), "return 1.5"),
        ("r_real_nan", ValueType::real(), "return 0/0"),
        ("r_string", ValueType::string_max(3), "return 'abcd'"),
        ("r_string_type", ValueType::string(), "return 5"),
        ("r_string_id", ValueType::StringId, "return 'Not An ID!'"),
        ("r_enum", ValueType::enumeration(&["a", "b"]), "return 'c'"),
        (
            "r_list",
            ValueType::list(ValueType::int()),
            "return {1, 2, nil, 4}",
        ),
        (
            "r_list_keys",
            ValueType::list(ValueType::int()),
            "return {1, 2, x = 3}",
        ),
        (
            "r_list_len",
            ValueType::list_max(ValueType::int(), 2),
            "return {1, 2, 3}",
        ),
        (
            "r_record",
            ValueType::record(&[("a", ValueType::int())]),
            "return {a = 1, b = 2}",
        ),
        ("r_flags", ValueType::flags(&["x", "y"]), "return {z = true}"),
        ("r_row", ValueType::row("items"), "return {}"),
    ];
    let src = format!(
        "return {{ {} }}",
        cases
            .iter()
            .map(|(n, _, body)| format!("{n} = function() {body} end"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let sigs = cases
        .iter()
        .map(|(n, ty, _)| {
            RuleSignature::new(
                n,
                &[],
                ValueType::optional(ty.clone()),
                DefaultRule::constant(Value::Nil),
            )
        })
        .collect();
    with_logs(|logs| {
        let mut h = host(&[("profile/rules/kinds.luau", src.as_str())], sigs);
        for (n, _, _) in &cases {
            assert_eq!(h.call(n, &[]).unwrap(), Value::Nil, "{n}");
            assert_eq!(h.consecutive_failures(n), 1, "{n}: {}", logs.text());
        }
    });
}

#[test]
fn t_arch_05_a_rule_that_keeps_failing_is_disabled_until_restart() {
    let src = chunk(&[("flaky", "if x < 0 then error('negative') end return x")]);
    with_logs(|logs| {
        let mut h = host(&[("profile/rules/f.luau", src.as_str())], vec![probe("flaky")]);
        // A success resets the count: 9 failures, a success, 9 failures stay enabled.
        for _ in 0..9 {
            assert_eq!(h.call("flaky", &[Value::Int(-1)]).unwrap(), Value::Int(DEFAULT));
        }
        assert_eq!(h.consecutive_failures("flaky"), 9);
        assert_eq!(h.call("flaky", &[Value::Int(3)]).unwrap(), Value::Int(3));
        assert_eq!(h.consecutive_failures("flaky"), 0);
        for _ in 0..9 {
            h.call("flaky", &[Value::Int(-1)]).unwrap();
        }
        assert!(!h.is_disabled("flaky"));
        assert!(logs.lines_with(&["ALERT"]).is_empty());

        // The 10th consecutive failure (ARCH-055's default `disable_after`) disables it, with an alert.
        h.call("flaky", &[Value::Int(-1)]).unwrap();
        assert!(h.is_disabled("flaky"));
        let alerts = logs.lines_with(&["ALERT", "flaky", "disabled until restart", "ERROR"]);
        assert_eq!(alerts.len(), 1, "{}", logs.text());
        // Every failure so far was logged, so the silence below is the disabled rule's.
        assert_eq!(
            logs.lines_with(&["rule script failed", "flaky"]).len(),
            19,
            "{}",
            logs.text()
        );

        // Disabled: the script no longer runs, even for inputs it would handle.
        logs.clear();
        assert_eq!(h.call("flaky", &[Value::Int(3)]).unwrap(), Value::Int(DEFAULT));
        assert_eq!(h.call("flaky", &[Value::Int(-1)]).unwrap(), Value::Int(DEFAULT));
        assert!(
            logs.lines_with(&["rule script failed"]).is_empty(),
            "{}",
            logs.text()
        );
        assert!(logs.lines_with(&["ALERT"]).is_empty());
    });

    // "Until restart": a new host runs the script again.
    let mut h = host(&[("profile/rules/f.luau", src.as_str())], vec![probe("flaky")]);
    assert_eq!(h.call("flaky", &[Value::Int(3)]).unwrap(), Value::Int(3));
}

#[test]
fn t_arch_05_disable_after_is_configurable() {
    let src = chunk(&[("bad", "error('x')")]);
    let mut h = host_with(
        &[("profile/rules/b.luau", src.as_str())],
        vec![probe("bad")],
        HostOptions::default().with_config(ScriptConfig {
            disable_after: 2,
            ..common::config()
        }),
    );
    h.call("bad", &[Value::Int(0)]).unwrap();
    assert!(!h.is_disabled("bad"));
    h.call("bad", &[Value::Int(0)]).unwrap();
    assert!(h.is_disabled("bad"));
}

/// `roll(rng, n) -> list of integers`; the default draws from the same source, so it is deterministic too.
fn roll_signature() -> RuleSignature {
    RuleSignature::new(
        "roll",
        &[("rng", ValueType::Rng), ("n", ValueType::int_range(0, 100))],
        ValueType::list(ValueType::int()),
        DefaultRule::new(|i| {
            let Some(Value::Rng(rng)) = i.first() else {
                return Value::List(Vec::new());
            };
            let n = i.get(1).and_then(Value::as_int).unwrap_or(0);
            Value::List(
                (0..n)
                    .map(|_| Value::Int(rng.int_in(1, 6).unwrap_or(1)))
                    .collect(),
            )
        }),
    )
}

const ROLL: &str = "return { roll = function(rng, n)
    local out = {}
    for i = 1, n do
        if rng:chance(0.5) then
            out[i] = rng:int(1, 6)
        else
            out[i] = math.floor(rng:real() * 1000) + 100
        end
    end
    return out
end }";

fn rolls(seed: u64) -> (Value, Value) {
    let mut h = host(&[("profile/rules/roll.luau", ROLL)], vec![roll_signature()]);
    let rng = Rng::seeded(seed);
    let a = h
        .call("roll", &[Value::Rng(rng.clone()), Value::Int(50)])
        .unwrap();
    // The script advanced the caller's generator: a second call continues the sequence.
    let b = h.call("roll", &[Value::Rng(rng), Value::Int(50)]).unwrap();
    (a, b)
}

#[test]
fn t_arch_05_a_seeded_rule_gives_the_same_results_twice() {
    let (a1, b1) = rolls(1234);
    let (a2, b2) = rolls(1234);
    assert_eq!(a1, a2);
    assert_eq!(b1, b2);
    assert_ne!(a1, b1);
    let Value::List(items) = &a1 else { panic!() };
    assert_eq!(items.len(), 50);
    assert!(items.iter().any(|v| v.as_int().is_some_and(|i| i <= 6)));
    assert!(items.iter().any(|v| v.as_int().is_some_and(|i| i >= 100)));
    assert_ne!(rolls(1235).0, a1);

    // The default rule (no script) is just as repeatable.
    let mut d = host(&[], vec![roll_signature()]);
    let x = d
        .call("roll", &[Value::Rng(Rng::seeded(5)), Value::Int(20)])
        .unwrap();
    let y = d
        .call("roll", &[Value::Rng(Rng::seeded(5)), Value::Int(20)])
        .unwrap();
    assert_eq!(x, y);
}

#[test]
fn t_arch_05_rng_misuse_fails_the_call() {
    let src = "return {
        a = function(rng) return #tostring(rng:int(5, 1)) end,
        b = function(rng) return rng:int(1.5, 3) end,
        c = function(rng) rng.int = nil return 1 end,
    }";
    let sig = |n: &str| {
        RuleSignature::new(
            n,
            &[("rng", ValueType::Rng)],
            ValueType::int(),
            DefaultRule::constant(Value::Int(DEFAULT)),
        )
    };
    let mut h = host(
        &[("profile/rules/r.luau", src)],
        vec![sig("a"), sig("b"), sig("c")],
    );
    for n in ["a", "b", "c"] {
        assert_eq!(
            h.call(n, &[Value::Rng(Rng::seeded(1))]).unwrap(),
            Value::Int(DEFAULT),
            "{n}"
        );
        assert_eq!(h.consecutive_failures(n), 1, "{n}");
    }
}

#[test]
fn t_arch_05_load_time_failures_are_contained() {
    let sigs = || vec![probe("p")];
    // An endless loop or an allocation at load fails the load naming the file, instead of hanging.
    for (src, needle) in [
        ("while true do end return {}", "instruction budget exceeded"),
        (
            "local t = {} while true do t[#t+1] = string.rep('x', 4096) .. #t end",
            "memory limit exceeded",
        ),
        ("return io.open('x')", "error"),
        ("local x = = 1", "error"),
    ] {
        let e = common::load(&[("profile/rules/slow.luau", src)], sigs()).unwrap_err();
        let msg = e.to_string();
        assert!(msg.starts_with("profile/rules/slow.luau: "), "{msg}");
        assert!(msg.contains(needle), "{needle}: {msg}");
    }
    // Luau bytecode is refused: only source text loads.
    let e = common::load(&[("profile/rules/bin.luau", "\x1bLua\x00\x01")], sigs()).unwrap_err();
    assert!(e.to_string().starts_with("profile/rules/bin.luau: "), "{e}");
}

//! Review round 1 (ARCH-051 to ARCH-053, ARCH-055, ARCH-121, TBL-040): bounded result conversion, the
//! wall-clock watchdog and guarded builtins, deep-frozen state and the retained-memory check, frozen inputs to
//! nested rules, keys Luau cannot hold, `print` truncation and the nesting limit.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{host, host_with, with_logs};
use cs_formats::table::{ColumnDef, IntType, NoResolver, RowInput, ScalarType, Schema, Table, TableBuilder};
use cs_script::{
    CompiledTables, DEFAULT_MAX_LIST_ITEMS, DEFAULT_MAX_STRING_LEN, DefaultRule, MAX_BUDGET, MAX_RULE_DEPTH,
    PRINT_LIMIT, RuleSignature, ScriptConfig, ScriptHost, TableSource, Value, ValueType,
};

const FILE: &str = "profile/rules/limits.luau";

/// `name(x: integer) -> integer`, defaulting to `default`.
fn int_rule(name: &str, default: i64) -> RuleSignature {
    RuleSignature::new(
        name,
        &[("x", ValueType::int())],
        ValueType::int(),
        DefaultRule::constant(Value::Int(default)),
    )
}

/// `name() -> output`, defaulting to nil.
fn producer(name: &str, output: ValueType) -> RuleSignature {
    RuleSignature::new(
        name,
        &[],
        ValueType::optional(output),
        DefaultRule::constant(Value::Nil),
    )
}

fn with_config(src: &str, sigs: Vec<RuleSignature>, config: ScriptConfig) -> ScriptHost {
    host_with(&[(FILE, src)], sigs, common::options().with_config(config))
}

/// The single failure line logged for `rule`.
fn failure_line(logs: &common::Logs, rule: &str) -> String {
    let lines = logs.lines_with(&["rule script failed", rule]);
    assert_eq!(lines.len(), 1, "{}", logs.text());
    lines[0].clone()
}

// 1. Result conversion is bounded (ARCH-052, ARCH-121).

#[test]
fn oversized_results_fail_the_call_without_copying_them() {
    let big_string = ValueType::string_max(2_000_000);
    let src = "local s = string.rep('x', 1000000)
        return {
            shared = function() local t = {} for i = 1, 1000 do t[i] = s end return t end,
            nested = function()
                local inner = {} for i = 1, 1000 do inner[i] = s end
                local outer = {} for i = 1, 1000 do outer[i] = inner end
                return outer
            end,
            many = function() local t = table.create(200000, 1) return t end,
            record = function() return { a = s, b = s } end,
            fits = function() return { s } end,
        }";
    let sigs = vec![
        producer("shared", ValueType::list_max(big_string.clone(), 1000)),
        producer(
            "nested",
            ValueType::list_max(ValueType::list_max(big_string.clone(), 1000), 1000),
        ),
        producer("many", ValueType::list_max(ValueType::int(), 1_000_000)),
        producer(
            "record",
            ValueType::record(&[("a", big_string.clone()), ("b", big_string.clone())]),
        ),
        producer("fits", ValueType::list(big_string)),
    ];
    with_logs(|logs| {
        let mut h = host(&[(FILE, src)], sigs);
        for rule in ["shared", "nested", "many", "record"] {
            logs.clear();
            let start = Instant::now();
            assert_eq!(h.call(rule, &[]).unwrap(), Value::Nil, "{rule}");
            // 1000 × 1 MB (or 10^6 × 1 MB) would take seconds and gigabytes to copy.
            assert!(start.elapsed() < Duration::from_secs(2), "{rule}");
            let line = failure_line(logs, rule);
            assert!(line.contains("max_result_bytes"), "{rule}: {line}");
        }
        // One 1 MB string is within the default 1 MiB allowance.
        let Value::List(items) = h.call("fits", &[]).unwrap() else {
            panic!("{}", logs.text())
        };
        assert_eq!(items[0].as_str().map(str::len), Some(1_000_000));
    });
}

#[test]
fn max_result_bytes_is_configurable() {
    let src = "return { twenty = function()
            local s = string.rep('x', 100000) local t = {} for i = 1, 20 do t[i] = s end return t
        end }";
    let sig = || {
        vec![producer(
            "twenty",
            ValueType::list(ValueType::string_max(100_000)),
        )]
    };
    // 2 MB of copies: over the default allowance…
    let mut h = host(&[(FILE, src)], sig());
    assert_eq!(h.call("twenty", &[]).unwrap(), Value::Nil);
    // …and within a 4 MiB one.
    let mut h = with_config(
        src,
        sig(),
        ScriptConfig {
            max_result_bytes: 4 << 20,
            ..common::config()
        },
    );
    let Value::List(items) = h.call("twenty", &[]).unwrap() else {
        panic!()
    };
    assert_eq!(items.len(), 20);
}

#[test]
fn nested_rule_inputs_share_the_allowance() {
    let src = "return {
        caller = function(x)
            local s = string.rep('x', 1000000)
            local t = {} for i = 1, 100 do t[i] = s end
            return rules.sink(t)
        end,
        sink = function(l) return #l end,
    }";
    let sigs = vec![
        int_rule("caller", -1),
        RuleSignature::new(
            "sink",
            &[("l", ValueType::list_max(ValueType::string_max(2_000_000), 1000))],
            ValueType::int(),
            DefaultRule::constant(Value::Int(-2)),
        ),
    ];
    with_logs(|logs| {
        let mut h = host(&[(FILE, src)], sigs);
        let start = Instant::now();
        assert_eq!(h.call("caller", &[Value::Int(0)]).unwrap(), Value::Int(-1));
        assert!(start.elapsed() < Duration::from_secs(2));
        let line = failure_line(logs, "caller");
        assert!(line.contains("rules.sink: input `l`"), "{line}");
        assert!(line.contains("max_result_bytes"), "{line}");
    });
}

#[test]
fn string_and_list_types_have_default_caps() {
    assert_eq!(ValueType::string(), ValueType::string_max(DEFAULT_MAX_STRING_LEN));
    assert_eq!(
        ValueType::list(ValueType::int()),
        ValueType::list_max(ValueType::int(), DEFAULT_MAX_LIST_ITEMS)
    );
    let src = "return {
        s = function(x) return string.rep('a', x) end,
        l = function(x) return table.create(x, 0) end,
    }";
    let sigs = vec![
        RuleSignature::new(
            "s",
            &[("x", ValueType::int())],
            ValueType::string(),
            DefaultRule::constant(Value::str("default")),
        ),
        RuleSignature::new(
            "l",
            &[("x", ValueType::int())],
            ValueType::list(ValueType::int()),
            DefaultRule::constant(Value::List(vec![])),
        ),
    ];
    let mut h = host(&[(FILE, src)], sigs);
    let max_s = i64::try_from(DEFAULT_MAX_STRING_LEN).unwrap();
    let max_l = i64::try_from(DEFAULT_MAX_LIST_ITEMS).unwrap();
    assert_eq!(
        h.call("s", &[Value::Int(max_s)]).unwrap().as_str().map(str::len),
        Some(DEFAULT_MAX_STRING_LEN)
    );
    assert_eq!(
        h.call("s", &[Value::Int(max_s + 1)]).unwrap(),
        Value::str("default")
    );
    let Value::List(items) = h.call("l", &[Value::Int(max_l)]).unwrap() else {
        panic!()
    };
    assert_eq!(items.len(), DEFAULT_MAX_LIST_ITEMS);
    assert_eq!(
        h.call("l", &[Value::Int(max_l + 1)]).unwrap(),
        Value::List(vec![])
    );
}

// 2. Work in C builtins: the watchdog and the guarded builtins.

#[test]
fn the_watchdog_stops_builtin_heavy_loops() {
    // A budget no loop reaches: only the wall clock stops this.
    let src = "return { churn = function(x)
            local s = string.rep('a', 100000)
            while true do s = string.upper(string.lower(s)) end
        end }";
    with_logs(|logs| {
        let mut h = with_config(
            src,
            vec![int_rule("churn", 3)],
            ScriptConfig {
                budget: MAX_BUDGET,
                time_limit_ms: 20,
                ..ScriptConfig::default()
            },
        );
        let start = Instant::now();
        assert_eq!(h.call("churn", &[Value::Int(0)]).unwrap(), Value::Int(3));
        assert!(start.elapsed() < Duration::from_secs(5));
        let line = failure_line(logs, "churn");
        assert!(line.contains("time limit exceeded"), "{line}");
    });
}

#[test]
fn builtins_that_work_without_interrupts_are_charged_or_refused() {
    let src = "local hay = string.rep('a', 1000000)
        local needle = string.rep('a', 10000) .. 'b'
        return {
            find_plain = function(x) return string.find(hay, needle, 1, true) or 0 end,
            find_nospecials = function(x) return string.find(hay, needle) or 0 end,
            find_method = function(x) return hay:find(needle, 1, true) or 0 end,
            split_long = function(x) return #string.split(hay, needle) end,
            move_huge = function(x) table.move({}, 1, 2^40, 1, {}) return 1 end,
            rep_huge = function(x) return #string.rep('xy', 2^29) end,
            ok = function(x)
                local t = table.move({1, 2, 3}, 1, 3, 2, {})
                return ('abcabc'):find('ca', 1, true) + string.find('a.b', '.', 1, true)
                     + #string.split('a,b,c', ',') + #string.split('a::b', '::') + t[4]
                     + #string.rep('ab', 3)
            end,
        }";
    let rules = [
        ("find_plain", "instruction budget exceeded"),
        ("find_nospecials", "instruction budget exceeded"),
        ("find_method", "instruction budget exceeded"),
        ("split_long", "instruction budget exceeded"),
        ("move_huge", "instruction budget exceeded"),
        ("rep_huge", "memory limit exceeded"),
    ];
    let mut sigs: Vec<RuleSignature> = rules.iter().map(|(n, _)| int_rule(n, -1)).collect();
    sigs.push(int_rule("ok", -1));
    with_logs(|logs| {
        let mut h = host(&[(FILE, src)], sigs);
        for (rule, reason) in rules {
            logs.clear();
            let start = Instant::now();
            assert_eq!(h.call(rule, &[Value::Int(0)]).unwrap(), Value::Int(-1), "{rule}");
            // Unguarded, the searches compare 10^10 bytes and the move runs 2^40 steps.
            assert!(start.elapsed() < Duration::from_secs(2), "{rule}");
            let line = failure_line(logs, rule);
            assert!(line.contains(reason), "{rule}: {line}");
        }
        // Ordinary use is unaffected: 3 + 2 + 3 + 2 + 3 + 6.
        assert_eq!(h.call("ok", &[Value::Int(0)]).unwrap(), Value::Int(19));
    });
}

// 3. State between calls (ARCH-053).

#[test]
fn tables_reachable_after_load_are_deep_frozen() {
    let src = "settings = { scale = { n = 1 } }
        local mt = { __index = { bonus = 1 } }
        local M = setmetatable({ cfg = { n = 1 }, list = { 1, 2 } }, mt)
        -- The returned table holds only rules; the module data hangs off its metatable.
        local R = setmetatable({}, { __index = M })
        R.module_field = function(x) M.cfg.n += 1 return M.cfg.n end
        R.module_list = function(x) table.insert(M.list, 3) return #M.list end
        R.module_meta = function(x) mt.__index.bonus = 5 return 1 end
        R.module_set = function(x) M.extra = 1 return 1 end
        R.global_nested = function(x) settings.scale.n = 2 return 1 end
        R.reads = function(x) return M.cfg.n + settings.scale.n + M.bonus + #M.list end
        return R";
    let names = [
        "module_field",
        "module_list",
        "module_meta",
        "module_set",
        "global_nested",
    ];
    let mut sigs: Vec<RuleSignature> = names.iter().map(|n| int_rule(n, -1)).collect();
    sigs.push(int_rule("reads", -1));
    with_logs(|logs| {
        let mut h = host(&[(FILE, src)], sigs);
        for rule in names {
            logs.clear();
            assert_eq!(h.call(rule, &[Value::Int(0)]).unwrap(), Value::Int(-1), "{rule}");
            let line = failure_line(logs, rule);
            assert!(line.contains("readonly"), "{rule}: {line}");
        }
        // Reading frozen state works and nothing changed.
        assert_eq!(h.call("reads", &[Value::Int(0)]).unwrap(), Value::Int(5));
    });
}

#[test]
fn upvalue_scalars_cannot_be_frozen() {
    // The documented limitation: a chunk-level local captured by a rule is an upvalue, which no safe API can
    // reach, so it keeps its value between calls. Profile review must reject such locals.
    let src = "local n = 0
        return { tick = function(x) n += 1 return n end }";
    let mut h = host(&[(FILE, src)], vec![int_rule("tick", -1)]);
    for expected in 1..=3 {
        assert_eq!(h.call("tick", &[Value::Int(0)]).unwrap(), Value::Int(expected));
    }
}

#[test]
fn growing_retained_state_fails_and_is_reclaimed_on_disable() {
    // An upvalue table out of the freeze's reach, grown by about 100 KB per call.
    let src = "local cache = {}
        return {
            hoard = function(x)
                for i = 1, 100 do cache[#cache + 1] = string.rep('z', 1000) .. #cache end
                return #cache
            end,
            churn = function(x)
                local t = {}
                for i = 1, 2000 do t[i] = string.rep('g', 100) .. i end
                return #t
            end,
        }";
    with_logs(|logs| {
        let mut h = with_config(
            src,
            vec![int_rule("hoard", -1), int_rule("churn", -1)],
            ScriptConfig {
                disable_after: 3,
                ..common::config()
            },
        );
        h.collect_garbage();
        let baseline = h.used_memory();
        // Garbage is not retention: a call that allocates and drops 200 KB succeeds every time.
        for _ in 0..10 {
            assert_eq!(h.call("churn", &[Value::Int(0)]).unwrap(), Value::Int(2000));
        }
        assert_eq!(h.consecutive_failures("churn"), 0);

        for _ in 0..3 {
            assert_eq!(h.call("hoard", &[Value::Int(0)]).unwrap(), Value::Int(-1));
        }
        let failures = logs.lines_with(&["rule script failed", "hoard", "max_retained_bytes"]);
        assert_eq!(failures.len(), 3, "{}", logs.text());
        assert!(h.is_disabled("hoard"));
        // Disabling dropped the function and its upvalues, and collected them.
        assert!(!h.is_scripted("hoard"));
        assert!(
            h.used_memory() < baseline + 64 * 1024,
            "{} after vs {baseline} before",
            h.used_memory()
        );
    });
}

#[test]
fn a_disabled_nested_rule_is_dropped_too() {
    let src = "return {
        caller = function(x) return rules.broken(x) end,
        broken = function(x) error('always') end,
    }";
    let mut h = with_config(
        src,
        vec![int_rule("caller", -1), int_rule("broken", 4)],
        ScriptConfig {
            disable_after: 2,
            ..common::config()
        },
    );
    assert!(h.is_scripted("broken"));
    for _ in 0..2 {
        assert_eq!(h.call("caller", &[Value::Int(0)]).unwrap(), Value::Int(4));
    }
    assert!(h.is_disabled("broken"));
    assert!(!h.is_scripted("broken"));
    assert_eq!(h.call("caller", &[Value::Int(0)]).unwrap(), Value::Int(4));
    assert_eq!(h.consecutive_failures("caller"), 0);
}

// 4. Nested rules get converted, frozen inputs (ARCH-051).

#[test]
fn nested_rule_inputs_are_converted_and_frozen() {
    let src = "return {
        write_caller = function(x) local t = { a = 1 } return rules.mutate(t) end,
        mutate = function(r) r.a = 2 return r.a end,
        meta_caller = function(x)
            local t = setmetatable({}, { __index = function() return 5 end })
            return rules.peek(t)
        end,
        peek = function(r) return if r.a == nil then 0 else r.a end,
        list_caller = function(x) local l = { 1, 2 } return rules.append(l) end,
        append = function(l) l[3] = 3 return #l end,
        check = function(r) return if getmetatable(r) == nil and r.b == nil then 1 else 0 end,
        extra_caller = function(x)
            local t = setmetatable({ a = 1 }, { __index = { b = 2 } })
            return rules.check(t)
        end,
    }";
    let record_rule = |name: &str, default: i64| {
        RuleSignature::new(
            name,
            &[(
                "r",
                ValueType::record(&[("a", ValueType::optional(ValueType::int()))]),
            )],
            ValueType::int(),
            DefaultRule::constant(Value::Int(default)),
        )
    };
    let sigs = vec![
        int_rule("write_caller", -1),
        record_rule("mutate", 9),
        int_rule("meta_caller", -1),
        record_rule("peek", 8),
        int_rule("list_caller", -1),
        RuleSignature::new(
            "append",
            &[("l", ValueType::list(ValueType::int()))],
            ValueType::int(),
            DefaultRule::constant(Value::Int(7)),
        ),
        int_rule("extra_caller", -1),
        record_rule("check", 6),
    ];
    let mut h = host(&[(FILE, src)], sigs);
    // The callee's write fails: its default is used.
    assert_eq!(h.call("write_caller", &[Value::Int(0)]).unwrap(), Value::Int(9));
    assert_eq!(h.consecutive_failures("mutate"), 1);
    assert_eq!(h.call("list_caller", &[Value::Int(0)]).unwrap(), Value::Int(7));
    assert_eq!(h.consecutive_failures("append"), 1);
    // The caller's metatable cannot supply a field validation saw as nil.
    assert_eq!(h.call("meta_caller", &[Value::Int(0)]).unwrap(), Value::Int(0));
    // Nor reach the callee at all: it sees a fresh table with only the declared fields.
    assert_eq!(h.call("extra_caller", &[Value::Int(0)]).unwrap(), Value::Int(1));
}

// 5. Keys Luau numbers cannot hold exactly (ARCH-055, TBL-040).

fn wide_table() -> Table {
    let schema = Schema::new(vec![
        ColumnDef::scalar("id", ScalarType::int(IntType::U64)).key(),
        ColumnDef::scalar("v", ScalarType::int(IntType::I32)),
    ])
    .unwrap();
    let mut b = TableBuilder::new(&schema);
    assert!(b.push_row(RowInput::new(()).with("id", 1u32).with("v", 10)));
    Table::from_bytes(b.finish(&NoResolver).unwrap().bytes()).unwrap()
}

#[test]
fn keys_beyond_2_pow_53_fail_the_call() {
    let tables: Arc<dyn TableSource> = Arc::new(CompiledTables::new().with("wide", wide_table()));
    let src = "return {
        small = function(x) local r = tables.wide:get(x) return if r then r.v else 0 end,
        get_huge = function(x) return if tables.wide:get(2^60) then 1 else 0 end,
        find_huge = function(x) for _ in tables.wide:find(-2^60) do end return 0 end,
        get_fraction = function(x) return if tables.wide:get(1.5) then 1 else 0 end,
    }";
    let names = ["small", "get_huge", "find_huge", "get_fraction"];
    with_logs(|logs| {
        let mut h = host_with(
            &[(FILE, src)],
            names.iter().map(|n| int_rule(n, -1)).collect(),
            common::options().with_tables(tables),
        );
        assert_eq!(h.call("small", &[Value::Int(1)]).unwrap(), Value::Int(10));
        assert_eq!(h.call("small", &[Value::Int(2)]).unwrap(), Value::Int(0));
        // A fraction is a well-formed key that matches nothing.
        assert_eq!(h.call("get_fraction", &[Value::Int(0)]).unwrap(), Value::Int(0));
        for rule in ["get_huge", "find_huge"] {
            logs.clear();
            assert_eq!(h.call(rule, &[Value::Int(0)]).unwrap(), Value::Int(-1), "{rule}");
            let line = failure_line(logs, rule);
            assert!(line.contains("table key"), "{rule}: {line}");
            assert!(line.contains("2^53"), "{rule}: {line}");
        }
    });
}

// Nits.

#[test]
fn print_output_is_truncated() {
    let src = "return {
        long = function(x) print(string.rep('p', 10000)) return 1 end,
        many = function(x) print(1, 'two', true, nil, string.rep('q', 600)) return 1 end,
        short = function(x) print('hello', 42) return 1 end,
    }";
    let sigs = vec![int_rule("long", -1), int_rule("many", -1), int_rule("short", -1)];
    with_logs(|logs| {
        let mut h = host(&[(FILE, src)], sigs);
        h.call("long", &[Value::Int(0)]).unwrap();
        let line = logs.lines_with(&["cs_script::print"]).pop().unwrap();
        assert_eq!(
            line.matches('p').count() - "cs_script::print".matches('p').count(),
            PRINT_LIMIT
        );
        assert!(line.ends_with(" […]"), "{line}");

        logs.clear();
        h.call("many", &[Value::Int(0)]).unwrap();
        let line = logs.lines_with(&["cs_script::print"]).pop().unwrap();
        assert!(line.contains("1\ttwo\ttrue\tnil\tqqq"), "{line}");
        let printed = line.split("cs_script::print: ").nth(1).unwrap();
        assert_eq!(printed.len(), PRINT_LIMIT + " […]".len());

        logs.clear();
        h.call("short", &[Value::Int(0)]).unwrap();
        let line = logs.lines_with(&["cs_script::print"]).pop().unwrap();
        assert!(line.ends_with("hello\t42"), "{line}");
    });
}

#[test]
fn rule_recursion_is_limited_and_fails_cleanly() {
    let src = "return {
        forever = function(x) return rules.forever(x + 1) end,
        down = function(x) if x <= 0 then return 0 end return rules.down(x - 1) + 1 end,
        ping = function(x) return rules.pong(x) end,
        pong = function(x) return rules.ping(x) end,
    }";
    let sigs = vec![
        int_rule("forever", -1),
        int_rule("down", -2),
        int_rule("ping", -3),
        int_rule("pong", -4),
    ];
    with_logs(|logs| {
        let mut h = host(&[(FILE, src)], sigs);
        // Bounded recursion works, up to the limit.
        assert_eq!(h.call("down", &[Value::Int(10)]).unwrap(), Value::Int(10));
        let limit = i64::from(MAX_RULE_DEPTH);
        assert_eq!(h.call("down", &[Value::Int(limit)]).unwrap(), Value::Int(limit));
        // One more fails the whole call, not just the innermost rule.
        logs.clear();
        assert_eq!(h.call("down", &[Value::Int(limit + 1)]).unwrap(), Value::Int(-2));
        let line = failure_line(logs, "down");
        assert!(line.contains("rule calls nested deeper than 32"), "{line}");
        // Unbounded self- and mutual recursion fail cleanly instead of overflowing the stack.
        for rule in ["forever", "ping"] {
            logs.clear();
            let v = h.call(rule, &[Value::Int(0)]).unwrap();
            assert!(matches!(v, Value::Int(n) if n < 0), "{rule}: {v:?}");
            let line = failure_line(logs, rule);
            assert!(line.contains("nested deeper than"), "{rule}: {line}");
        }
        // Inner rules are not charged for the outer call's depth failure.
        assert_eq!(h.consecutive_failures("pong"), 0);
        // The host keeps working.
        assert_eq!(h.call("down", &[Value::Int(3)]).unwrap(), Value::Int(3));
    });
}

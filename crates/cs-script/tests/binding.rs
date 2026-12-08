//! ARCH-055 binding: chunks return tables of rule functions; unknown and duplicate names fail the load naming
//! file and rule; a rule no chunk returns uses its default; every value kind round-trips; views, rows and
//! inputs are read-only; `rules.<name>` calls other rules; client-side rules (ARCH-054); `[script]`
//! configuration.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::ffi::OsStr;
use std::sync::Arc;

use common::{host, host_with, load, with_logs};
use cs_formats::table::{
    ColumnDef, ColumnType, InputValue, IntType, NoResolver, RowInput, ScalarType, Schema, Table, TableBuilder,
};
use cs_platform::config::Registry;
use cs_script::{
    CallError, CompiledTables, DefaultRule, HostOptions, LoadProblem, MAX_SAFE_INTEGER, RowValue,
    RuleSignature, ScriptConfig, Side, TableSource, Value, ValueType, View, config_keys,
};

fn int_rule(name: &str, default: i64) -> RuleSignature {
    RuleSignature::new(
        name,
        &[("x", ValueType::int())],
        ValueType::int(),
        DefaultRule::constant(Value::Int(default)),
    )
}

#[test]
fn chunks_bind_rules_by_name() {
    let mut h = host(
        &[
            (
                "profile/rules/a.luau",
                "return { double = function(x) return x * 2 end }",
            ),
            (
                "profile/rules/b.luau",
                "local function helper(x) return x + 1 end
                 return { inc = function(x) return helper(x) end }",
            ),
        ],
        vec![int_rule("double", 0), int_rule("inc", 0), int_rule("square", -1)],
    );
    assert!(h.is_scripted("double") && h.is_scripted("inc"));
    assert_eq!(h.call("double", &[Value::Int(21)]).unwrap(), Value::Int(42));
    assert_eq!(h.call("inc", &[Value::Int(1)]).unwrap(), Value::Int(2));
    // A rule no chunk returns uses its default.
    assert!(!h.is_scripted("square"));
    assert_eq!(h.call("square", &[Value::Int(3)]).unwrap(), Value::Int(-1));
}

#[test]
fn unknown_rule_name_fails_naming_file_and_rule() {
    let e = load(
        &[
            (
                "profile/rules/a.luau",
                "return { double = function(x) return x end }",
            ),
            (
                "profile/rules/b.luau",
                "return { tripple = function(x) return x end }",
            ),
        ],
        vec![int_rule("double", 0)],
    )
    .unwrap_err();
    assert_eq!(
        e.problems,
        vec![LoadProblem::UnknownRule {
            file: "profile/rules/b.luau".into(),
            rule: "tripple".into()
        }]
    );
    assert_eq!(
        e.to_string(),
        "profile/rules/b.luau: rule `tripple` is not defined by the schema"
    );
}

#[test]
fn duplicate_rule_fails_naming_both_files_and_the_rule() {
    let e = load(
        &[
            (
                "profile/rules/a.luau",
                "return { double = function(x) return x end }",
            ),
            (
                "profile/rules/b.luau",
                "return { double = function(x) return x * 2 end }",
            ),
        ],
        vec![int_rule("double", 0)],
    )
    .unwrap_err();
    assert_eq!(
        e.to_string(),
        "profile/rules/b.luau: rule `double` is also defined by profile/rules/a.luau"
    );
}

#[test]
fn malformed_chunks_fail_naming_the_file() {
    let sigs = || vec![int_rule("double", 0)];
    let cases = [
        ("return 5", "returned number"),
        ("return nil", "returned nil"),
        ("return { double = 5 }", "rule `double` is number, not a function"),
        ("return { [1] = function() end }", "a rule name must be a string"),
        ("return {", "profile/rules/x.luau"),
        ("error('at load')", "at load"),
    ];
    for (src, needle) in cases {
        let msg = load(&[("profile/rules/x.luau", src)], sigs())
            .unwrap_err()
            .to_string();
        assert!(msg.starts_with("profile/rules/x.luau: "), "{msg}");
        assert!(msg.contains(needle), "{needle}: {msg}");
    }
    // Every problem is reported, not just the first.
    let e = load(
        &[
            (
                "profile/rules/a.luau",
                "return { one = function() end, two = function() end }",
            ),
            ("profile/rules/b.luau", "return 1"),
        ],
        sigs(),
    )
    .unwrap_err();
    assert_eq!(e.problems.len(), 3, "{e}");
}

#[test]
fn invalid_signatures_are_refused() {
    let bad = [
        RuleSignature::new(
            "Bad Name",
            &[],
            ValueType::int(),
            DefaultRule::constant(Value::Int(0)),
        ),
        RuleSignature::new(
            "r",
            &[],
            ValueType::int_range(0, 1 << 60),
            DefaultRule::constant(Value::Int(0)),
        ),
        RuleSignature::new("s", &[], ValueType::Rng, DefaultRule::constant(Value::Nil)),
        RuleSignature::new(
            "t",
            &[("a", ValueType::int()), ("a", ValueType::int())],
            ValueType::int(),
            DefaultRule::constant(Value::Int(0)),
        ),
        RuleSignature::new(
            "u",
            &[],
            ValueType::int_range(5, 1),
            DefaultRule::constant(Value::Int(0)),
        ),
        RuleSignature::new("v", &[], ValueType::int(), DefaultRule::constant(Value::Int(0)))
            .with_outputs(&[]),
    ];
    for sig in bad {
        let name = sig.name.clone();
        let e = load(&[], vec![sig]).unwrap_err();
        assert!(
            matches!(&e.problems[0], LoadProblem::Signature { rule, .. } if *rule == name),
            "{e}"
        );
    }
    let e = load(&[], vec![int_rule("a", 0), int_rule("a", 1)]).unwrap_err();
    assert!(e.to_string().contains("declared twice"), "{e}");
}

/// A small table for row values.
fn items_table() -> Table {
    let schema = Schema::new(vec![
        ColumnDef::scalar("id", ScalarType::int(IntType::U32)).key(),
        ColumnDef::scalar("name", ScalarType::string()),
    ])
    .unwrap();
    let mut b = TableBuilder::new(&schema);
    for (id, name) in [(1u32, "lamp"), (2, "rope")] {
        assert!(b.push_row(RowInput::new(()).with("id", id).with("name", name)));
    }
    Table::from_bytes(b.finish(&NoResolver).unwrap().bytes()).unwrap()
}

#[test]
fn every_value_kind_round_trips() {
    let tables: Arc<dyn TableSource> = Arc::new(CompiledTables::new().with("items", items_table()));
    let row = RowValue::lookup(tables.as_ref(), "items", &[Value::Int(2)]).unwrap();
    let view = View::new([
        ("hp", Value::Int(30)),
        ("name", Value::str("Ash")),
        ("tags", Value::List(vec![Value::str("a")])),
    ]);
    let view_type = ValueType::view(&[
        ("hp", ValueType::int()),
        ("name", ValueType::string()),
        ("tags", ValueType::list(ValueType::string())),
    ]);
    let record_type = ValueType::record(&[
        ("a", ValueType::int()),
        ("b", ValueType::optional(ValueType::string())),
        ("c", ValueType::list(ValueType::real())),
    ]);
    let cases: Vec<(&str, ValueType, Vec<Value>)> = vec![
        (
            "int",
            ValueType::int(),
            vec![
                Value::Int(0),
                Value::Int(-5),
                Value::Int(MAX_SAFE_INTEGER),
                Value::Int(-MAX_SAFE_INTEGER),
            ],
        ),
        (
            "real",
            ValueType::real(),
            vec![Value::Real(0.25), Value::Real(-1e300), Value::Real(3.0)],
        ),
        (
            "bool",
            ValueType::Bool,
            vec![Value::Bool(true), Value::Bool(false)],
        ),
        (
            "string",
            ValueType::string(),
            vec![Value::str(""), Value::str("héllo\0wörld")],
        ),
        ("string_id", ValueType::StringId, vec![Value::str("ui.title")]),
        (
            "enumeration",
            ValueType::enumeration(&["walk", "trot"]),
            vec![Value::enum_name("trot")],
        ),
        (
            "optional",
            ValueType::optional(ValueType::int()),
            vec![Value::Nil, Value::Int(4)],
        ),
        (
            "list",
            ValueType::list(ValueType::list(ValueType::int())),
            vec![
                Value::List(vec![]),
                Value::List(vec![
                    Value::List(vec![Value::Int(1), Value::Int(2)]),
                    Value::List(vec![]),
                ]),
            ],
        ),
        (
            "record",
            record_type,
            vec![
                Value::record([
                    ("a", Value::Int(1)),
                    ("b", Value::str("x")),
                    ("c", Value::List(vec![])),
                ]),
                Value::record([("a", Value::Int(2)), ("c", Value::List(vec![Value::Real(0.5)]))]),
            ],
        ),
        (
            "flags",
            ValueType::flags(&["fly", "swim", "dig"]),
            vec![Value::flags(&[]), Value::flags(&["fly", "dig"])],
        ),
        ("row", ValueType::row("items"), vec![Value::Row(row.clone())]),
        ("view", view_type, vec![Value::View(view.clone())]),
    ];
    let src = format!(
        "return {{ {} }}",
        cases
            .iter()
            .map(|(n, _, _)| format!("{n} = function(v) return v end"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let sigs = cases
        .iter()
        .map(|(n, ty, _)| {
            RuleSignature::new(
                n,
                &[("v", ty.clone())],
                ty.clone(),
                DefaultRule::constant(Value::Nil),
            )
        })
        .collect();
    let mut h = host_with(
        &[("profile/rules/id.luau", src.as_str())],
        sigs,
        common::options().with_tables(tables),
    );
    for (n, _, values) in &cases {
        for v in values {
            assert_eq!(&h.call(n, std::slice::from_ref(v)).unwrap(), v, "{n}");
            assert_eq!(h.consecutive_failures(n), 0, "{n}");
        }
    }
    // A returned row or view is the same object the engine passed in.
    let Value::Row(back) = h.call("row", &[Value::Row(row.clone())]).unwrap() else {
        panic!()
    };
    assert_eq!(back.get("name"), Some(Value::str("rope")));
    let Value::View(back) = h.call("view", &[Value::View(view.clone())]).unwrap() else {
        panic!()
    };
    assert!(back.same_view(&view));
}

#[test]
fn values_built_in_luau_map_to_values() {
    // Values a script builds (not just echoes) follow the same mapping.
    let src = "return {
        build = function()
            return {
                count = 3,
                ratio = 0.5,
                ok = true,
                label = 'x',
                gait = 'trot',
                path = {1, 2, 3},
                moves = { fly = true, swim = false },
                extra = { a = 1 },
            }
        end,
    }";
    let sig = RuleSignature::new("build", &[], ValueType::Bool, DefaultRule::constant(Value::Nil))
        .with_outputs(&[
            ("count", ValueType::int()),
            ("ratio", ValueType::real()),
            ("ok", ValueType::Bool),
            ("label", ValueType::string()),
            ("gait", ValueType::enumeration(&["walk", "trot"])),
            ("path", ValueType::list(ValueType::int())),
            ("moves", ValueType::flags(&["fly", "swim"])),
            (
                "extra",
                ValueType::record(&[
                    ("a", ValueType::int()),
                    ("b", ValueType::optional(ValueType::Bool)),
                ]),
            ),
            ("missing", ValueType::optional(ValueType::int())),
        ]);
    let mut h = host(&[("profile/rules/b.luau", src)], vec![sig]);
    let v = h.call("build", &[]).unwrap();
    assert_eq!(
        v,
        Value::record([
            ("count", Value::Int(3)),
            ("ratio", Value::Real(0.5)),
            ("ok", Value::Bool(true)),
            ("label", Value::str("x")),
            ("gait", Value::enum_name("trot")),
            (
                "path",
                Value::List(vec![Value::Int(1), Value::Int(2), Value::Int(3)])
            ),
            ("moves", Value::flags(&["fly"])),
            ("extra", Value::record([("a", Value::Int(1))])),
        ])
    );
}

#[test]
fn inputs_are_checked_against_the_signature() {
    let mut h = host(&[], vec![int_rule("r", 0)]);
    let err = |h: &mut cs_script::ScriptHost, inputs: &[Value]| h.call("r", inputs).unwrap_err();
    assert!(matches!(err(&mut h, &[]), CallError::BadInput { .. }));
    assert!(matches!(
        err(&mut h, &[Value::str("1")]),
        CallError::BadInput { .. }
    ));
    // An integer input beyond 2^53 is a failed call, not a caller mistake: see
    // `q_1626_direct_inputs_beyond_2_pow_53_fail_the_call`.
    // A real input takes integers; a real does not pass for an integer.
    let half = RuleSignature::new(
        "half",
        &[("x", ValueType::real_range(0.0, 10.0))],
        ValueType::real(),
        DefaultRule::new(|i| Value::Real(i[0].as_real().unwrap_or(0.0) / 2.0)),
    );
    let mut h2 = host(&[], vec![half]);
    assert_eq!(h2.call("half", &[Value::Int(3)]).unwrap(), Value::Real(1.5));
    assert!(h2.call("half", &[Value::Int(11)]).is_err());
    assert!(matches!(
        err(&mut h, &[Value::Real(1.0)]),
        CallError::BadInput { .. }
    ));
    assert_eq!(
        h.call("nope", &[]).unwrap_err(),
        CallError::UnknownRule("nope".into())
    );
}

// ARCH-055, Q-1626: an integer beyond 2^53 that is an input itself (or a list input holding one) is a failed
// call, which counts towards `disable_after`; the default answers.
#[test]
fn q_1626_direct_inputs_beyond_2_pow_53_fail_the_call() {
    let src = "return { r = function(x) return 1 end, l = function(xs) return #xs end }";
    let list_rule = RuleSignature::new(
        "l",
        &[("xs", ValueType::list(ValueType::int()))],
        ValueType::int(),
        DefaultRule::constant(Value::Int(-1)),
    );
    let config = cs_script::ScriptConfig {
        disable_after: 3,
        ..common::config()
    };
    with_logs(|logs| {
        let mut h = host_with(
            &[("profile/rules/r.luau", src)],
            vec![int_rule("r", -1), list_rule],
            HostOptions::default().with_config(config),
        );
        assert_eq!(
            h.call("r", &[Value::Int(MAX_SAFE_INTEGER)]).unwrap(),
            Value::Int(1)
        );
        for (n, x) in [MAX_SAFE_INTEGER + 1, -MAX_SAFE_INTEGER - 1]
            .into_iter()
            .enumerate()
        {
            logs.clear();
            assert_eq!(h.call("r", &[Value::Int(x)]).unwrap(), Value::Int(-1), "{x}");
            assert_eq!(h.consecutive_failures("r") as usize, n + 1, "{x}");
            assert!(!logs.lines_with(&["2^53"]).is_empty(), "{x}: {}", logs.text());
        }
        let big_list = Value::List(vec![Value::Int(1), Value::Int(MAX_SAFE_INTEGER + 1)]);
        assert_eq!(
            h.call("l", std::slice::from_ref(&big_list)).unwrap(),
            Value::Int(-1)
        );
        assert_eq!(h.consecutive_failures("l"), 1);
        // A success resets the count; the third consecutive failure disables the rule.
        assert_eq!(h.call("r", &[Value::Int(0)]).unwrap(), Value::Int(1));
        assert_eq!(h.consecutive_failures("r"), 0);
        for _ in 0..3 {
            assert_eq!(h.call("r", &[Value::Int(i64::MAX)]).unwrap(), Value::Int(-1));
        }
        assert!(h.is_disabled("r"));
    });
}

/// A table whose one row holds `u64`s beyond 2^53 (`big`, `huge`), a list holding one (`wide`) and 2^53 itself
/// (`edge`).
fn wide_table() -> Table {
    let u64_column = |name| ColumnDef::scalar(name, ScalarType::int(IntType::U64)).nullable();
    let schema = Schema::new(vec![
        ColumnDef::scalar("id", ScalarType::int(IntType::U32)).key(),
        u64_column("big"),
        u64_column("huge"),
        ColumnDef::new("wide", ColumnType::list(ScalarType::int(IntType::U64))).nullable(),
        u64_column("edge"),
        ColumnDef::scalar("name", ScalarType::string()),
    ])
    .unwrap();
    let mut b = TableBuilder::new(&schema);
    let beyond = MAX_SAFE_INTEGER as u64 + 1;
    let wide = InputValue::List(vec![1u64.into(), beyond.into()]);
    assert!(
        b.push_row(
            RowInput::new(())
                .with("id", 1u32)
                .with("big", beyond)
                .with("huge", u64::MAX)
                .with("wide", wide)
                .with("edge", MAX_SAFE_INTEGER as u64)
                .with("name", "w")
        )
    );
    Table::from_bytes(b.finish(&NoResolver).unwrap().bytes()).unwrap()
}

// ARCH-055, Q-1626: inside a row, view or record input (and a row from `tables.<name>`), a column or field
// holding an integer beyond 2^53, or a list holding one, is left out: the rule reads `nil` for it, iteration
// skips it, and the call succeeds. A nested record leaves out its own such fields.
#[test]
fn q_1626_rows_views_and_records_leave_out_integers_beyond_2_pow_53() {
    let tables: Arc<dyn TableSource> = Arc::new(CompiledTables::new().with("wide", wide_table()));
    let row = RowValue::lookup(tables.as_ref(), "wide", &[Value::Int(1)]).unwrap();
    let src = "
        local function seen(x)
            local keys = {}
            for k in x do table.insert(keys, k) end
            table.sort(keys)
            return tostring(x.big == nil and x.huge == nil and x.wide == nil and x.edge == 2^53)
                .. ':' .. table.concat(keys, ',')
        end
        return { read = function(v, r, c)
            assert(c.inner.big == nil and c.inner.ok == 1)
            return table.concat({ seen(v), seen(r), seen(tables.wide:get(1)), seen(c) }, '|')
        end }";
    let int = ValueType::int;
    let fields = [
        ("big", int()),
        ("huge", int()),
        ("wide", ValueType::list(int())),
        ("edge", int()),
        ("name", ValueType::string()),
    ];
    let mut record_fields = fields.to_vec();
    record_fields.push(("inner", ValueType::record(&[("big", int()), ("ok", int())])));
    let sig = RuleSignature::new(
        "read",
        &[
            ("v", ValueType::view(&fields)),
            ("r", ValueType::row("wide")),
            ("c", ValueType::record(&record_fields)),
        ],
        ValueType::string(),
        DefaultRule::constant(Value::str("default")),
    );
    let mut h = host_with(
        &[("profile/rules/r.luau", src)],
        vec![sig],
        common::options().with_tables(tables),
    );
    let beyond = Value::Int(MAX_SAFE_INTEGER + 1);
    let values = || {
        [
            ("big", beyond.clone()),
            ("huge", Value::Int(i64::MIN)),
            (
                "wide",
                Value::List(vec![Value::Int(1), Value::Int(-MAX_SAFE_INTEGER - 1)]),
            ),
            ("edge", Value::Int(MAX_SAFE_INTEGER)),
            ("name", Value::str("w")),
        ]
    };
    let view = View::new(values());
    let mut record = values().to_vec();
    record.push((
        "inner",
        Value::record([("big", beyond.clone()), ("ok", Value::Int(1))]),
    ));
    let got = h
        .call(
            "read",
            &[Value::View(view), Value::Row(row), Value::record(record)],
        )
        .unwrap();
    assert_eq!(h.consecutive_failures("read"), 0);
    assert_eq!(
        got,
        Value::str("true:edge,name|true:edge,id,name|true:edge,id,name|true:edge,inner,name")
    );
}

#[test]
fn writes_to_views_rows_and_inputs_fail_the_call() {
    let tables: Arc<dyn TableSource> = Arc::new(CompiledTables::new().with("items", items_table()));
    let row = RowValue::lookup(tables.as_ref(), "items", &[Value::Int(1)]).unwrap();
    let view_type = ValueType::view(&[
        ("hp", ValueType::int()),
        ("stats", ValueType::record(&[("str", ValueType::int())])),
    ]);
    let sig = |name: &str| {
        RuleSignature::new(
            name,
            &[
                ("v", view_type.clone()),
                ("r", ValueType::row("items")),
                ("l", ValueType::list(ValueType::int())),
                ("f", ValueType::flags(&["a"])),
            ],
            ValueType::int(),
            DefaultRule::constant(Value::Int(-1)),
        )
    };
    let writes = [
        ("view_field", "v.hp = 0"),
        ("view_new_field", "v.mana = 1"),
        ("view_nested", "v.stats.str = 99"),
        ("view_rawset", "rawset(v, 'hp', 0)"),
        ("view_meta", "setmetatable(v, {})"),
        ("row_field", "r.name = 'x'"),
        ("list_item", "l[1] = 5"),
        ("list_insert", "table.insert(l, 5)"),
        ("flags_set", "f.a = false"),
        ("table_api", "tables.items.get = nil"),
    ];
    let src = format!(
        "return {{ {} }}",
        writes
            .iter()
            .map(|(n, body)| format!("{n} = function(v, r, l, f) {body} return 1 end"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let inputs = [
        Value::View(View::new([
            ("hp", Value::Int(10)),
            ("stats", Value::record([("str", Value::Int(4))])),
        ])),
        Value::Row(row),
        Value::List(vec![Value::Int(1)]),
        Value::flags(&["a"]),
    ];
    with_logs(|logs| {
        let mut h = host_with(
            &[("profile/rules/w.luau", src.as_str())],
            writes.iter().map(|(n, _)| sig(n)).collect(),
            common::options().with_tables(tables),
        );
        for (n, _) in &writes {
            logs.clear();
            assert_eq!(h.call(n, &inputs).unwrap(), Value::Int(-1), "{n}");
            assert_eq!(
                logs.lines_with(&["rule script failed", n]).len(),
                1,
                "{n}: {}",
                logs.text()
            );
        }
    });
}

#[test]
fn views_and_rows_read_like_tables() {
    let tables: Arc<dyn TableSource> = Arc::new(CompiledTables::new().with("items", items_table()));
    let row = RowValue::lookup(tables.as_ref(), "items", &[Value::Int(1)]).unwrap();
    let src = "return { read = function(v, r)
        local n = 0
        for k, x in v do n += 1 end
        local cols = {}
        for k, x in r do table.insert(cols, k .. '=' .. tostring(x)) end
        table.sort(cols)
        assert(v.missing == nil and r.missing == nil)
        assert(getmetatable(v) ~= nil and type(getmetatable(v)) ~= 'table')
        return v.name .. ':' .. v.tags[2] .. ':' .. n .. ':' .. table.concat(cols, ',') .. ':' .. typeof(v)
    end }";
    let sig = RuleSignature::new(
        "read",
        &[
            (
                "v",
                ValueType::view(&[
                    ("name", ValueType::string()),
                    ("tags", ValueType::list(ValueType::string())),
                ]),
            ),
            ("r", ValueType::row("items")),
        ],
        ValueType::string(),
        DefaultRule::constant(Value::str("default")),
    );
    let mut h = host_with(
        &[("profile/rules/r.luau", src)],
        vec![sig],
        common::options().with_tables(tables),
    );
    let v = View::new([
        ("name", Value::str("Ash")),
        ("tags", Value::List(vec![Value::str("a"), Value::str("b")])),
    ]);
    assert_eq!(
        h.call("read", &[Value::View(v), Value::Row(row)]).unwrap(),
        Value::str("Ash:b:2:id=1,name=lamp:view")
    );
}

#[test]
fn multiple_outputs_are_a_table_keyed_by_output_name() {
    let sig = RuleSignature::new(
        "split",
        &[("x", ValueType::int())],
        ValueType::Bool,
        DefaultRule::constant(Value::record([("q", Value::Int(0)), ("r", Value::Int(0))])),
    )
    .with_outputs(&[("q", ValueType::int()), ("r", ValueType::int_range(0, 9))]);
    let src = "return { split = function(x) if x < 0 then return { q = 1 } end return { q = x // 10, r = x % 10 } end }";
    let mut h = host(&[("profile/rules/s.luau", src)], vec![sig]);
    assert_eq!(
        h.call("split", &[Value::Int(47)]).unwrap(),
        Value::record([("q", Value::Int(4)), ("r", Value::Int(7))])
    );
    // A missing output is invalid: the default is used.
    assert_eq!(
        h.call("split", &[Value::Int(-1)]).unwrap(),
        Value::record([("q", Value::Int(0)), ("r", Value::Int(0))])
    );
    assert_eq!(h.consecutive_failures("split"), 1);
}

#[test]
fn rules_call_other_rules() {
    let src = "return {
        outer = function(x) return rules.inner(x) + rules.fallback(x) end,
        inner = function(x) return x * 10 end,
        broken_caller = function(x) return rules.broken(x) end,
        broken = function(x) error('inner failure') end,
        spinning_caller = function(x) return rules.spin(x) end,
        spin = function(x) while true do end end,
        bad_args = function(x) return rules.inner('nope') end,
    }";
    let sigs = vec![
        int_rule("outer", -1),
        int_rule("inner", -2),
        int_rule("fallback", 5),
        int_rule("broken_caller", -3),
        int_rule("broken", 9),
        int_rule("spinning_caller", -4),
        int_rule("spin", 8),
        int_rule("bad_args", -5),
    ];
    let mut h = host(&[("profile/rules/n.luau", src)], sigs);
    // A scripted rule and a default one.
    assert_eq!(h.call("outer", &[Value::Int(2)]).unwrap(), Value::Int(25));
    // An inner failure falls back to the inner default and counts against the inner rule.
    assert_eq!(h.call("broken_caller", &[Value::Int(0)]).unwrap(), Value::Int(9));
    assert_eq!(h.consecutive_failures("broken"), 1);
    assert_eq!(h.consecutive_failures("broken_caller"), 0);
    // Running over the budget inside fails the whole call: the budget is the outer call's.
    assert_eq!(
        h.call("spinning_caller", &[Value::Int(0)]).unwrap(),
        Value::Int(-4)
    );
    assert_eq!(h.consecutive_failures("spinning_caller"), 1);
    // Wrong inputs to an inner rule are the caller's error.
    assert_eq!(h.call("bad_args", &[Value::Int(0)]).unwrap(), Value::Int(-5));
    assert_eq!(h.consecutive_failures("bad_args"), 1);
}

#[test]
fn client_loads_only_client_side_rules() {
    let src = "return {
        speed = function(x) return x + 1 end,
        damage = function(x) return x * 100 end,
        tooltip = function(x) return rules.damage == nil and 1 or 0 end,
    }";
    let sigs = || {
        vec![
            int_rule("speed", 0).client_side(),
            int_rule("damage", 0),
            int_rule("tooltip", -1).client_side(),
        ]
    };
    let mut client = host_with(
        &[("profile/rules/m.luau", src)],
        sigs(),
        common::options().with_side(Side::Client),
    );
    assert_eq!(client.side(), Side::Client);
    assert_eq!(client.call("speed", &[Value::Int(1)]).unwrap(), Value::Int(2));
    assert_eq!(
        client.call("damage", &[Value::Int(1)]).unwrap_err(),
        CallError::NotOnThisSide("damage".into())
    );
    assert!(!client.is_scripted("damage"));
    assert_eq!(client.call("tooltip", &[Value::Int(1)]).unwrap(), Value::Int(1));

    let mut server = host(&[("profile/rules/m.luau", src)], sigs());
    assert_eq!(server.call("damage", &[Value::Int(1)]).unwrap(), Value::Int(100));
    assert_eq!(server.call("tooltip", &[Value::Int(1)]).unwrap(), Value::Int(0));
    // The client's chunk still may not name unknown rules.
    let e = client_load_error("return { nope = function() end }");
    assert!(e.contains("rule `nope`"), "{e}");
}

fn client_load_error(src: &str) -> String {
    cs_script::ScriptHost::load(
        &[("profile/rules/c.luau", src)],
        vec![int_rule("speed", 0).client_side()],
        common::options().with_side(Side::Client),
    )
    .unwrap_err()
    .to_string()
}

#[test]
fn rule_state_cannot_leak_through_globals() {
    // Chunks run once at load; afterwards the environment is frozen, so rules cannot keep state in
    // globals (ARCH-053).
    let src = "counter = 0
        return { tick = function(x) counter = counter + 1 return counter end }";
    let mut h = host(&[("profile/rules/g.luau", src)], vec![int_rule("tick", -1)]);
    assert_eq!(h.call("tick", &[Value::Int(0)]).unwrap(), Value::Int(-1));
    assert_eq!(h.call("tick", &[Value::Int(0)]).unwrap(), Value::Int(-1));
}

#[test]
fn script_config_keys_and_defaults() {
    assert_eq!(
        ScriptConfig::default(),
        ScriptConfig {
            budget: 1_000_000,
            memory_mb: 16,
            disable_after: 10,
            max_result_bytes: 1024 * 1024,
            time_limit_ms: 50,
            max_retained_bytes: 64 * 1024,
        }
    );
    let registry: Registry = Registry::new(config_keys()).unwrap();
    let env = std::collections::BTreeMap::new();
    let config = registry.load_with_env(Default::default(), &env, &[]).unwrap();
    assert_eq!(
        ScriptConfig::from_config(&config).unwrap(),
        ScriptConfig::default()
    );
    let config = registry
        .load_with_env(
            Default::default(),
            &env,
            &[
                OsStr::new("script.budget=5000"),
                OsStr::new("script.memory_mb=8"),
                OsStr::new("script.disable_after=3"),
                OsStr::new("script.max_result_bytes=4096"),
                OsStr::new("script.time_limit_ms=7"),
                OsStr::new("script.max_retained_bytes=0"),
            ],
        )
        .unwrap();
    assert_eq!(
        ScriptConfig::from_config(&config).unwrap(),
        ScriptConfig {
            budget: 5_000,
            memory_mb: 8,
            disable_after: 3,
            max_result_bytes: 4096,
            time_limit_ms: 7,
            max_retained_bytes: 0,
        }
    );
    // Out-of-range values fail at start-up (ARCH-062).
    for bad in [
        "script.budget=0",
        "script.memory_mb=0",
        "script.disable_after=0",
        "script.max_result_bytes=1023",
        "script.max_result_bytes=1073741825",
        "script.time_limit_ms=0",
        "script.time_limit_ms=60001",
        "script.max_retained_bytes=-1",
        "script.nope=1",
    ] {
        assert!(
            registry
                .load_with_env(Default::default(), &env, &[OsStr::new(bad)])
                .is_err(),
            "{bad}"
        );
    }
    // And the host refuses an invalid configuration built in code.
    let e = cs_script::ScriptHost::load::<&str, &str>(
        &[],
        vec![],
        common::options().with_config(ScriptConfig {
            memory_mb: 0,
            ..ScriptConfig::default()
        }),
    )
    .unwrap_err();
    assert!(e.to_string().contains("memory_mb"), "{e}");
    for (bad, key) in [
        (
            ScriptConfig {
                max_result_bytes: 10,
                ..ScriptConfig::default()
            },
            "max_result_bytes",
        ),
        (
            ScriptConfig {
                time_limit_ms: 0,
                ..ScriptConfig::default()
            },
            "time_limit_ms",
        ),
        (
            ScriptConfig {
                max_retained_bytes: u64::MAX,
                ..ScriptConfig::default()
            },
            "max_retained_bytes",
        ),
    ] {
        let e =
            cs_script::ScriptHost::load::<&str, &str>(&[], vec![], HostOptions::default().with_config(bad))
                .unwrap_err();
        assert!(e.to_string().contains(key), "{e}");
    }
}

//! ARCH-055's value mapping between [`Value`] and Luau values, and the read-only userdata rules see: views,
//! rows, tables and the random source.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mlua::{
    Error as LuaError, Lua, MetaMethod, MultiValue, Result as LuaResult, Table, UserData, UserDataFields,
    UserDataMethods, Value as LuaValue, Variadic,
};

use crate::rng::Rng;
use crate::tables::ScriptTable;
use crate::value::{
    Field, MAX_SAFE_INTEGER, RowValue, Value, ValueType, View, check_decimal_id, check_enum, check_int,
    check_len, check_len_bytes, check_map_key, check_real, check_string_id, first_variant, is_left_out,
    named_entry_type,
};

const READ_ONLY: &str = "attempt to modify a read-only value";

/// The registry key of Luau's own `next`, captured before any script runs (used for `__iter`).
pub(crate) const NEXT_KEY: &str = "cs_script.next";

/// A value's type as Luau's `type` names it (integers are numbers to scripts).
pub(crate) fn luau_type(v: &LuaValue) -> &'static str {
    match v {
        LuaValue::Integer(_) | LuaValue::Number(_) => "number",
        other => other.type_name(),
    }
}

/// A number as an integer: integral and within ±2^53.
fn number_to_int(v: &LuaValue) -> Result<i64, String> {
    match v {
        LuaValue::Integer(i) => {
            if (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(i) {
                Ok(*i)
            } else {
                Err(format!("integer {i} is beyond ±2^53"))
            }
        }
        LuaValue::Number(f) => {
            if !f.is_finite() || f.fract() != 0.0 {
                return Err(format!("{f} is not an integer"));
            }
            #[allow(clippy::cast_precision_loss)] // 2^53 is exact.
            let limit = MAX_SAFE_INTEGER as f64;
            if f.abs() > limit {
                return Err(format!("integer {f} is beyond ±2^53"));
            }
            #[allow(clippy::cast_possible_truncation)] // Integral and within ±2^53.
            Ok(*f as i64)
        }
        other => Err(format!("expected an integer, found {}", luau_type(other))),
    }
}

pub(crate) fn number_to_real(v: &LuaValue) -> Result<f64, String> {
    match v {
        #[allow(clippy::cast_precision_loss)]
        LuaValue::Integer(i) => Ok(*i as f64),
        LuaValue::Number(f) => Ok(*f),
        other => Err(format!("expected a number, found {}", luau_type(other))),
    }
}

/// Whether a number is an integer beyond ±2^53 (as opposed to a fraction or not a number at all).
fn integral_beyond_safe(v: &LuaValue) -> bool {
    match v {
        LuaValue::Integer(i) => !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(i),
        #[allow(clippy::cast_precision_loss)] // 2^53 is exact.
        LuaValue::Number(f) => f.is_finite() && f.fract() == 0.0 && f.abs() > MAX_SAFE_INTEGER as f64,
        _ => false,
    }
}

/// The in-memory cost charged for every value converted out of Luau.
const VALUE_COST: usize = std::mem::size_of::<Value>();

/// What converting one value out of Luau may still cost (ARCH-052, `[script] max_result_bytes`). Every value
/// (each list item, record field and flag included) costs [`VALUE_COST`], and every string its length each
/// time it is copied, so a list holding one large string many times is as expensive as it would be in Rust.
pub(crate) struct Allowance {
    left: usize,
    limit: usize,
}

impl Allowance {
    pub(crate) fn new(limit: usize) -> Self {
        Allowance { left: limit, limit }
    }

    fn exceeded(&self) -> String {
        format!("the value exceeds max_result_bytes ({} bytes)", self.limit)
    }

    fn charge(&mut self, bytes: usize) -> Result<(), String> {
        match self.left.checked_sub(bytes) {
            Some(left) => {
                self.left = left;
                Ok(())
            }
            None => {
                self.left = 0;
                Err(self.exceeded())
            }
        }
    }

    /// Fails without charging if `bytes` is more than what is left.
    fn ensure(&self, bytes: usize) -> Result<(), String> {
        if bytes > self.left {
            Err(self.exceeded())
        } else {
            Ok(())
        }
    }
}

/// Copies a Luau string, charging its length first.
fn lua_string(v: &LuaValue, a: &mut Allowance) -> Result<String, String> {
    match v {
        LuaValue::String(s) => {
            let bytes = s.as_bytes();
            a.charge(bytes.len())?;
            std::str::from_utf8(&bytes)
                .map(str::to_owned)
                .map_err(|_| "string is not valid UTF-8".to_owned())
        }
        other => Err(format!("expected a string, found {}", luau_type(other))),
    }
}

fn lua_table<'a>(v: &'a LuaValue, what: &str) -> Result<&'a Table, String> {
    match v {
        LuaValue::Table(t) => Ok(t),
        other => Err(format!("expected {what}, found {}", luau_type(other))),
    }
}

/// Converts a Luau value to a [`Value`] of the given type, checking it (ARCH-051: type and range) and
/// charging the copy to the allowance (ARCH-052).
pub(crate) fn from_lua(ty: &ValueType, v: &LuaValue, a: &mut Allowance) -> Result<Value, String> {
    if let ValueType::OneOf(variants) = ty {
        let checkpoint = a.left;
        return first_variant(variants, |variant| {
            let result = from_lua(variant, v, a);
            if result.is_err() {
                a.left = checkpoint;
            }
            result
        });
    }
    if let ValueType::NumberOrString { max_len } = ty {
        let ty = match v {
            LuaValue::String(_) => ValueType::string_max(*max_len),
            LuaValue::Integer(_) => ValueType::int(),
            LuaValue::Number(value) if value.fract() == 0.0 => ValueType::int(),
            _ => ValueType::real(),
        };
        return from_lua(&ty, v, a);
    }
    if let ValueType::Optional(inner) = ty {
        return match v {
            LuaValue::Nil => {
                a.charge(VALUE_COST)?;
                Ok(Value::Nil)
            }
            v => from_lua(inner, v, a),
        };
    }
    a.charge(VALUE_COST)?;
    match ty {
        ValueType::Optional(_) => Err("nested optional".into()),
        ValueType::Int { min, max } => {
            let i = number_to_int(v)?;
            check_int(i, *min, *max)?;
            Ok(Value::Int(i))
        }
        ValueType::Real { min, max } => {
            let f = number_to_real(v)?;
            check_real(f, *min, *max)?;
            Ok(Value::Real(f))
        }
        ValueType::Bool => match v {
            LuaValue::Boolean(b) => Ok(Value::Bool(*b)),
            other => Err(format!("expected a boolean, found {}", luau_type(other))),
        },
        ValueType::String { max_len } => {
            // The length cap is checked before copying.
            if let LuaValue::String(s) = v {
                check_len_bytes(s.as_bytes().len(), *max_len)?;
            }
            let s = lua_string(v, a)?;
            check_len(&s, *max_len)?;
            Ok(Value::Str(s))
        }
        ValueType::StringId => {
            let s = lua_string(v, a)?;
            check_string_id(&s)?;
            Ok(Value::Str(s))
        }
        ValueType::DecimalId { min, max } => {
            let s = lua_string(v, a)?;
            check_decimal_id(&s, min, max)?;
            Ok(Value::Str(s))
        }
        ValueType::OneOf(_) => Err("expected an alternative".into()),
        ValueType::NumberOrString { .. } => Err("expected a number or string".into()),
        ValueType::Enum(names) => {
            let s = lua_string(v, a)?;
            check_enum(names, &s)?;
            Ok(Value::Enum(s))
        }
        ValueType::List { item, max_items } => {
            let t = lua_table(v, "a list")?;
            let n = t.raw_len();
            if n > *max_items {
                return Err(format!("{n} items; at most {max_items} allowed"));
            }
            list_from_table(item, t, n, a)
        }
        ValueType::Array { item, len } => {
            let t = lua_table(v, "an array")?;
            let n = t.raw_len();
            if n != *len {
                return Err(format!("{n} items; exactly {len} required"));
            }
            list_from_table(item, t, n, a)
        }
        ValueType::Map { value, max_items } => {
            let t = lua_table(v, "a map table")?;
            map_from_table(t, *max_items, a, |_| Ok(value)).map(Value::Map)
        }
        ValueType::KeyedMap {
            key,
            value,
            max_items,
        } => {
            let t = lua_table(v, "a map table")?;
            map_from_table(t, *max_items, a, |k| {
                check_map_key(key, k).map_err(|e| format!("map key `{k}`: {e}"))?;
                Ok(value)
            })
            .map(Value::Map)
        }
        ValueType::Record(fields) => {
            let t = lua_table(v, "a record table")?;
            Ok(Value::Record(fields_from_table(fields, t, a)?))
        }
        ValueType::Flags(names) => {
            let t = lua_table(v, "a flags table")?;
            let mut set = BTreeSet::new();
            for pair in t.pairs::<LuaValue, LuaValue>() {
                let (k, val) = pair.map_err(|e| e.to_string())?;
                a.charge(VALUE_COST)?;
                let name = lua_string(&k, a).map_err(|e| format!("flag name: {e}"))?;
                if !names.contains(&name) {
                    return Err(format!("unknown flag `{name}`"));
                }
                match val {
                    LuaValue::Boolean(true) => {
                        set.insert(name);
                    }
                    LuaValue::Boolean(false) => {}
                    other => {
                        return Err(format!(
                            "flag `{name}`: expected true, found {}",
                            luau_type(&other)
                        ));
                    }
                }
            }
            Ok(Value::Flags(set))
        }
        ValueType::Row { table } => match v {
            LuaValue::UserData(ud) => {
                let row = ud
                    .borrow::<RowUd>()
                    .map_err(|_| format!("expected a row of table `{table}`"))?;
                if row.0.table_name() != table {
                    return Err(format!(
                        "a row of table `{}`, expected table `{table}`",
                        row.0.table_name()
                    ));
                }
                Ok(Value::Row(row.0.clone()))
            }
            other => Err(format!(
                "expected a row of table `{table}`, found {}",
                luau_type(other)
            )),
        },
        ValueType::NamedMap {
            fields,
            value,
            max_items,
        } if let LuaValue::Table(t) = v => {
            let entries = map_from_table(t, *max_items, a, |k| Ok(named_entry_type(fields, value, k)))?;
            let value = Value::View(View(Arc::new(entries)));
            crate::value::check(ty, &value)?;
            Ok(value)
        }
        ValueType::View(_) | ValueType::OpenView(_) | ValueType::NamedMap { .. } => match v {
            LuaValue::UserData(ud) => {
                let view = ud.borrow::<ViewUd>().map_err(|_| "expected a view".to_owned())?;
                let value = Value::View(view.0.clone());
                crate::value::check(ty, &value)?;
                Ok(value)
            }
            other => Err(format!("expected a view, found {}", luau_type(other))),
        },
        ValueType::Rng => match v {
            LuaValue::UserData(ud) => {
                let rng = ud
                    .borrow::<RngUd>()
                    .map_err(|_| "expected the random source".to_owned())?;
                Ok(Value::Rng(rng.0.clone()))
            }
            other => Err(format!("expected the random source, found {}", luau_type(other))),
        },
    }
}

fn map_from_table<'a>(
    t: &Table,
    max_items: usize,
    a: &mut Allowance,
    entry_type: impl Fn(&str) -> Result<&'a ValueType, String>,
) -> Result<BTreeMap<String, Value>, String> {
    let mut entries = BTreeMap::new();
    for pair in t.pairs::<LuaValue, LuaValue>() {
        let (k, v) = pair.map_err(|e| e.to_string())?;
        if entries.len() >= max_items {
            return Err(format!("more than {max_items} entries"));
        }
        a.charge(VALUE_COST)?;
        let key = lua_string(&k, a).map_err(|e| format!("map key: {e}"))?;
        let value = from_lua(entry_type(&key)?, &v, a).map_err(|e| format!("`{key}`: {e}"))?;
        entries.insert(key, value);
    }
    Ok(entries)
}

/// The items `1..=n` of an array table, which must have no other keys.
fn list_from_table(item: &ValueType, t: &Table, n: usize, a: &mut Allowance) -> Result<Value, String> {
    // Refuse before walking the table if its items alone would exceed the allowance.
    a.ensure(n.saturating_mul(VALUE_COST))?;
    let mut count = 0usize;
    for pair in t.pairs::<LuaValue, LuaValue>() {
        pair.map_err(|e| e.to_string())?;
        count += 1;
        if count > n {
            break;
        }
    }
    if count != n {
        return Err("expected a list (an array from index 1 without other keys)".into());
    }
    let mut out = Vec::with_capacity(n);
    for i in 1..=n {
        let x: LuaValue = t.raw_get(i).map_err(|e| e.to_string())?;
        out.push(from_lua(item, &x, a).map_err(|e| format!("[{i}]: {e}"))?);
    }
    Ok(Value::List(out))
}

fn fields_from_table(
    fields: &[Field],
    t: &Table,
    a: &mut Allowance,
) -> Result<BTreeMap<String, Value>, String> {
    let mut out = BTreeMap::new();
    for pair in t.pairs::<LuaValue, LuaValue>() {
        let (k, _) = pair.map_err(|e| e.to_string())?;
        let name = lua_string(&k, a).map_err(|e| format!("field name: {e}"))?;
        if !fields.iter().any(|(n, _)| *n == name) {
            return Err(format!("unknown field `{name}`"));
        }
    }
    for (name, fty) in fields {
        let x: LuaValue = t.raw_get(name.as_str()).map_err(|e| e.to_string())?;
        if x.is_nil() && !fty.accepts_nil() {
            return Err(format!("missing field `{name}`"));
        }
        a.charge(name.len())?;
        let v = from_lua(fty, &x, a).map_err(|e| format!("`{name}`: {e}"))?;
        if !matches!(v, Value::Nil) {
            out.insert(name.clone(), v);
        }
    }
    Ok(out)
}

/// Converts the values a rule returned to its result (ARCH-055): one value for a single output, or a table
/// keyed by output name for several. The conversion may cost at most `max_bytes` (ARCH-052).
pub(crate) fn result_from_lua(outputs: &[Field], ret: MultiValue, max_bytes: usize) -> Result<Value, String> {
    if ret.len() > 1 {
        return Err(format!("returned {} values; a rule returns one", ret.len()));
    }
    let v = ret.into_iter().next().unwrap_or(LuaValue::Nil);
    let mut a = Allowance::new(max_bytes);
    match outputs {
        [(_, ty)] => from_lua(ty, &v, &mut a),
        _ => {
            let t = lua_table(&v, "a table keyed by output name")?;
            Ok(Value::Record(fields_from_table(outputs, t, &mut a)?))
        }
    }
}

fn frozen(t: Table) -> LuaValue {
    t.set_readonly(true);
    LuaValue::Table(t)
}

/// Converts a [`Value`] to a Luau value. Tables made from lists, records and flags are frozen: inputs are
/// read-only (ARCH-051). An integer beyond ±2^53, or a list holding one, is an error when it is the value
/// itself (a failed call) and left out when it is a record's field or a map's entry (ARCH-055, Q-1626).
pub(crate) fn to_lua(lua: &Lua, v: &Value) -> LuaResult<LuaValue> {
    Ok(match v {
        Value::Nil => LuaValue::Nil,
        Value::Bool(b) => LuaValue::Boolean(*b),
        Value::Int(i) => {
            if !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(i) {
                return Err(LuaError::runtime(format!("integer {i} is beyond ±2^53")));
            }
            #[allow(clippy::cast_precision_loss)] // Within ±2^53.
            LuaValue::Number(*i as f64)
        }
        Value::Real(f) => LuaValue::Number(*f),
        Value::Str(s) | Value::Enum(s) => LuaValue::String(lua.create_string(s)?),
        Value::List(items) => {
            let t = lua.create_table_with_capacity(items.len(), 0)?;
            for (i, x) in items.iter().enumerate() {
                t.raw_set(i + 1, to_lua(lua, x)?)?;
            }
            frozen(t)
        }
        Value::Record(m) | Value::Map(m) => {
            let t = lua.create_table_with_capacity(0, m.len())?;
            for (k, x) in m.iter().filter(|(_, x)| !is_left_out(x)) {
                t.raw_set(k.as_str(), to_lua(lua, x)?)?;
            }
            frozen(t)
        }
        Value::IntMap(m) => {
            let t = lua.create_table_with_capacity(0, m.len())?;
            for (&key, value) in m {
                let key = Value::Int(key);
                if !is_left_out(&key) && !is_left_out(value) {
                    t.raw_set(to_lua(lua, &key)?, to_lua(lua, value)?)?;
                }
            }
            frozen(t)
        }
        Value::Flags(set) => {
            let t = lua.create_table_with_capacity(0, set.len())?;
            for k in set {
                t.raw_set(k.as_str(), true)?;
            }
            frozen(t)
        }
        Value::Row(r) => LuaValue::UserData(lua.create_userdata(RowUd(r.clone()))?),
        Value::View(view) => LuaValue::UserData(lua.create_userdata(ViewUd(view.clone()))?),
        Value::Rng(rng) => LuaValue::UserData(lua.create_userdata(RngUd(rng.clone()))?),
    })
}

/// `(next, snapshot, nil)` for Luau's generalised iteration (`for k, v in view do`).
fn iterate(lua: &Lua, entries: Vec<(String, Value)>) -> LuaResult<(LuaValue, Table, LuaValue)> {
    let t = lua.create_table_with_capacity(0, entries.len())?;
    for (k, v) in entries {
        t.raw_set(k, to_lua(lua, &v)?)?;
    }
    t.set_readonly(true);
    let next: LuaValue = lua.named_registry_value(NEXT_KEY)?;
    Ok((next, t, LuaValue::Nil))
}

fn key_name(key: &LuaValue) -> Option<String> {
    match key {
        LuaValue::String(s) => s.to_str().ok().map(|s| s.to_owned()),
        _ => None,
    }
}

/// A view as rules see it: read by field name, never written.
pub(crate) struct ViewUd(pub View);

impl UserData for ViewUd {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_meta_field(MetaMethod::Type.name(), "view");
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::Index, |lua, this, key: LuaValue| {
            match key_name(&key).and_then(|k| this.0.get(&k).filter(|v| !is_left_out(v)).cloned()) {
                Some(v) => to_lua(lua, &v),
                None => Ok(LuaValue::Nil),
            }
        });
        m.add_meta_method(MetaMethod::NewIndex, |_, _, _: MultiValue| {
            Err::<(), _>(LuaError::runtime(READ_ONLY))
        });
        m.add_meta_method(MetaMethod::Iter, |lua, this, ()| {
            iterate(
                lua,
                this.0
                    .fields()
                    .filter(|(_, v)| !is_left_out(v))
                    .map(|(k, v)| (k.to_owned(), v.clone()))
                    .collect(),
            )
        });
        m.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("view"));
    }
}

/// A table row as rules see it: read by column name, never written.
pub(crate) struct RowUd(pub RowValue);

impl RowUd {
    /// A column's value; a value the mapping leaves out reads as absent (ARCH-055, Q-1626).
    fn cell(&self, column: &str) -> LuaResult<Option<Value>> {
        self.0
            .table
            .cell(self.0.index, column)
            .map(|v| v.filter(|v| !is_left_out(v)))
            .map_err(|e| LuaError::runtime(format!("table `{}`: {e}", self.0.name)))
    }
}

impl UserData for RowUd {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_meta_field(MetaMethod::Type.name(), "row");
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::Index, |lua, this, key: LuaValue| {
            let Some(k) = key_name(&key) else {
                return Ok(LuaValue::Nil);
            };
            match this.cell(&k)? {
                Some(v) => to_lua(lua, &v),
                None => Ok(LuaValue::Nil),
            }
        });
        m.add_meta_method(MetaMethod::NewIndex, |_, _, _: MultiValue| {
            Err::<(), _>(LuaError::runtime(READ_ONLY))
        });
        m.add_meta_method(MetaMethod::Iter, |lua, this, ()| {
            let mut entries = Vec::new();
            for c in this.0.table.columns() {
                if let Some(v) = this.cell(c)? {
                    entries.push((c.clone(), v));
                }
            }
            iterate(lua, entries)
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(format!("row of {}", this.0.table_name()))
        });
    }
}

/// `tables.<name>`: `:get(k1, …)`, `:find(k1, …)` and `:count()` (ARCH-055, TBL-040).
pub(crate) struct TableUd {
    pub name: Arc<str>,
    pub table: Arc<dyn ScriptTable>,
}

/// A key part from a Luau argument: integers, strings and booleans (TBL-004). Fractions and other non-integer
/// numbers match nothing; an integer beyond ±2^53 (for example a `u64` key that Luau numbers cannot hold
/// exactly) is an error, so the call fails instead of silently finding nothing (ARCH-055).
fn key_part(v: &LuaValue) -> LuaResult<Option<Value>> {
    Ok(match v {
        LuaValue::Integer(_) | LuaValue::Number(_) => match number_to_int(v) {
            Ok(i) => Some(Value::Int(i)),
            Err(e) if integral_beyond_safe(v) => {
                return Err(LuaError::runtime(format!("table key: {e}")));
            }
            Err(_) => None,
        },
        LuaValue::String(s) => s.to_str().ok().map(|s| Value::Str(s.to_owned())),
        LuaValue::Boolean(b) => Some(Value::Bool(*b)),
        other => {
            return Err(LuaError::runtime(format!(
                "a key part must be a number, string or boolean, not {}",
                luau_type(other)
            )));
        }
    })
}

fn key_parts(args: &[LuaValue]) -> LuaResult<Option<Vec<Value>>> {
    let mut out = Vec::with_capacity(args.len());
    for a in args {
        match key_part(a)? {
            Some(v) => out.push(v),
            None => return Ok(None),
        }
    }
    Ok(Some(out))
}

impl UserData for TableUd {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_meta_field(MetaMethod::Type.name(), "table");
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("get", |lua, this, args: Variadic<LuaValue>| {
            let parts = this.table.key_parts();
            if args.len() != parts {
                return Err(LuaError::runtime(format!(
                    "tables.{}:get takes the whole key ({parts} part(s)), got {}",
                    this.name,
                    args.len()
                )));
            }
            let Some(key) = key_parts(&args)? else {
                return Ok(LuaValue::Nil);
            };
            match this.table.get(&key) {
                Some(index) => Ok(LuaValue::UserData(lua.create_userdata(RowUd(RowValue {
                    table: Arc::clone(&this.table),
                    name: Arc::clone(&this.name),
                    index,
                }))?)),
                None => Ok(LuaValue::Nil),
            }
        });
        m.add_method("find", |lua, this, args: Variadic<LuaValue>| {
            let parts = this.table.key_parts();
            if args.is_empty() || args.len() > parts {
                return Err(LuaError::runtime(format!(
                    "tables.{}:find takes 1 to {parts} leading key part(s), got {}",
                    this.name,
                    args.len()
                )));
            }
            let rows = match key_parts(&args)? {
                Some(prefix) => RowValue::range(&this.table, &this.name, this.table.find(&prefix)),
                None => Vec::new(),
            };
            let t = lua.create_table_with_capacity(rows.len(), 0)?;
            for (i, r) in rows.into_iter().enumerate() {
                t.raw_set(i + 1, lua.create_userdata(RowUd(r))?)?;
            }
            t.set_readonly(true);
            Ok(t)
        });
        m.add_method("count", |_, this, ()| {
            #[allow(clippy::cast_precision_loss)] // Row counts are far below 2^53.
            Ok(this.table.len() as f64)
        });
        m.add_meta_method(MetaMethod::NewIndex, |_, _, _: MultiValue| {
            Err::<(), _>(LuaError::runtime(READ_ONLY))
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(format!("table {}", this.name))
        });
    }
}

/// A table with no rows, used only to register the row userdata type at load.
#[derive(Debug)]
struct NoRows;

impl ScriptTable for NoRows {
    fn len(&self) -> usize {
        0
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

    fn find(&self, _prefix: &[Value]) -> std::ops::Range<usize> {
        0..0
    }

    fn cell(&self, _row: usize, _column: &str) -> Result<Option<Value>, String> {
        Ok(None)
    }
}

/// Creates one value of each userdata type, so that mlua registers their metatables at load and not during
/// the first call that uses them (which would count as memory that call retained).
pub(crate) fn prime_userdata(lua: &Lua) -> LuaResult<()> {
    let rows: Arc<dyn ScriptTable> = Arc::new(NoRows);
    let name: Arc<str> = Arc::from("");
    lua.create_userdata(ViewUd(View::default()))?;
    lua.create_userdata(RngUd(Rng::seeded(0)))?;
    lua.create_userdata(RowUd(RowValue {
        table: Arc::clone(&rows),
        name: Arc::clone(&name),
        index: 0,
    }))?;
    lua.create_userdata(TableUd { name, table: rows })?;
    Ok(())
}

/// The `rng` input (ARCH-053).
pub(crate) struct RngUd(pub Rng);

impl UserData for RngUd {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_meta_field(MetaMethod::Type.name(), "rng");
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method("int", |_, this, (lo, hi): (LuaValue, LuaValue)| {
            let lo = number_to_int(&lo).map_err(|e| LuaError::runtime(format!("rng:int min: {e}")))?;
            let hi = number_to_int(&hi).map_err(|e| LuaError::runtime(format!("rng:int max: {e}")))?;
            let v = this
                .0
                .int_in(lo, hi)
                .ok_or_else(|| LuaError::runtime(format!("rng:int: empty range {lo}..={hi}")))?;
            #[allow(clippy::cast_precision_loss)] // Within ±2^53.
            Ok(v as f64)
        });
        m.add_method("real", |_, this, ()| Ok(this.0.real()));
        m.add_method("chance", |_, this, p: LuaValue| {
            let p = number_to_real(&p).map_err(|e| LuaError::runtime(format!("rng:chance: {e}")))?;
            Ok(this.0.chance(p))
        });
        m.add_meta_method(MetaMethod::NewIndex, |_, _, _: MultiValue| {
            Err::<(), _>(LuaError::runtime(READ_ONLY))
        });
        m.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("rng"));
    }
}

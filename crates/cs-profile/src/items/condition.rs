//! ISV-081 parsing and evaluation over a caller's item, instance, player and window context.

use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq)]
pub enum Value<'a> {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    Name(&'a str),
    List(Vec<Value<'a>>),
}

impl<'a> Value<'a> {
    /// Convert a combined scalar or a list of scalars for a condition context.
    pub fn from_column(value: cs_formats::table::Value<'a>) -> Option<Self> {
        use cs_formats::table::Value as Column;
        // Compound table values are outside the ISV-081 comparison vocabulary.
        #[allow(unreachable_patterns)]
        Some(match value {
            Column::Null => Self::Null,
            Column::Bool(value) => Self::Bool(value),
            Column::Int(value) => Self::Int(i128::from(value)),
            Column::UInt(value) => Self::Int(i128::from(value)),
            Column::F32(value) => Self::Float(f64::from(value)),
            Column::F64(value) => Self::Float(value),
            Column::Str(name) | Column::Text(name) | Column::Asset(name) | Column::Enum { name, .. } => {
                Self::Name(name)
            }
            Column::Flags(flags) => Self::List(flags.names().map(Self::Name).collect()),
            Column::List(values) => {
                Self::List(values.into_iter().map(Self::from_column).collect::<Option<_>>()?)
            }
            _ => return None,
        })
    }
}

/// A missing value makes its term false. A field with a known null value returns `Some(Value::Null)`.
pub trait Context {
    fn value(&self, field: &str) -> Option<Value<'_>>;

    /// Flag names are profile-defined. Override this when flags are stored as a bitset.
    fn has(&self, field: &str, flag: &str) -> bool {
        matches!(self.value(field), Some(Value::List(flags)) if flags.contains(&Value::Name(flag)))
    }
}

/// Field validation is supplied by the profile and the requirement using the condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    /// A caller-dependent value whose concrete type is determined during evaluation.
    Value,
    Bool,
    Flags,
    Number,
    Name,
    List,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Condition {
    alternatives: Vec<Vec<Term>>,
}

#[derive(Debug, Clone, PartialEq)]
enum Term {
    Constant(bool),
    Predicate(String),
    Compare(String, Op, Operand),
    Has(String, String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    NotIn,
    Overlaps,
}

#[derive(Debug, Clone, PartialEq)]
enum Operand {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    Name(String),
    Field(String, FieldKind),
    List(Vec<Operand>),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("item condition at byte {offset}: {message}")]
pub struct ParseError {
    pub offset: usize,
    pub message: String,
}

impl Condition {
    pub fn parse(text: &str, field: impl Fn(&str) -> Option<FieldKind>) -> Result<Self, ParseError> {
        let mut parser = Parser {
            text,
            offset: 0,
            field,
        };
        let mut alternatives = Vec::new();
        if parser.peek()?.is_some() {
            loop {
                let mut terms = vec![parser.term()?];
                while parser.take("&")? {
                    terms.push(parser.term()?);
                }
                alternatives.push(terms);
                if !parser.take("|")? {
                    break;
                }
            }
        }
        if let Some(token) = parser.peek()? {
            return Err(parser.error(format!("unexpected {token:?}")));
        }
        Ok(Self { alternatives })
    }

    pub fn always(value: bool) -> Self {
        if value {
            Self {
                alternatives: Vec::new(),
            }
        } else {
            Self {
                alternatives: vec![vec![Term::Constant(false)]],
            }
        }
    }

    pub fn evaluate(&self, ctx: &impl Context) -> bool {
        self.alternatives.is_empty()
            || self
                .alternatives
                .iter()
                .any(|terms| terms.iter().all(|term| term.evaluate(ctx)))
    }
}

impl Term {
    fn evaluate(&self, ctx: &impl Context) -> bool {
        match self {
            Self::Constant(value) => *value,
            Self::Predicate(name) => ctx.value(name) == Some(Value::Bool(true)),
            Self::Has(field, flag) => ctx.has(field, flag),
            Self::Compare(field, op, operand) => ctx
                .value(field)
                .zip(operand.resolve(ctx))
                .is_some_and(|(left, right)| compare(&left, *op, &right)),
        }
    }
}

impl Operand {
    fn kind(&self) -> FieldKind {
        match self {
            Self::Null => FieldKind::Value,
            Self::Bool(_) => FieldKind::Bool,
            Self::Float(_) | Self::Int(_) => FieldKind::Number,
            Self::Name(_) => FieldKind::Name,
            Self::Field(_, kind) => *kind,
            Self::List(_) => FieldKind::List,
        }
    }

    fn fits(&self, op: Op, kind: FieldKind) -> bool {
        if op == Op::Overlaps {
            return matches!(kind, FieldKind::Number | FieldKind::Value)
                && (matches!(self, Self::Int(n) if *n >= 0)
                    || matches!(self, Self::Field(_, FieldKind::Number | FieldKind::Value)));
        }
        if matches!(op, Op::In | Op::NotIn) {
            return matches!(self, Self::List(items) if items.iter().all(|item| item.fits(Op::Eq, kind)));
        }
        let actual = self.kind();
        if matches!(op, Op::Lt | Op::Le | Op::Gt | Op::Ge)
            && (matches!(kind, FieldKind::Bool | FieldKind::List | FieldKind::Flags)
                || matches!(actual, FieldKind::Bool | FieldKind::List | FieldKind::Flags))
        {
            return false;
        }
        actual == kind
            || actual == FieldKind::Value
            || kind == FieldKind::Value
            || (kind == FieldKind::Flags && actual == FieldKind::List)
    }

    fn resolve<'a>(&'a self, ctx: &'a impl Context) -> Option<Value<'a>> {
        Some(match self {
            Self::Null => Value::Null,
            Self::Bool(value) => Value::Bool(*value),
            Self::Int(value) => Value::Int(*value),
            Self::Float(value) => Value::Float(*value),
            Self::Name(value) => Value::Name(value),
            Self::Field(field, _) => ctx.value(field)?,
            Self::List(list) => Value::List(
                list.iter()
                    .map(|value| value.resolve(ctx))
                    .collect::<Option<_>>()?,
            ),
        })
    }
}

fn compare(left: &Value<'_>, op: Op, right: &Value<'_>) -> bool {
    use Value::{Bool, Float, Int, List, Name, Null};
    if op == Op::Overlaps {
        return matches!((left, right), (Int(a), Int(b)) if *a >= 0 && *b >= 0 && a & b != 0);
    }
    if *left == Null {
        return op == Op::Eq && *right == Null;
    }
    if *right == Null {
        return op == Op::Ne;
    }
    if let (Op::In | Op::NotIn, List(values)) = (op, right) {
        let found = values.iter().any(|value| compare(left, Op::Eq, value));
        return found == (op == Op::In);
    }

    let order = match (left, right) {
        (Int(a), Int(b)) => Some(a.cmp(b)),
        (Float(a), Float(b)) => a.partial_cmp(b),
        (Int(a), Float(b)) => int_float_order(*a, *b),
        (Float(a), Int(b)) => int_float_order(*b, *a).map(Ordering::reverse),
        (Name(a), Name(b)) => Some(a.cmp(b)),
        (Bool(a), Bool(b)) if matches!(op, Op::Eq | Op::Ne) => Some(a.cmp(b)),
        (List(a), List(b)) if matches!(op, Op::Eq | Op::Ne) => {
            let equal = a.len() == b.len() && a.iter().zip(b).all(|(a, b)| compare(a, Op::Eq, b));
            return equal == (op == Op::Eq);
        }
        _ => None,
    };
    order.is_some_and(|order| match op {
        Op::Eq => order.is_eq(),
        Op::Ne => !order.is_eq(),
        Op::Lt => order.is_lt(),
        Op::Le => !order.is_gt(),
        Op::Gt => order.is_gt(),
        Op::Ge => !order.is_lt(),
        Op::In | Op::NotIn | Op::Overlaps => false,
    })
}

fn int_float_order(integer: i128, float: f64) -> Option<Ordering> {
    // Compare against the truncated float first. Casting the integer to f64 would round large IDs and prices.
    if !float.is_finite() {
        return None;
    }
    if float >= -(i128::MIN as f64) {
        return Some(Ordering::Less);
    }
    if float < i128::MIN as f64 {
        return Some(Ordering::Greater);
    }
    Some(integer.cmp(&(float as i128)).then_with(|| {
        if float.fract() > 0.0 {
            Ordering::Less
        } else if float.fract() < 0.0 {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    }))
}

struct Parser<'a, F> {
    text: &'a str,
    offset: usize,
    field: F,
}

impl<'a, F: Fn(&str) -> Option<FieldKind>> Parser<'a, F> {
    fn error(&self, message: impl Into<String>) -> ParseError {
        ParseError {
            offset: self.offset,
            message: message.into(),
        }
    }

    fn peek(&mut self) -> Result<Option<&'a str>, ParseError> {
        let rest = self.text.get(self.offset..).unwrap_or_default();
        let token = rest.trim_start();
        self.offset += rest.len() - token.len();
        let Some(first) = token.chars().next() else {
            return Ok(None);
        };
        if first.is_ascii_alphanumeric() || matches!(first, '_' | '-' | '+' | '.') {
            let end = token
                .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.')))
                .unwrap_or(token.len());
            return Ok(token.get(..end));
        }
        for punct in ["!=", "<=", ">=", "=", "<", ">", "[", "]", ",", "&", "|"] {
            if token.starts_with(punct) {
                return Ok(Some(punct));
            }
        }
        Err(self.error(format!("unexpected character {first:?}")))
    }

    fn next(&mut self, expected: &str) -> Result<&'a str, ParseError> {
        let token = self
            .peek()?
            .ok_or_else(|| self.error(format!("expected {expected}")))?;
        self.offset += token.len();
        Ok(token)
    }

    fn take(&mut self, token: &str) -> Result<bool, ParseError> {
        if self.peek()? == Some(token) {
            self.offset += token.len();
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn term(&mut self) -> Result<Term, ParseError> {
        let name = self.next("a field or predicate")?;
        if matches!(name, "true" | "false") {
            return Ok(Term::Constant(name == "true"));
        }
        let kind =
            (self.field)(name).ok_or_else(|| self.error(format!("unknown field or predicate {name:?}")))?;
        if matches!(self.peek()?, None | Some("&" | "|")) {
            if kind == FieldKind::Bool {
                return Ok(Term::Predicate(name.into()));
            }
            return Err(self.error(format!("{name:?} requires a comparison")));
        }

        let op = match self.next("an operator")? {
            "=" => Op::Eq,
            "!=" => Op::Ne,
            "<" => Op::Lt,
            "<=" => Op::Le,
            ">" => Op::Gt,
            ">=" => Op::Ge,
            "in" => Op::In,
            "not" if self.take("in")? => Op::NotIn,
            "overlaps" => Op::Overlaps,
            "has" if kind == FieldKind::Flags => {
                let flag = self.next("a flag name")?;
                if !is_name(flag) {
                    return Err(self.error("expected a flag name"));
                }
                return Ok(Term::Has(name.into(), flag.into()));
            }
            op => return Err(self.error(format!("invalid operator {op:?} for {name:?}"))),
        };

        let operand = if self.take("[")? {
            let mut values = Vec::new();
            if !self.take("]")? {
                loop {
                    values.push(self.operand()?);
                    if self.take("]")? {
                        break;
                    }
                    if !self.take(",")? {
                        return Err(self.error("expected ',' or ']'"));
                    }
                }
            }
            Operand::List(values)
        } else {
            if matches!(op, Op::In | Op::NotIn) {
                return Err(self.error("membership requires a bracketed list"));
            }
            self.operand()?
        };
        if !operand.fits(op, kind) {
            return Err(self.error(format!("comparison does not fit the type of {name:?}")));
        }
        Ok(Term::Compare(name.into(), op, operand))
    }

    fn operand(&mut self) -> Result<Operand, ParseError> {
        let token = self.next("a number or name")?;
        if let Ok(integer) = token.parse() {
            return Ok(Operand::Int(integer));
        }
        if token.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.')) {
            return token
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .map(Operand::Float)
                .ok_or_else(|| self.error(format!("invalid number {token:?}")));
        }
        if !is_name(token) {
            return Err(self.error(format!("invalid value {token:?}")));
        }
        Ok(match token {
            "null" => Operand::Null,
            "true" => Operand::Bool(true),
            "false" => Operand::Bool(false),
            name => (self.field)(name).map_or_else(
                || Operand::Name(name.into()),
                |kind| Operand::Field(name.into(), kind),
            ),
        })
    }
}

fn is_name(name: &str) -> bool {
    name.split('.').all(|segment| {
        segment.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && segment
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    })
}

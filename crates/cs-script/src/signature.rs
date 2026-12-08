//! Rule signatures (ARCH-051, ARCH-054): plain data the rule registry hands the host.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use crate::value::{Field, Value, ValueType, validate_fields};

/// A rule's default, implemented in Rust (02-architecture §5.2: the engine ships a default for every rule).
/// It receives the inputs in signature order and returns the output: the single output's value, or a
/// [`Value::Record`] keyed by output name when the rule has several outputs.
#[derive(Clone)]
pub struct DefaultRule(Arc<DefaultFn>);

/// The function behind a [`DefaultRule`].
type DefaultFn = dyn Fn(&[Value]) -> Value + Send + Sync;

impl DefaultRule {
    /// A default computed by `f`.
    pub fn new(f: impl Fn(&[Value]) -> Value + Send + Sync + 'static) -> Self {
        DefaultRule(Arc::new(f))
    }

    /// A default that always returns `value`.
    #[must_use]
    pub fn constant(value: Value) -> Self {
        DefaultRule(Arc::new(move |_| value.clone()))
    }

    /// Runs the default.
    #[must_use]
    pub fn call(&self, inputs: &[Value]) -> Value {
        (self.0)(inputs)
    }
}

impl fmt::Debug for DefaultRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DefaultRule")
    }
}

/// One rule's fixed signature (ARCH-051).
#[derive(Debug, Clone)]
pub struct RuleSignature {
    /// The rule's name, as scripts return it and as `rules.<name>` (lowercase letters, digits and
    /// underscores, starting with a letter).
    pub name: String,
    /// The inputs, in call order.
    pub inputs: Vec<Field>,
    /// The outputs: one, returned as a plain value, or several, returned as a table keyed by output name.
    pub outputs: Vec<Field>,
    /// Whether the client runs this rule too (ARCH-054); the server runs every rule.
    pub client_side: bool,
    /// The default rule used when no script defines the rule, or a script call fails.
    pub default: DefaultRule,
}

impl RuleSignature {
    /// A server-only rule with one output named `result`.
    #[must_use]
    pub fn new(name: &str, inputs: &[(&str, ValueType)], output: ValueType, default: DefaultRule) -> Self {
        RuleSignature {
            name: name.to_owned(),
            inputs: inputs.iter().map(|(n, t)| ((*n).to_owned(), t.clone())).collect(),
            outputs: vec![("result".to_owned(), output)],
            client_side: false,
            default,
        }
    }

    /// Replaces the outputs with several named ones.
    #[must_use]
    pub fn with_outputs(mut self, outputs: &[(&str, ValueType)]) -> Self {
        self.outputs = outputs
            .iter()
            .map(|(n, t)| ((*n).to_owned(), t.clone()))
            .collect();
        self
    }

    /// Marks the rule as client-side (ARCH-054).
    #[must_use]
    pub fn client_side(mut self) -> Self {
        self.client_side = true;
        self
    }

    /// The type a call returns: the single output's type, or a record of the outputs.
    #[must_use]
    pub fn result_type(&self) -> ValueType {
        match self.outputs.as_slice() {
            [(_, ty)] => ty.clone(),
            outputs => ValueType::Record(outputs.to_vec()),
        }
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if !is_valid_rule_name(&self.name) {
            return Err("invalid rule name".into());
        }
        validate_fields(&self.inputs, false).map_err(|e| format!("input {e}"))?;
        if self.outputs.is_empty() {
            return Err("a rule has at least one output".into());
        }
        validate_fields(&self.outputs, true).map_err(|e| format!("output {e}"))?;
        Ok(())
    }
}

/// Whether `name` can name a rule: `[a-z][a-z0-9_]*`, at most 64 bytes.
#[must_use]
pub fn is_valid_rule_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 64
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Which program loads the rules (ARCH-054).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Side {
    /// The server: every rule.
    #[default]
    Server,
    /// The client: only rules marked client-side. Script entries for other rules are ignored, and calling
    /// one is an error.
    Client,
}

impl Side {
    /// Whether this side runs a rule.
    #[must_use]
    pub fn runs(self, sig: &RuleSignature) -> bool {
        match self {
            Side::Server => true,
            Side::Client => sig.client_side,
        }
    }
}

/// Checks a whole set of signatures: each valid, names unique.
pub(crate) fn validate_all(signatures: &[RuleSignature]) -> Vec<(String, String)> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for s in signatures {
        if let Err(e) = s.validate() {
            out.push((s.name.clone(), e));
        }
        if !seen.insert(s.name.as_str()) {
            out.push((s.name.clone(), "declared twice".into()));
        }
    }
    out
}

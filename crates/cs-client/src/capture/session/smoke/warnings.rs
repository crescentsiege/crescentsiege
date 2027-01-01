//! Warnings that fail a run where they happen: TST-042's step failures (Q-1534), and, in every test run, a text that
//! kept a placeholder the formatter could not fill or a malformed one (STR-013, TST-057).

use std::{
    cell::Cell,
    collections::BTreeMap,
    fmt,
    fs::File,
    io,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};

use serde::Serialize;
use serde_json::{Value as Json, json};
use tracing::{Dispatch, Event, Level, Metadata, Subscriber, field};
use tracing_subscriber::{EnvFilter, Layer, filter, layer::Context, prelude::*};

use super::Reading;

const RULE_HOST: &str = "cs_script::host";
const FRONT_ROLES: &str = "cs_client::front::roles";
const SETTINGS: &str = "cs_client::settings::window";
/// The formatter, whose two warnings name a placeholder it could not fill and a text's malformed ones (STR-013).
const FORMAT: &str = "cs_formats::strings::format";
/// The kind of a raw placeholder that is malformed (STR-010) rather than unfilled.
const MALFORMED: &str = "malformed";

thread_local! {
    /// The run time of the replay driving on this thread, for the raw placeholders seen at it.
    static RUN_TIME: Cell<Option<f64>> = const { Cell::new(None) };
}

/// Marks the run time of the replay driving on this thread, which a raw placeholder seen at it carries, until dropped.
pub(in crate::capture) struct RunTime(());

impl RunTime {
    pub(in crate::capture) fn start() -> Self {
        Self(())
    }

    pub(in crate::capture) fn at(&self, seconds: f64) {
        RUN_TIME.with(|time| time.set(Some(seconds)));
    }
}

impl Drop for RunTime {
    fn drop(&mut self) {
        RUN_TIME.with(|time| time.set(None));
    }
}

/// What a [`Warnings`] layer collects.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Watched {
    /// TST-042's step failures: rule script fallbacks and unresolved control paths (Q-1534), and raw placeholders
    /// (TST-057).
    #[default]
    Steps,
    /// Raw placeholders alone, which fail a capture, a sequence's rows, a session or a two-player step (STR-013,
    /// TST-057).
    RawPlaceholders,
}

impl Watched {
    fn accepts(self, meta: &Metadata<'_>) -> bool {
        if *meta.level() != Level::WARN || meta.module_path() != Some(meta.target()) {
            return false;
        }
        let has = |name| meta.fields().field(name).is_some();
        match (self, meta.target()) {
            (Self::Steps, RULE_HOST) => has("rule"),
            (Self::Steps, FRONT_ROLES) => has("window") && has("role") && has("path"),
            (Self::Steps, SETTINGS) => has("window") && has("layout") && has("path"),
            (_, FORMAT) => has("placeholder") && has("text"),
            _ => false,
        }
    }
}

#[derive(Clone, Default)]
pub(in crate::capture) struct Warnings {
    pending: Arc<Mutex<StepWarnings>>,
    watched: Watched,
}

impl Warnings {
    /// The layer of a capture, sequence, session or two-player run, which collects raw placeholders only (STR-013,
    /// TST-057).
    pub(in crate::capture) fn raw_placeholders() -> Self {
        Self {
            watched: Watched::RawPlaceholders,
            ..Self::default()
        }
    }

    pub(super) fn dispatch(&self, dir: &Path) -> io::Result<Dispatch> {
        let log = File::create(dir.join("smoke.log"))?;
        let file = tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_thread_names(true)
            .with_writer(Mutex::new(log))
            .with_filter(filter::LevelFilter::WARN);
        let console = std::env::var("CS_CAPTURE_LOG")
            .or_else(|_| std::env::var("RUST_LOG"))
            .ok()
            .and_then(|directive| EnvFilter::try_new(directive).ok())
            .map(|filter| {
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(io::stderr)
                    .with_filter(filter)
            });
        let watched = self.watched;
        Ok(Dispatch::new(
            tracing_subscriber::registry()
                .with(
                    self.clone()
                        .with_filter(filter::filter_fn(move |meta| watched.accepts(meta))),
                )
                .with(file)
                .with(console),
        ))
    }

    /// The dispatch a capture or sequence run sets on its thread: this layer, and the console log `CS_CAPTURE_LOG`
    /// asks for, as the client's own log writes it (level `info`, then the variable's directives), since the run's
    /// events on this thread no longer reach the process's log.
    pub(in crate::capture) fn run_dispatch(&self) -> Dispatch {
        let console = std::env::var("CS_CAPTURE_LOG")
            .ok()
            .and_then(|directive| EnvFilter::try_new(format!("info,{directive}")).ok())
            .map(|filter| {
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(io::stderr)
                    .with_filter(filter)
            });
        let watched = self.watched;
        Dispatch::new(
            tracing_subscriber::registry()
                .with(
                    self.clone()
                        .with_filter(filter::filter_fn(move |meta| watched.accepts(meta))),
                )
                .with(console),
        )
    }

    fn lock(&self) -> MutexGuard<'_, StepWarnings> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn pending(&self) -> bool {
        !self.lock().is_empty()
    }

    /// Frame capture is part of the current step. Drain under the same lock used to record
    /// events, so a warning from another thread belongs to exactly one step.
    pub(super) fn finish_step(&self, capture: impl FnOnce()) -> StepWarnings {
        let mut pending = self.lock();
        if !pending.is_empty() {
            drop(pending);
            capture();
            pending = self.lock();
        }
        std::mem::take(&mut *pending)
    }

    /// Puts warnings taken with [`Warnings::finish_step`] back, for the step they belong to: one that pauses while
    /// another step runs on its session.
    pub(super) fn restore(&self, warnings: StepWarnings) {
        let mut pending = self.lock();
        for (key, count) in warnings.rules {
            *pending.rules.entry(key).or_default() += count;
        }
        let later = std::mem::replace(&mut pending.paths, warnings.paths);
        pending.paths.extend(later);
        let later = std::mem::replace(&mut pending.placeholders, warnings.placeholders);
        merge(&mut pending.placeholders, later);
    }

    /// Runs `run`, one capture, session or play of a sequence, and returns what it gave with the raw placeholders it
    /// left, in the order it first formatted them (STR-013, TST-057). What the layer held from before is no run's, and
    /// is dropped.
    pub(in crate::capture) fn watch<R>(&self, run: impl FnOnce() -> R) -> (R, Vec<RawPlaceholder>) {
        *self.lock() = StepWarnings::default();
        let result = run();
        let found = std::mem::take(&mut *self.lock()).placeholders;
        (result, found)
    }
}

impl<S: Subscriber> Layer<S> for Warnings {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut pending = self.lock();
        let mut fields = Fields::default();
        event.record(&mut fields);
        if let Some(rule) = fields.rule {
            // The host puts the reason in the message. The target, level and rule field
            // identify the fallback, including the host's invalid-distance warning.
            let message = fields.message.unwrap_or_default();
            let reason = message
                .strip_prefix("rule script failed (")
                .and_then(|message| message.strip_suffix("); using the default rule"))
                .unwrap_or(&message);
            *pending.rules.entry((rule, reason.to_owned())).or_default() += 1;
        } else if let (Some(window), Some(path)) = (fields.window, fields.path) {
            pending.paths.push(UnresolvedPath {
                window,
                role: fields.role,
                layout: fields.layout,
                path,
            });
        } else if let Some(placeholder) = fields.placeholder {
            // STR-013: a placeholder the text's argument could not fill, or, with no argument, a malformed one.
            pending.add(RawPlaceholder {
                kind: fields.kind.unwrap_or_else(|| {
                    if fields.argument.is_some() {
                        "none"
                    } else {
                        MALFORMED
                    }
                    .to_owned()
                }),
                argument: fields.argument,
                placeholder,
                string_id: fields.string_id,
                text: fields.text.unwrap_or_default(),
                run_time: RUN_TIME.with(Cell::get),
                count: 1,
            });
        }
    }
}

#[derive(Default)]
struct Fields {
    rule: Option<String>,
    message: Option<String>,
    window: Option<String>,
    role: Option<String>,
    layout: Option<String>,
    path: Option<String>,
    argument: Option<String>,
    placeholder: Option<String>,
    kind: Option<String>,
    string_id: Option<String>,
    text: Option<String>,
}

impl field::Visit for Fields {
    fn record_str(&mut self, field: &field::Field, value: &str) {
        let slot = match field.name() {
            "rule" => &mut self.rule,
            "message" => &mut self.message,
            "window" => &mut self.window,
            "role" => &mut self.role,
            "layout" => &mut self.layout,
            "path" => &mut self.path,
            "argument" => &mut self.argument,
            "placeholder" => &mut self.placeholder,
            "kind" => &mut self.kind,
            "string_id" => &mut self.string_id,
            "text" => &mut self.text,
            _ => return,
        };
        *slot = Some(value.to_owned());
    }

    fn record_debug(&mut self, field: &field::Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.message = Some(format!("{value:?}"));
        }
    }
}

#[derive(Default)]
pub(super) struct StepWarnings {
    rules: BTreeMap<(String, String), usize>,
    paths: Vec<UnresolvedPath>,
    placeholders: Vec<RawPlaceholder>,
}

impl StepWarnings {
    fn is_empty(&self) -> bool {
        self.rules.is_empty() && self.paths.is_empty() && self.placeholders.is_empty()
    }

    fn add(&mut self, seen: RawPlaceholder) {
        count_in(&mut self.placeholders, seen);
    }

    /// The raw placeholders of the step, for a session that keeps no [`Reading`] (TST-056's two players).
    pub(super) fn raw_placeholders(self) -> Vec<RawPlaceholder> {
        self.placeholders
    }

    pub(super) fn apply(self, reading: &mut Reading) {
        if self.is_empty() {
            return;
        }
        reading.passed = false;
        if !reading.measured.is_object() {
            reading.measured = json!({"result": std::mem::take(&mut reading.measured)});
        }
        if let Some(measured) = reading.measured.as_object_mut() {
            if !self.rules.is_empty() {
                let rules: Vec<_> = self
                    .rules
                    .into_iter()
                    .map(|((rule, reason), count)| json!({"rule": rule, "reason": reason, "count": count}))
                    .collect();
                measured.insert("rule_fallbacks".into(), Json::Array(rules));
            }
            if !self.paths.is_empty() {
                measured.insert("unresolved_paths".into(), json!(self.paths));
            }
            if !self.placeholders.is_empty() {
                measured.insert("raw_placeholders".into(), json!(self.placeholders));
            }
        }
    }
}

#[derive(Serialize)]
struct UnresolvedPath {
    window: String,
    /// The front-end role whose path did not resolve; none for a settings window's control (SET-041).
    role: Option<String>,
    /// The layout a settings window's control path was looked up in (SET-041, LAY-030).
    #[serde(skip_serializing_if = "Option::is_none")]
    layout: Option<String>,
    path: String,
}

/// A text that kept a placeholder the formatter could not fill, or a malformed one (STR-013), counted over a run.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(in crate::capture) struct RawPlaceholder {
    /// The slot's argument; none for a malformed placeholder.
    #[serde(skip_serializing_if = "Option::is_none")]
    argument: Option<String>,
    /// The placeholder as the text shows it; for a malformed one, the text's first.
    placeholder: String,
    /// The kind of value the argument had (`text`, `int`, ...), `none` when it was missing, or `malformed`.
    kind: String,
    /// The string whose text it is, where the code that formatted it names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    string_id: Option<String>,
    text: String,
    /// The replay's run time in seconds when the run first formatted it, where a replay was driving.
    #[serde(skip_serializing_if = "Option::is_none")]
    run_time: Option<f64>,
    /// How many times the run formatted it.
    count: usize,
}

impl RawPlaceholder {
    fn same(&self, other: &Self) -> bool {
        (
            &self.argument,
            &self.placeholder,
            &self.kind,
            &self.string_id,
            &self.text,
        ) == (
            &other.argument,
            &other.placeholder,
            &other.kind,
            &other.string_id,
            &other.text,
        )
    }
}

impl fmt::Display for RawPlaceholder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.argument, self.kind.as_str()) {
            (Some(argument), "none") => write!(f, "{} (argument {argument}, missing)", self.placeholder)?,
            (Some(argument), kind) => write!(f, "{} (argument {argument}, given {kind})", self.placeholder)?,
            (None, _) => write!(f, "{} (malformed)", self.placeholder)?,
        }
        match &self.string_id {
            Some(id) => write!(f, " in string {id}")?,
            None => {
                // A long text is cut to its first characters, which find it.
                const SHOWN: usize = 60;
                let mut text = self.text.clone();
                if let Some((end, _)) = self.text.char_indices().nth(SHOWN) {
                    text.truncate(end);
                    text.push('…');
                }
                write!(f, " in text {text:?}")?;
            }
        }
        if let Some(seconds) = self.run_time {
            write!(f, " at {seconds:.3} s")?;
        }
        if self.count > 1 {
            write!(f, ", {} times", self.count)?;
        }
        Ok(())
    }
}

/// Counts `seen` in `into` with an earlier sighting of the same placeholder in the same text, which keeps its run time.
fn count_in(into: &mut Vec<RawPlaceholder>, seen: RawPlaceholder) {
    match into.iter_mut().find(|known| known.same(&seen)) {
        Some(known) => known.count += seen.count,
        None => into.push(seen),
    }
}

/// Adds the raw placeholders a later run `found` to those of earlier runs, `into` (STR-013).
pub(in crate::capture) fn merge(into: &mut Vec<RawPlaceholder>, found: Vec<RawPlaceholder>) {
    for seen in found {
        count_in(into, seen);
    }
}

/// A step's measured values with the raw placeholders `found` in it (TST-057): `raw_placeholders` beside the values of
/// an object, else beside them as `result`; the values alone without any.
pub(in crate::capture) fn measured_with(measured: Json, found: &[RawPlaceholder]) -> Json {
    if found.is_empty() {
        return measured;
    }
    let mut measured = match measured {
        Json::Object(_) => measured,
        Json::Null => json!({}),
        other => json!({"result": other}),
    };
    if let Some(object) = measured.as_object_mut() {
        object.insert("raw_placeholders".into(), json!(found));
    }
    measured
}

/// Why a run that left raw placeholders fails (STR-013, TST-057): each of them, in the order the run first formatted
/// them.
pub(in crate::capture) fn reason(found: &[RawPlaceholder]) -> String {
    let each: Vec<_> = found.iter().map(ToString::to_string).collect();
    format!(
        "raw placeholder{} (STR-013): {}",
        if found.len() == 1 { "" } else { "s" },
        each.join("; ")
    )
}

// The module is compiled only with the `dev` feature, and so are these tests.
#[cfg(test)]
mod tests {
    use serde_json::json;
    use tracing::{
        Event, Level, Metadata,
        callsite::{DefaultCallsite, Identifier},
        field::{FieldSet, Value, display},
        metadata::Kind,
    };

    use super::{FRONT_ROLES, RULE_HOST, Reading, RunTime, SETTINGS, Warnings, measured_with, reason};

    /// Emits one event from a synthetic callsite, as `tracing`'s macros do, so the target and module path can
    /// be those of the real emitters (`module_path` is `None` for an event whose module is unknown).
    macro_rules! emit {
        ($level:expr, $target:expr, $module:expr, [$($name:literal = $value:expr),* $(,)?]) => {{
            static CALLSITE: DefaultCallsite = DefaultCallsite::new(&META);
            static META: Metadata<'static> = Metadata::new(
                "event",
                $target,
                $level,
                Some(file!()),
                Some(line!()),
                $module,
                FieldSet::new(&[$($name),*], Identifier(&CALLSITE)),
                Kind::EVENT,
            );
            tracing::dispatcher::get_default(|dispatch| {
                if dispatch.enabled(&META) {
                    dispatch.event(&Event::new(
                        &META,
                        &META.fields().value_set_all(&[$(Some(&$value as &dyn Value)),*]),
                    ));
                }
            });
        }};
    }

    fn rule_fallback(rule: &str) {
        emit!(
            Level::WARN,
            RULE_HOST,
            Some(RULE_HOST),
            [
                "message" = display("rule script failed (boom); using the default rule"),
                "rule" = rule,
                "consecutive_failures" = 1_u64,
            ]
        );
    }

    // TST-042, Q-1534: a rule script that falls back to its default rule, and a front-end control path that
    // did not resolve, fail the step where they happened and name the rule or path.
    #[test]
    fn q1534_tst_042_rule_fallbacks_and_unresolved_paths_fail_the_step() {
        let dir = tempfile::tempdir().unwrap();
        let warnings = Warnings::default();
        let dispatch = warnings.dispatch(dir.path()).unwrap();
        tracing::dispatcher::with_default(&dispatch, || {
            rule_fallback("skill_timing");
            rule_fallback("skill_timing");
            emit!(
                Level::WARN,
                RULE_HOST,
                Some(RULE_HOST),
                [
                    "message" = display("expected a numeric distance; using the default rule"),
                    "rule" = "attack_distance",
                ]
            );
            emit!(
                Level::WARN,
                FRONT_ROLES,
                Some(FRONT_ROLES),
                [
                    "message" = display("front-end control path did not resolve"),
                    "window" = "login",
                    "role" = "server_list",
                    "path" = "group/list",
                ]
            );
            emit!(
                Level::WARN,
                SETTINGS,
                Some(SETTINGS),
                [
                    "message" = display("unresolved settings control"),
                    "window" = "options",
                    "layout" = "ui/options.cslayout",
                    "path" = "video/apply",
                ]
            );
        });
        assert!(warnings.pending());
        let mut captured = false;
        let step = warnings.finish_step(|| captured = true);
        assert!(captured, "a failing step saves a frame");
        assert!(!warnings.pending(), "the step drained its warnings");

        let mut reading = Reading::new(true, json!(3));
        step.apply(&mut reading);
        assert!(!reading.passed);
        assert_eq!(
            reading.measured,
            json!({
                "result": 3,
                "rule_fallbacks": [
                    {
                        "rule": "attack_distance",
                        "reason": "expected a numeric distance; using the default rule",
                        "count": 1,
                    },
                    {"rule": "skill_timing", "reason": "boom", "count": 2},
                ],
                "unresolved_paths": [
                    {"window": "login", "role": "server_list", "path": "group/list"},
                    {"window": "options", "role": null, "layout": "ui/options.cslayout", "path": "video/apply"},
                ],
            })
        );

        // The next step starts clean: an earlier step's warnings do not fail it.
        let mut captured = false;
        let next = warnings.finish_step(|| captured = true);
        assert!(!captured);
        let mut reading = Reading::new(true, json!({"distance": 1}));
        next.apply(&mut reading);
        assert!(reading.passed);
        assert_eq!(reading.measured, json!({"distance": 1}));
    }

    // TST-042, GST-012, Q-1662: the step sees every front-end role that did not resolve, not only a window's
    // first, and a conditional role whose condition does not hold is not reported.
    #[test]
    fn q1662_tst_042_every_unresolved_front_role_fails_the_step() {
        // The front-end role warning is shared with other tests (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::q1662_tst_042_every_unresolved_front_role_fails_the_step"
        )) {
            return;
        }
        use cs_profile::{
            Profile,
            engine::{engine_tables, front::RoleCondition, profile_schema},
        };
        use cs_ui::{placement::UiScale, tree::UiTree};

        use crate::front::roles::ControlRoles;

        let layout = cs_formats::layout::read(
            b"format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
              [[root.children]]\nkind='window'\nid='panel_account'\nrect=[0,0,50,50]\n\
              [[root.children.children]]\nkind='button'\nid='submit'\nrect=[0,0,10,10]\n",
        )
        .unwrap();
        let tree = UiTree::new(&layout.root, UiScale::default());
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let mut roles = ControlRoles::default();
        let dir = tempfile::tempdir().unwrap();
        let warnings = Warnings::default();
        let dispatch = warnings.dispatch(dir.path()).unwrap();
        tracing::dispatcher::with_default(&dispatch, || {
            for _ in 0..2 {
                for role in ["submit", "quit", "options", "homepage", "register"] {
                    roles.resolve(&profile, "login", &tree, role, |condition| {
                        condition == RoleCondition::Registration
                    });
                }
            }
        });
        let mut reading = Reading::new(true, json!(null));
        warnings.finish_step(|| {}).apply(&mut reading);
        assert!(!reading.passed);
        assert_eq!(
            reading.measured["unresolved_paths"],
            json!([
                {"window": "login", "role": "quit", "path": "panel_account/quit"},
                {"window": "login", "role": "options", "path": "panel_account/options"},
                {"window": "login", "role": "register", "path": "panel_account/register"},
            ])
        );
    }

    // TST-042, Q-1534: only those warnings fail a step: not other levels, other fields, other targets, or an
    // event from another module that borrows the emitter's target.
    #[test]
    fn q1534_tst_042_other_events_do_not_fail_the_step() {
        let dir = tempfile::tempdir().unwrap();
        let warnings = Warnings::default();
        let dispatch = warnings.dispatch(dir.path()).unwrap();
        tracing::dispatcher::with_default(&dispatch, || {
            emit!(
                Level::INFO,
                RULE_HOST,
                Some(RULE_HOST),
                [
                    "message" = display("rule script failed (boom); using the default rule"),
                    "rule" = "skill_timing",
                ]
            );
            emit!(
                Level::ERROR,
                RULE_HOST,
                Some(RULE_HOST),
                ["message" = display("rule disabled"), "rule" = "skill_timing",]
            );
            emit!(
                Level::WARN,
                RULE_HOST,
                Some("cs_client::world"),
                [
                    "message" = display("rule script failed (boom); using the default rule"),
                    "rule" = "skill_timing",
                ]
            );
            emit!(
                Level::WARN,
                RULE_HOST,
                None,
                [
                    "message" = display("rule script failed (boom); using the default rule"),
                    "rule" = "skill_timing",
                ]
            );
            emit!(
                Level::WARN,
                RULE_HOST,
                Some(RULE_HOST),
                ["message" = display("rule host busy")]
            );
            emit!(
                Level::WARN,
                FRONT_ROLES,
                Some(FRONT_ROLES),
                [
                    "message" = display("front-end control path did not resolve"),
                    "window" = "login",
                    "role" = "server_list",
                ]
            );
            emit!(
                Level::WARN,
                SETTINGS,
                Some(SETTINGS),
                [
                    "message" = display("settings change failed"),
                    "error" = display("read-only"),
                ]
            );
            emit!(
                Level::WARN,
                SETTINGS,
                Some(SETTINGS),
                [
                    "message" = display("settings message posted before strings loaded"),
                    "role" = "notice",
                ]
            );
            emit!(
                Level::WARN,
                "cs_client::hud",
                Some("cs_client::hud"),
                [
                    "message" = display("unresolved control"),
                    "window" = "hud",
                    "role" = "gauge",
                    "path" = "gauge.3",
                    "rule" = "skill_timing",
                ]
            );
        });
        assert!(!warnings.pending());
        let mut captured = false;
        let step = warnings.finish_step(|| captured = true);
        assert!(!captured);
        let mut reading = Reading::new(true, json!(null));
        step.apply(&mut reading);
        assert!(reading.passed);
        assert_eq!(reading.measured, json!(null));
    }

    // TST-057, STR-013: a capture, sequence or session run's watch collects each text that kept a placeholder the
    // formatter could not fill, and each text with malformed ones, once per placeholder and text with its count, the
    // string's id where the caller names it, and the replay's run time when the run first formatted it. A rule fallback
    // is not its concern, and a run that fills every placeholder leaves none.
    #[test]
    fn tst_057_str_013_a_run_collects_its_raw_placeholders() {
        // The formatter's warnings are reached by other tests too (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::tst_057_str_013_a_run_collects_its_raw_placeholders"
        )) {
            return;
        }
        use cs_formats::strings::format::{Formatter, Value as Argument};

        let en = Formatter::new("en");
        let arrows = |argument| {
            en.format_text("hud.synthetic.arrows", "{count:int} arrows left", |_| {
                Some(argument)
            })
        };
        let warnings = Warnings::raw_placeholders();
        let dispatch = warnings.run_dispatch();
        let (ran, found) = tracing::dispatcher::with_default(&dispatch, || {
            warnings.watch(|| {
                let time = RunTime::start();
                time.at(1.5);
                for _ in 0..2 {
                    assert_eq!(arrows(Argument::Text("many")), "{count:int} arrows left");
                }
                time.at(2.25);
                assert_eq!(arrows(Argument::Text("many")), "{count:int} arrows left");
                drop(time);
                assert_eq!(en.format("Gold: {gold}", |_| None), "Gold: {gold}");
                assert_eq!(
                    en.format("Cost: {cost:} } {{ok}}", |_| None),
                    "Cost: {cost:} } {ok}"
                );
                rule_fallback("skill_timing");
                "ran"
            })
        });
        assert_eq!(ran, "ran");
        assert_eq!(
            serde_json::to_value(&found).unwrap(),
            json!([
                {
                    "argument": "count",
                    "placeholder": "{count:int}",
                    "kind": "text",
                    "string_id": "hud.synthetic.arrows",
                    "text": "{count:int} arrows left",
                    "run_time": 1.5,
                    "count": 3,
                },
                {"argument": "gold", "placeholder": "{gold}", "kind": "none", "text": "Gold: {gold}", "count": 1},
                {"placeholder": "{cost:}", "kind": "malformed", "text": "Cost: {cost:} } {{ok}}", "count": 1},
            ])
        );
        assert_eq!(
            reason(&found),
            "raw placeholders (STR-013): {count:int} (argument count, given text) in string hud.synthetic.arrows at \
             1.500 s, 3 times; {gold} (argument gold, missing) in text \"Gold: {gold}\"; {cost:} (malformed) in text \
             \"Cost: {cost:} } {{ok}}\""
        );

        // The next run fills its placeholder: it leaves none, and the earlier run's are not carried over.
        let (_, found) = tracing::dispatcher::with_default(&dispatch, || {
            warnings.watch(|| assert_eq!(arrows(Argument::UInt(3)), "3 arrows left"))
        });
        assert!(found.is_empty(), "{found:?}");
    }

    // TST-057, TST-042: a raw placeholder fails the smoke step in which it was logged, its measured values naming it,
    // and frames it as a failing step; the next step, whose texts filled their placeholders, passes.
    #[test]
    fn tst_057_tst_042_a_raw_placeholder_fails_the_smoke_step() {
        // The formatter's warnings are reached by other tests too (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::tst_057_tst_042_a_raw_placeholder_fails_the_smoke_step"
        )) {
            return;
        }
        use cs_formats::strings::format::{Formatter, Value as Argument};

        let en = Formatter::new("en");
        let dir = tempfile::tempdir().unwrap();
        let warnings = Warnings::default();
        let dispatch = warnings.dispatch(dir.path()).unwrap();
        tracing::dispatcher::with_default(&dispatch, || {
            en.format_text("hud.synthetic.level", "Level {level:int}", |_| {
                Some(Argument::Text("high"))
            })
        });
        assert!(warnings.pending());
        let mut captured = false;
        let step = warnings.finish_step(|| captured = true);
        assert!(captured, "a failing step saves a frame");
        let mut reading = Reading::new(true, json!({"level": 3}));
        step.apply(&mut reading);
        assert!(!reading.passed);
        assert_eq!(
            reading.measured,
            json!({
                "level": 3,
                "raw_placeholders": [{
                    "argument": "level",
                    "placeholder": "{level:int}",
                    "kind": "text",
                    "string_id": "hud.synthetic.level",
                    "text": "Level {level:int}",
                    "count": 1,
                }],
            })
        );

        tracing::dispatcher::with_default(&dispatch, || {
            assert_eq!(
                en.format_text("hud.synthetic.level", "Level {level:int}", |_| Some(
                    Argument::UInt(4)
                )),
                "Level 4"
            );
        });
        let mut reading = Reading::new(true, json!(null));
        warnings.finish_step(|| {}).apply(&mut reading);
        assert!(reading.passed);
    }

    // TST-057, TST-056: in the two-player session a raw placeholder logged since the last step (the setting-up
    // included) is that step's: its failure names it and its measured values hold it. A step whose texts filled their
    // placeholders keeps its own values.
    #[test]
    fn tst_057_tst_056_a_raw_placeholder_fails_the_two_player_step() {
        // The formatter's warnings are reached by other tests too (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::tst_057_tst_056_a_raw_placeholder_fails_the_two_player_step"
        )) {
            return;
        }
        use cs_formats::strings::format::Formatter;

        let en = Formatter::new("en");
        let warnings = Warnings::raw_placeholders();
        let dispatch = warnings.run_dispatch();
        tracing::dispatcher::with_default(&dispatch, || {
            assert_eq!(
                en.format_text("hud.synthetic.whisper", "{name} whispers", |_| None),
                "{name} whispers"
            );
            rule_fallback("skill_timing");
        });
        let found = warnings.finish_step(|| {}).raw_placeholders();
        assert_eq!(
            reason(&found),
            "raw placeholder (STR-013): {name} (argument name, missing) in string hud.synthetic.whisper"
        );
        assert_eq!(
            measured_with(json!({"bar": "flashing"}), &found),
            json!({
                "bar": "flashing",
                "raw_placeholders": [{
                    "argument": "name",
                    "placeholder": "{name}",
                    "kind": "none",
                    "string_id": "hud.synthetic.whisper",
                    "text": "{name} whispers",
                    "count": 1,
                }],
            })
        );
        assert_eq!(measured_with(json!(2), &found)["result"], 2);
        assert_eq!(
            measured_with(json!(null), &found)["raw_placeholders"][0]["argument"],
            "name"
        );

        let found = warnings.finish_step(|| {}).raw_placeholders();
        assert!(found.is_empty(), "{found:?}");
        assert_eq!(
            measured_with(json!({"bar": "flashing"}), &found),
            json!({"bar": "flashing"})
        );
    }
}

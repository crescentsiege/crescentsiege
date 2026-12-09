//! Warnings that TST-042 treats as step failures (Q-1534).

use std::{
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

#[derive(Clone, Default)]
pub(super) struct Warnings(Arc<Mutex<StepWarnings>>);

impl Warnings {
    pub fn dispatch(&self, dir: &Path) -> io::Result<Dispatch> {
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
        Ok(Dispatch::new(
            tracing_subscriber::registry()
                .with(self.clone().with_filter(filter::filter_fn(is_step_warning)))
                .with(file)
                .with(console),
        ))
    }

    fn lock(&self) -> MutexGuard<'_, StepWarnings> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn pending(&self) -> bool {
        !self.lock().is_empty()
    }

    /// Frame capture is part of the current step. Drain under the same lock used to record
    /// events, so a warning from another thread belongs to exactly one step.
    pub fn finish_step(&self, capture: impl FnOnce()) -> StepWarnings {
        let mut pending = self.lock();
        if !pending.is_empty() {
            drop(pending);
            capture();
            pending = self.lock();
        }
        std::mem::take(&mut *pending)
    }
}

fn is_step_warning(meta: &Metadata<'_>) -> bool {
    if *meta.level() != Level::WARN || meta.module_path() != Some(meta.target()) {
        return false;
    }
    let has = |name| meta.fields().field(name).is_some();
    match meta.target() {
        RULE_HOST => has("rule"),
        FRONT_ROLES => has("window") && has("role") && has("path"),
        SETTINGS => has("window") && has("layout") && has("path"),
        _ => false,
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
                path,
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
    path: Option<String>,
}

impl field::Visit for Fields {
    fn record_str(&mut self, field: &field::Field, value: &str) {
        let slot = match field.name() {
            "rule" => &mut self.rule,
            "message" => &mut self.message,
            "window" => &mut self.window,
            "role" => &mut self.role,
            "path" => &mut self.path,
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
}

impl StepWarnings {
    fn is_empty(&self) -> bool {
        self.rules.is_empty() && self.paths.is_empty()
    }

    pub fn apply(self, reading: &mut Reading) {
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
        }
    }
}

#[derive(Serialize)]
struct UnresolvedPath {
    window: String,
    role: Option<String>,
    path: String,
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

    use super::{FRONT_ROLES, RULE_HOST, Reading, SETTINGS, Warnings};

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
                    {"window": "options", "role": null, "path": "video/apply"},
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
}

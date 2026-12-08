//! Emissive items: the row per worn part or hand plug and the per-entity pulse clock (ITM-087).

use cs_profile::{
    engine::items::{Emissive, EmissiveMode, EmissiveRow, EmissiveTiming},
    items::condition::{Context, Value},
};

use super::{ItemValue, ItemView};

/// The first row whose `when` holds on the item's combined view (ITM-087).
#[must_use]
pub fn choose(rows: &[EmissiveRow], item: ItemView<'_>) -> Option<Emissive> {
    let context = ViewContext(item);
    rows.iter()
        .find(|row| row.when.evaluate(&context))
        .map(|row| row.emissive)
}

struct ViewContext<'a>(ItemView<'a>);

impl Context for ViewContext<'_> {
    fn value(&self, field: &str) -> Option<Value<'_>> {
        let item = self.0;
        Some(match field {
            "number" => Value::Int(item.id().into()),
            "base" => Value::Int(item.base().into()),
            "variant" => item
                .variant()
                .map_or(Value::Null, |variant| Value::Int(variant.into())),
            _ => match item.get(field)? {
                ItemValue::Null => Value::Null,
                ItemValue::Bool(value) => Value::Bool(value),
                ItemValue::Int(value) => Value::Int(value.into()),
                ItemValue::UInt(value) => Value::Int(value.into()),
                ItemValue::F32(value) => Value::Float(value.into()),
                ItemValue::F64(value) => Value::Float(value),
                ItemValue::Str(name)
                | ItemValue::Text(name)
                | ItemValue::Asset(name)
                | ItemValue::Enum { name, .. } => Value::Name(name),
                ItemValue::Flags(flags) => Value::List(flags.names().map(Value::Name).collect()),
                ItemValue::List(values) => Value::List(
                    values
                        .into_iter()
                        .map(Value::from_column)
                        .collect::<Option<_>>()?,
                ),
            },
        })
    }
}

/// One entity's pulse clock (ITM-087). It starts at t = 0 with factor 0.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct PulseClock {
    t: f32,
    factor: f32,
}

impl PulseClock {
    /// Advances t by the frame time and updates the factor.
    ///
    /// While t ≤ rise the factor is t ÷ rise; for hold < t ≤ fall it is 1 − (t − hold) ÷ (fall − hold), at
    /// least 0; at other times it keeps its last value. When t passes `cycle`, t restarts at 0 (not t − cycle)
    /// and the factor keeps its value on that frame.
    pub fn advance(&mut self, seconds: f32, timing: EmissiveTiming) {
        if seconds.is_finite() && seconds > 0.0 {
            self.t += seconds;
        }
        if self.t > timing.cycle {
            self.t = 0.0;
            return;
        }
        let t = self.t;
        if t <= timing.rise {
            // A zero rise is risen at once.
            self.factor = if timing.rise > 0.0 { t / timing.rise } else { 1.0 };
        } else if timing.hold < t && t <= timing.fall {
            self.factor = (1.0 - (t - timing.hold) / (timing.fall - timing.hold)).max(0.0);
        }
    }

    /// The pulse factor.
    #[must_use]
    pub fn factor(self) -> f32 {
        self.factor
    }

    /// The emissive red, green and blue a row gives this frame: 1 for `steady`, the pulse factor for `pulse`.
    #[must_use]
    pub fn emissive(self, row: Emissive) -> f32 {
        match row.mode {
            EmissiveMode::Steady => 1.0,
            EmissiveMode::Pulse => self.factor,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-5,
            "factor {actual}, expected {expected}"
        );
    }

    // T-ITM-087: the synthetic pulse curve with the default timing.
    #[test]
    fn t_itm_087_pulse_rises_holds_falls_and_keeps_its_value() {
        let timing = EmissiveTiming::default();
        let mut clock = PulseClock::default();
        assert_eq!(clock.factor(), 0.0);
        let mut at = |dt: f32, expected: f32| {
            clock.advance(dt, timing);
            close(clock.factor(), expected);
        };
        at(0.5, 0.5); // t = 0.5: rising
        at(0.5, 1.0); // t = 1
        at(1.0, 1.0); // t = 2: holds the last value
        at(2.0, 0.5); // t = 4: falling
        at(1.0, 0.0); // t = 5
        at(0.2, 0.0); // t = 5.2: keeps 0
        at(0.5, 0.0); // t passed 5.5: restarts at 0
        at(0.25, 0.25);
    }

    // The fall keeps its last value between fall and cycle, even when the frame skips t = fall.
    #[test]
    fn t_itm_087_pulse_keeps_the_last_fall_value_after_fall() {
        let timing = EmissiveTiming::default();
        let mut clock = PulseClock::default();
        for dt in [1.0, 3.5] {
            clock.advance(dt, timing);
        }
        close(clock.factor(), 0.25); // t = 4.5: 1 − 1.5 ÷ 2
        clock.advance(0.6, timing);
        close(clock.factor(), 0.25); // t = 5.1: after fall, keeps it
    }

    // Q-1625: past `cycle` t restarts at 0, not t − cycle, and the factor keeps its value on the reset frame.
    #[test]
    fn t_itm_087_pulse_keeps_its_factor_on_the_reset_frame_and_restarts_at_zero() {
        let timing = EmissiveTiming::default();
        let mut clock = PulseClock::default();
        for dt in [1.0, 3.5] {
            clock.advance(dt, timing);
        }
        close(clock.factor(), 0.25); // t = 4.5
        clock.advance(1.5, timing);
        close(clock.factor(), 0.25); // t = 6 passed 5.5: t = 0, the factor keeps its value
        clock.advance(0.5, timing);
        close(clock.factor(), 0.5); // t = 0.5, not 1 (6 − 5.5 + 0.5)
    }

    #[test]
    fn t_itm_087_steady_rows_give_one_and_pulse_rows_the_factor() {
        let mut clock = PulseClock::default();
        clock.advance(0.5, EmissiveTiming::default());
        let row = |mode| Emissive {
            mode,
            brighten: false,
        };
        assert_eq!(clock.emissive(row(EmissiveMode::Steady)), 1.0);
        close(clock.emissive(row(EmissiveMode::Pulse)), 0.5);
    }
}

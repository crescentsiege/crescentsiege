//! SKC-016 composes localized lines for the authored skill controls.

use cs_formats::{
    strings::format::{Formatter, Value as Format},
    table::RowRef,
};
use cs_profile::engine::skills_ui::{SkillString, TooltipLine, TooltipSource};
use cs_script::Value;
use cs_ui::{NodeId, tree::UiTree};

use super::{
    Data, SkillWindow, hide, name, number,
    rules::{self, Context},
    set_text, unsigned,
};

pub(super) fn localize(data: &Data<'_>, id: &str) -> String {
    data.text(id, &[]).unwrap_or_default()
}

fn format(data: &Data<'_>, id: &str, args: &[(&str, Format<'_>)]) -> String {
    let line = data.catalog.resolve(data.language, id);
    Formatter::new(line.language)
        .with_default_float_precision(1)
        .format(&line.text, |name| {
            args.iter()
                .find_map(|(key, value)| (*key == name).then_some(*value))
        })
}

fn apply_default(
    window: &SkillWindow,
    context: &Context<'_, '_>,
    row: RowRef<'_>,
    line: &TooltipLine,
) -> Option<String> {
    use TooltipSource::*;
    let data = context.data;
    let emit = |arg| match arg {
        Some(arg) => Some(format(data, line.string.as_deref()?, &[arg])),
        None => Some(format(data, line.zero_string.as_deref()?, &[])),
    };
    let integer = |value: u32| emit((value != 0).then_some(("value", Format::UInt(value.into()))));
    let seconds = |value| emit((value != 0.0).then_some(("seconds", Format::Float(value))));
    match line.source {
        Description => name(row, "description")
            .map(|id| localize(data, id))
            .or_else(|| emit(None)),
        MpCost => integer(number(row, "mp_cost").unwrap_or_default()),
        HpCost => integer(number(row, "hp_cost").unwrap_or_default()),
        MpNeed => integer(context.cost(window, row).mp),
        HpNeed => integer(context.cost(window, row).hp),
        Level | Points => {
            let level_based = number(row, "page").unwrap_or_default() == 0;
            (level_based == (line.source == Level)).then(|| {
                let value = u64::from(number(row, "required").unwrap_or_default());
                Some(format(
                    data,
                    line.string.as_deref()?,
                    &[("value", Format::UInt(value))],
                ))
            })?
        }
        Weapon => {
            let first = match row.get("weapon") {
                Some(cs_formats::table::Value::List(values)) => values.first().and_then(unsigned),
                _ => None,
            };
            let weapon_any = super::boolean(row, "weapon_any");
            let text = window
                .rows
                .weapon_texts
                .iter()
                .find(|entry| {
                    (weapon_any && entry.any)
                        || first.is_some_and(|first| {
                            u16::try_from(first).is_ok_and(|kind| entry.kinds.contains(&kind))
                        })
                })
                .map(|entry| localize(data, &entry.string));
            emit(text.as_deref().map(|text| ("text", Format::Text(text))))
        }
        Item | RequireItem => {
            let column = if line.source == Item {
                "item"
            } else {
                "require_item"
            };
            let Some(item) = number(row, column) else {
                return emit(None);
            };
            let item = data
                .item(item)
                .and_then(|view| match view.get("name")? {
                    cs_world::items::ItemValue::Text(id) => Some(localize(data, id)),
                    _ => None,
                })
                .unwrap_or_default();
            emit(Some(("name", Format::Text(&item))))
        }
        CastTime => seconds(context.timing(window, row, "cast_time")),
        Cooldown => seconds(context.timing(window, row, "cooldown")),
        Range => {
            let metres = (name(row, "range_mode") == Some("fixed"))
                .then(|| rules::real(row.get("range")).unwrap_or_default());
            emit(metres.map(|metres| ("metres", Format::Float(metres))))
        }
    }
}

fn scripted(data: &Data<'_>, lines: Vec<Value>) -> Vec<(String, String)> {
    lines
        .into_iter()
        .filter_map(|line| {
            let Value::Record(mut fields) = line else {
                return None;
            };
            let Value::Str(control) = fields.remove("control")? else {
                return None;
            };
            let Value::Str(id) = fields.remove("string")? else {
                return None;
            };
            let Value::Map(args) = fields.remove("args")? else {
                return None;
            };
            let args: Vec<_> = args
                .into_iter()
                .map(|(name, value)| {
                    let value = match value.field("string") {
                        Some(Value::Str(id)) => Value::Str(localize(data, &id)),
                        _ => value,
                    };
                    (name, value)
                })
                .collect();
            let args: Vec<_> = args
                .iter()
                .filter_map(|(name, value)| {
                    let arg = match value {
                        Value::Int(value) => Format::Int(*value),
                        Value::Real(value) => Format::Float(*value),
                        Value::Str(text) => Format::Text(text),
                        _ => return None,
                    };
                    Some((name.as_str(), arg))
                })
                .collect();
            Some((control, format(data, &id, &args)))
        })
        .collect()
}

impl SkillWindow {
    pub(super) fn present_tip(
        &mut self,
        tree: &mut UiTree,
        control: &impl Fn(&UiTree, &str) -> Option<NodeId>,
        context: &Context<'_, '_>,
        tab_tip: Option<&str>,
        hovered: Option<RowRef<'_>>,
    ) {
        for node in std::mem::take(&mut self.tips) {
            set_text(tree, Some(node), String::new());
            tree.set_hidden(node, true);
        }
        for id in (0..8)
            .map(|index| format!("tip_{index}"))
            .chain(self.rows.tooltip_lines.iter().map(|line| line.control.clone()))
        {
            let node = control(tree, &id);
            set_text(tree, node, String::new());
            hide(tree, node, true);
        }

        let mut lines = Vec::new();
        if let Some(id) = tab_tip {
            lines.push(("tip_0".into(), localize(context.data, id)));
        } else if let Some(row) = hovered {
            if let Some(Value::List(overrides)) = context.with_skill("skill_tooltip", self, row) {
                lines = scripted(context.data, overrides);
            } else {
                lines.extend(self.rows.tooltip_lines.iter().filter_map(|line| {
                    Some((line.control.clone(), apply_default(self, context, row, line)?))
                }));
            }
        }
        for (id, text) in lines {
            if let Some(node) = control(tree, &id).filter(|&node| {
                tree.node(node)
                    .is_some_and(|node| matches!(node.control, cs_ui::controls::ControlState::Text(_)))
            }) {
                set_text(tree, Some(node), text);
                tree.set_hidden(node, false);
                self.tips.insert(node);
            }
        }
    }

    pub(crate) fn drag_tooltip(&self, data: &Data<'_>, skill: u32) -> Option<(String, u32)> {
        let row = data.tables.get(super::SKILLS)?.get(skill)?;
        let skill_name = name(row, "name").map_or_else(String::new, |id| localize(data, id));
        let description = name(row, "description").map_or_else(String::new, |id| localize(data, id));
        let id = SkillString::TooltipDrag.id();
        let text = data.text(
            id,
            &[
                ("name", Format::Text(&skill_name)),
                ("description", Format::Text(&description)),
            ],
        )?;
        Some((text, self.settings.drag_colour))
    }
}

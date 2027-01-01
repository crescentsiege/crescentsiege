//! The token-scoped fortune draw (IXC-060 to IXC-066).

use std::collections::BTreeMap;

use cs_formats::{
    layout::{NodeKind, Rect},
    strings::{
        Resolved,
        format::{Formatter, Value},
    },
    table,
};
use cs_profile::engine::{
    items_ui::{ItemExtraString, builtin_english},
    ui_bindings::Kind as BindingKind,
};
use cs_ui::{
    UiFrame,
    controls::{ControlState, Controls},
    draw::{UiDrawList, UiFilter, UiQuad, UiTexture},
    input::NamedKey,
    tree::UiTree,
};

use crate::{
    items::core,
    session::{
        m13::{ClientMessage as Request, FortuneCloseReason},
        messages::{ItemCode, ServerMessage},
    },
};

use super::{
    field,
    merchant_ui::{Effect, Ui, field_float, key},
    paths, string,
};

pub(super) const NAME: &str = "fortune";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Pick,
    Card,
    Result,
}

impl Page {
    fn name(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Card => "card",
            Self::Result => "result",
        }
    }
}

#[derive(Debug)]
struct Session {
    token: u32,
    cards: u8,
    pick: Option<u8>,
    fortune: Option<u16>,
    page: Page,
    since: f64,
    draw: Option<(u16, f64)>,
}

#[derive(Debug, Default)]
pub(super) struct Fortune {
    session: Option<Session>,
    accepting: BTreeMap<u16, f64>,
}

fn card_button(index: u8) -> String {
    format!("base_pick/btn_card_{index}")
}

const GREETING: &str = "base_card/str_greeting";

/// IXC-060 (Q-2208): `str_greeting` draws `ixc.fortune.greeting` with UIS-063 markup, `{name}` kept literal and
/// unknown tags per `ui.markup.unknown`. Every opening replaces the text and the spans, so no earlier greeting's
/// spans stay behind; a template without tags is one plain span, drawn as the plain text was.
fn set_greeting(ui: &mut Ui<'_, '_>) {
    let (profile, catalog, name) = (ui.data.profile, ui.data.catalog, ui.name);
    // STR-005A (Q-2628): checked under the catalogue's ID, whichever string the profile names.
    let argument = ("name", Value::Text(name));
    crate::hud::arguments::check_kinds(ItemExtraString::FortuneGreeting.descriptor().id, &[argument]);
    let id = profile
        .str("ixc.fortune.greeting")
        .unwrap_or("ixc.fortune.greeting_text");
    // The lookup of `Data::text`: the client language, then the profile's default language, then built-in English.
    let language = ui.data.language.to_ascii_lowercase();
    let default = cs_profile::engine::fonts::default_language(profile).to_ascii_lowercase();
    let Some(template) = catalog
        .get(&language, id)
        .or_else(|| catalog.get(&default, id))
        .or_else(|| {
            builtin_english(id).map(|text| Resolved {
                language: "en",
                text: text.into(),
            })
        })
    else {
        return;
    };
    let spans = Formatter::new(template.language)
        .with_unknown_tags(cs_profile::engine::ui::unknown_markup(profile))
        .format_markup(&template.text, |key| (key == argument.0).then_some(argument.1));
    let text = spans.iter().map(|span| span.text.as_str()).collect();
    if let Some(node) = ui
        .control_as(NAME, GREETING, BindingKind::Text)
        .or_else(|| ui.control(NAME, GREETING))
        && let Some(window) = ui.id(NAME).and_then(|id| ui.windows.window_mut(id))
        && let Some(node) = window.tree.node_mut(node)
    {
        node.text = Some(text);
        if let ControlState::Text(state) = &mut node.control {
            state.markup = true;
            state.spans = Some(spans);
        }
    }
}

impl Fortune {
    pub(super) fn observe(&mut self, ui: &mut Ui<'_, '_>, message: &ServerMessage) -> bool {
        match message {
            ServerMessage::FortuneOpen { token, cards, .. } => self.open(ui, *token, *cards),
            ServerMessage::FortuneCard { token, fortune } => {
                if let Some(session) = self.session.as_mut()
                    && session.token == *token
                    && session.draw.is_some()
                {
                    if ui
                        .data
                        .tables
                        .get("fortunes")
                        .and_then(|table| table.get(u32::from(*fortune)))
                        .is_some()
                    {
                        session.fortune = Some(*fortune);
                    } else {
                        self.close(ui, true);
                    }
                }
            }
            ServerMessage::FortuneClose { token, .. }
                if self
                    .session
                    .as_ref()
                    .is_some_and(|session| session.token == *token) =>
            {
                self.close(ui, false);
            }
            ServerMessage::ZoneChange { .. } => {
                self.close(ui, false);
                for seq in std::mem::take(&mut self.accepting).into_keys() {
                    ui.retire(seq);
                }
            }
            ServerMessage::ItemResult { seq, code, detail } => {
                if self.accepting.remove(seq).is_some() {
                    ui.code(*code, detail.as_ref());
                    return true;
                }
                if let Some(session) = self.session.as_mut()
                    && session.draw.is_some_and(|request| request.0 == *seq)
                {
                    session.draw = None;
                    if *code != ItemCode::Ok {
                        ui.code(*code, detail.as_ref());
                        self.close(ui, true);
                    }
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    fn open(&mut self, ui: &mut Ui<'_, '_>, token: u32, cards: u8) {
        self.close(ui, false);
        if ["base_pick", "base_card", "base_result", "btn_ok"]
            .iter()
            .any(|path| ui.control(NAME, path).is_none())
            || !(0..cards).any(|index| ui.control(NAME, &card_button(index)).is_some())
            || !ui.show(NAME)
        {
            send_close(ui, token);
            return;
        }
        for index in 0..32 {
            ui.set_shown(NAME, &card_button(index), index < cards);
        }
        set_greeting(ui);
        self.session = Some(Session {
            token,
            cards,
            pick: None,
            fortune: None,
            page: Page::Pick,
            since: ui.now,
            draw: None,
        });
        self.reconcile(ui);
    }

    fn close(&mut self, ui: &mut Ui<'_, '_>, send: bool) {
        if let Some(session) = self.session.take() {
            if let Some((seq, _)) = session.draw {
                ui.retire(seq);
            }
            if send {
                send_close(ui, session.token);
            }
        }
        ui.hide(NAME);
    }

    pub(super) fn input(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let Some(id) = ui.id(NAME) else { return };
        // IXC-066: the window has no close control; only Escape (when `ixc.fortune.escape`) closes it.
        if ui.windows.focused_target() == Some(id)
            && key(frame, NamedKey::Escape)
            && ui.data.profile.bool("ixc.fortune.escape").unwrap_or(true)
        {
            self.close(ui, true);
            return;
        }
        if session.page == Page::Pick
            && frame.input.left.press
            && let Some(point) = frame.input.cursor
            && core::window_at(ui.windows, point, |_| true) == Some(id)
            && let Some(window) = ui.windows.window(id)
            && let Some(index) = (0..session.cards).find(|&index| {
                ui.control(NAME, &card_button(index)).is_some_and(|node| {
                    window.tree.is_visible(node)
                        && window
                            .tree
                            .node(node)
                            .is_some_and(|node| !node.disabled && node.hit_test(point))
                })
            })
        {
            session.pick = Some(index);
        }
        if !ui.clicked(frame, NAME, "btn_ok") || !session.can_advance(ui.now, ui.data.profile) {
            return;
        }
        match session.page {
            Page::Pick => {
                let Some(pick) = session.pick else { return };
                let seq = ui.core.sequence();
                session.draw = Some((
                    seq,
                    ui.now + ui.data.profile.float("iwn.reply_timeout").unwrap_or(10.0),
                ));
                ui.effects.push(Effect::Send(Request::FortuneDraw {
                    seq,
                    token: session.token,
                    pick,
                }));
                session.page = Page::Card;
                session.since = ui.now;
            }
            Page::Card => {
                if let Some(fortune) = session.fortune {
                    session.page = Page::Result;
                    session.since = ui.now;
                    result(ui, fortune);
                }
            }
            Page::Result => {
                let seq = ui.core.sequence();
                self.accepting.insert(
                    seq,
                    ui.now + ui.data.profile.float("iwn.reply_timeout").unwrap_or(10.0),
                );
                ui.effects.push(Effect::Send(Request::FortuneAccept {
                    seq,
                    token: session.token,
                }));
                self.close(ui, false);
            }
        }
    }

    pub(super) fn reconcile(&mut self, ui: &mut Ui<'_, '_>) {
        self.accepting.retain(|&seq, expires| {
            let waiting = ui.now < *expires;
            if !waiting {
                ui.retire(seq);
            }
            waiting
        });
        let Some(session) = self.session.as_ref() else {
            return;
        };
        if !ui.visible(NAME) || session.draw.is_some_and(|(_, expires)| ui.now >= expires) {
            self.close(ui, true);
            return;
        }
        let time = session.time(ui.now, ui.data.profile);
        for page in [Page::Pick, Page::Card, Page::Result] {
            ui.set_shown(NAME, &format!("base_{}", page.name()), session.page == page);
        }
        ui.set_shown(NAME, "btn_ok", session.can_advance(ui.now, ui.data.profile));
        ui.set_shown(NAME, "img_light", false);
        let profile = ui.data.profile;
        for path in paths(
            profile.get(&format!("ixc.fortune.fade_strings.{}", session.page.name())),
            None,
        ) {
            let path = format!("base_{}/{path}", session.page.name());
            if let Some(node) = ui.node_mut(NAME, &path)
                && let NodeKind::Text(style) = &mut node.kind
            {
                style.colour = with_alpha(style.colour, time.clamp(0.0, 1.0));
            }
        }
        if session.page == Page::Pick {
            for index in 0..session.cards {
                let path = card_button(index);
                let Some(rect) = ui.layout_rect(NAME, &path) else {
                    continue;
                };
                let picked = Some(index) == session.pick;
                let offset = if picked {
                    profile.int("ixc.fortune.pick_offset").unwrap_or(20) as i32
                } else {
                    0
                };
                let [_, top, _, _] = ui.windows.scale().rect([0, offset, 0, offset]);
                ui.place_control(NAME, &path, translate(rect, top));
                // IXC-062, UIS-030A (#234): the picked card is checked, so it shows pressed, and every other one
                // cleared, the previously picked one and a card authored as a toggle that a click flipped included.
                if let Some(node) = ui.node_mut(NAME, &path) {
                    node.set_checked(picked);
                }
            }
        } else if session.page == Page::Card {
            self.flight(ui, session, time);
        } else {
            let stars = match session
                .fortune
                .and_then(|id| ui.data.tables.get("fortunes")?.get(u32::from(id))?.get("stars"))
            {
                Some(table::Value::UInt(stars)) => stars,
                _ => 0,
            };
            for index in 0..8 {
                ui.set_shown(
                    NAME,
                    &format!("base_result/img_star_{index}"),
                    time > 1.0 && index < stars,
                );
            }
        }
    }

    fn flight(&self, ui: &mut Ui<'_, '_>, session: &Session, time: f64) {
        let path = "base_card/img_card_flying";
        if let Some(from) = session
            .pick
            .and_then(|pick| ui.layout_rect(NAME, &card_button(pick)))
            && let Some(to) = ui.layout_rect(NAME, path)
        {
            let fraction = time.min(1.0);
            let mut rect = to;
            for (edge, start) in rect.iter_mut().zip(from) {
                *edge = (f64::from(start) * (1.0 - fraction) + f64::from(*edge) * fraction).round() as i32;
            }
            ui.place_control(NAME, path, rect);
        }
    }

    pub(super) fn draw(
        &self,
        ui: &Visuals<'_, '_>,
        controls: &mut Controls,
        tree: &UiTree,
        list: &mut UiDrawList,
    ) -> Option<Result<(), cs_ui::text::TextError>> {
        let root = tree.root()?;
        let session = self.session.as_ref()?;
        let time = session.time(ui.now, ui.data.profile);
        let cards: Vec<_> = (0..session.cards)
            .rev()
            .filter_map(|index| ui.control(&card_button(index)))
            .collect();
        let card = match session.page {
            Page::Pick => session.pick.and_then(|index| ui.control(&card_button(index))),
            Page::Card => ui.control("base_card/img_card_flying"),
            Page::Result => ui.control("base_result/img_card"),
        };
        let mut skip = cards.clone();
        skip.extend(card);
        if session.page == Page::Result {
            skip.extend(
                ["base_result/img_card_frame", "base_result/str_title"]
                    .into_iter()
                    .filter_map(|path| ui.control(path)),
            );
        }
        for effect in effects(ui.data.profile, session.page) {
            skip.extend(ui.control(&effect.path));
        }
        let okay = ui.control("btn_ok");
        skip.extend(okay);
        Some((|| {
            controls.draw_control_tree(tree, root, &skip, list)?;
            if let Some(card) = card {
                light(tree, card, ui, time, list);
            }
            if session.page == Page::Pick {
                for id in cards {
                    controls.draw_control_tree(tree, id, &[], list)?;
                }
            } else if let Some(id) = card {
                if session.page == Page::Result {
                    if let Some(quad) = session.fortune.and_then(|fortune| picture(ui, tree, id, fortune)) {
                        list.quads.push(quad);
                    }
                    for path in ["img_card_frame", "str_title"] {
                        if let Some(id) = ui.control(&format!("base_result/{path}")) {
                            controls.draw_control_tree(tree, id, &[], list)?;
                        }
                    }
                } else {
                    controls.draw_control_tree(tree, id, &[], list)?;
                }
            }
            for effect in effects(ui.data.profile, session.page) {
                if let Some(id) = ui.control(&effect.path)
                    && let Some((frame, alpha)) = effect.sample(time)
                    && let Some(rect) = tree.node(id).map(|node| node.rect)
                {
                    list.quads.push(mapped(frame, rect, [0.0, 0.0, 1.0, 1.0], alpha));
                }
            }
            if let Some(okay) = okay {
                controls.draw_control_tree(tree, okay, &[], list)?;
            }
            Ok(())
        })())
    }
}

impl Session {
    fn time(&self, now: f64, profile: &cs_profile::Profile) -> f64 {
        let time = (now - self.since).max(0.0) * profile.float("ixc.fortune.rate").unwrap_or(1.0);
        let cycle = profile.float("ixc.fortune.cycle").unwrap_or(0.0);
        if self.page == Page::Card && cycle > 1.0 && time > cycle {
            1.0 + (time - 1.0) % (cycle - 1.0)
        } else {
            time
        }
    }

    fn can_advance(&self, now: f64, profile: &cs_profile::Profile) -> bool {
        self.time(now, profile) > 1.0
            && (self.page != Page::Card || self.draw.is_none() && self.fortune.is_some())
    }
}

fn send_close(ui: &mut Ui<'_, '_>, token: u32) {
    ui.effects.push(Effect::Send(Request::FortuneClose {
        token,
        reason: FortuneCloseReason::Closed,
    }));
}

fn result(ui: &mut Ui<'_, '_>, fortune: u16) {
    let Some(row) = ui
        .data
        .tables
        .get("fortunes")
        .and_then(|table| table.get(u32::from(fortune)))
    else {
        return;
    };
    let resolve = |column| match row.get(column) {
        Some(table::Value::Text(id)) => ui.data.catalog.resolve(ui.data.language, id).text.to_string(),
        _ => String::new(),
    };
    let title = resolve("title");
    let body = resolve("text");
    ui.set_text(NAME, "base_result/str_title", title);
    let mut lines = body.lines();
    for index in 0..8 {
        ui.set_text(
            NAME,
            &format!("base_result/str_line_{index}"),
            lines.next().unwrap_or_default().into(),
        );
    }
}

fn picture(ui: &Visuals<'_, '_>, tree: &UiTree, id: cs_ui::NodeId, fortune: u16) -> Option<UiQuad> {
    let table::Value::UInt(card) = ui
        .data
        .tables
        .get("fortunes")?
        .get(u32::from(fortune))?
        .get("card")?
    else {
        return None;
    };
    let row = ui
        .data
        .tables
        .get("fortune_cards")?
        .get(u32::try_from(card).ok()?)?;
    let table::Value::Asset(texture) = row.get("picture")? else {
        return None;
    };
    let pair = |key| {
        let uv = row.get("uv")?;
        let (_, table::Value::List(values)) = uv.record_fields()?.find(|(name, _)| *name == key)? else {
            return None;
        };
        let [table::Value::F32(x), table::Value::F32(y)] = values.as_slice() else {
            return None;
        };
        Some([*x, *y])
    };
    let [l, t] = pair("min").unwrap_or([0.0, 0.0]);
    let [r, b] = pair("max").unwrap_or([1.0, 1.0]);
    Some(mapped(texture, tree.node(id)?.rect, [l, t, r, b], 1.0))
}

fn translate([l, t, r, b]: Rect, offset: i32) -> Rect {
    [l, t.saturating_add(offset), r, b.saturating_add(offset)]
}

fn mapped(texture: &str, rect: Rect, uv: [f32; 4], alpha: f64) -> UiQuad {
    UiQuad {
        texture: UiTexture::MappedAsset {
            id: texture.into(),
            angle: 0.0,
        },
        rect: rect.map(|value| value as f32),
        uv,
        colour: with_alpha(0xffffffff, alpha),
        filter: UiFilter::Linear,
    }
}

fn with_alpha(colour: u32, fraction: f64) -> u32 {
    (colour & 0xffffff) | (((255.0 * fraction).round() as u32) << 24)
}

fn light(tree: &UiTree, card: cs_ui::NodeId, ui: &Visuals<'_, '_>, time: f64, list: &mut UiDrawList) {
    let Some(card) = tree.node(card) else { return };
    let Some(light) = ui.control("img_light") else {
        return;
    };
    let Some(mut quad) = tree.image_quad(light, 0xffffffff) else {
        return;
    };
    let config = ui.data.profile.get("ixc.fortune.light");
    let number = |key, default| config.and_then(|row| field_float(row, key)).unwrap_or(default);
    let amplitude = number("amplitude", 0.05);
    let pulse = if amplitude > 0.0 {
        amplitude - (amplitude - (time * number("speed", 0.2)) % (2.0 * amplitude)).abs()
    } else {
        0.0
    };
    let [l, t, r, b] = card.rect.map(|v| v as f32);
    let grow = (number("base", 0.05) + pulse) as f32 * (r - l);
    quad.rect = [l - grow, t - grow, r + grow, b + grow];
    list.quads.push(quad);
}

struct Frames<'a> {
    path: String,
    frames: Vec<&'a str>,
    timing: Timing,
}

enum Timing {
    Loop { start: f64, rate: f64, repeat: bool },
    Final { hold: f64 },
}

impl<'a> Frames<'a> {
    fn sample(&self, time: f64) -> Option<(&'a str, f64)> {
        let count = self.frames.len();
        if count == 0 {
            return None;
        }
        let (index, alpha) = match self.timing {
            Timing::Loop { start, rate, repeat } if time > 1.0 && time >= start => {
                let index = ((time - start) * rate) as usize;
                (if repeat { index % count } else { index }, 1.0)
            }
            Timing::Final { hold } if time <= 1.0 => {
                let alpha = if time <= hold {
                    1.0
                } else {
                    (1.0 - time) / (1.0 - hold)
                };
                (((time * count as f64) as usize).min(count - 1), alpha)
            }
            _ => return None,
        };
        Some((*self.frames.get(index)?, alpha))
    }
}

fn effects(profile: &cs_profile::Profile, page: Page) -> Vec<Frames<'_>> {
    let (rows, panel) = match page {
        Page::Pick => return Vec::new(),
        Page::Card => (profile.list("ixc.fortune.loops").unwrap_or_default(), "base_card"),
        Page::Result => (
            profile
                .get("ixc.fortune.final")
                .map_or(&[][..], std::slice::from_ref),
            "base_result",
        ),
    };
    rows.iter()
        .filter_map(|row| {
            let control = string(field(row, "control")?)?;
            let timing = if page == Page::Card {
                Timing::Loop {
                    start: field_float(row, "start")?,
                    rate: field_float(row, "rate")?,
                    repeat: field(row, "repeat") == Some(&cs_profile::ProfileValue::Bool(true)),
                }
            } else {
                Timing::Final {
                    hold: profile.float("ixc.fortune.final_hold").unwrap_or(0.4),
                }
            };
            Some(Frames {
                path: format!("{panel}/{control}"),
                frames: paths(field(row, "frames"), None).collect(),
                timing,
            })
        })
        .collect()
}

pub(super) struct Visuals<'a, 'data> {
    pub(super) data: &'a core::Data<'data>,
    pub(super) bindings: &'a super::Windows,
    pub(super) now: f64,
}

impl Visuals<'_, '_> {
    fn control(&self, path: &str) -> Option<cs_ui::NodeId> {
        self.bindings.control(NAME, path)
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::table::{NoResolver, RowInput, Table, TableBuilder};
    use cs_ui::{
        input::{CursorPosition, MouseButtonState},
        tree::ButtonVisual,
    };

    use super::*;
    use crate::m13::tests::{
        CLICK, Fixture, REFUSALS, assert_one_down, click, detail, label, make_toggles, open_group, points,
        press, table,
    };

    fn fixture() -> Fixture {
        fixture_with("")
    }

    fn fixture_with(ui_profile: &str) -> Fixture {
        let ui_profile = ui_profile.to_owned();
        fixture_source(move |source| {
            source.insert("profile/ui/item_extras.toml", ui_profile.as_str());
        })
    }

    fn fixture_source(edit: impl FnOnce(&mut cs_profile::MemorySource)) -> Fixture {
        let mut fixture = Fixture::new(
            &[(
                NAME,
                &[
                    "base_pick",
                    "base_pick/btn_card_0",
                    "base_pick/btn_card_2",
                    "base_pick/btn_card_6",
                    "base_pick/btn_card_13",
                    "base_pick/btn_card_14",
                    "base_pick/str_hint",
                    "base_card",
                    "base_card/str_greeting",
                    "base_card/img_card_flying",
                    "base_result",
                    "base_result/img_card",
                    "base_result/str_title",
                    "base_result/str_line_0",
                    "base_result/str_line_1",
                    "base_result/str_line_2",
                    "base_result/img_star_0",
                    "base_result/img_star_1",
                    "base_result/img_star_2",
                    "btn_ok",
                    "btn_close",
                    "img_light",
                    "base_card/img_loop_a",
                    "base_card/img_loop_b",
                    "base_result/img_final",
                ],
            )],
            edit,
        );
        fixture.strings("ixc", "\"ixc.fortune.greeting_text\"='Welcome {name}'");
        fixture.strings("test", "\"test.draw\"='One result'\n\"test.lines\"=\"First\\nSecond\"\n\"test.refusal\"='Detail {count}'");
        let tables = cs_profile::engine::engine_tables().unwrap();
        let mut builder = TableBuilder::new(tables.get("fortunes").unwrap());
        assert!(
            builder.push_row(
                RowInput::<()>::new(())
                    .with("id", 5_u32)
                    .with("card", 1_u32)
                    .with("stars", 2_u32)
                    .with("title", "test.draw")
                    .with("text", "test.lines")
            )
        );
        fixture.tables.insert(
            "fortunes".into(),
            Table::from_bytes(builder.finish(&NoResolver).unwrap().bytes()).unwrap(),
        );
        fixture
    }

    // T-IXC-08 (IXC-060, IXC-066): with 14 cards the buttons 0 to 13 show and 14 does not; Escape on the focused
    // window hides it and sends `FortuneClose { closed }`, and does nothing when `ixc.fortune.escape` is false.
    #[test]
    fn t_ixc_08_fourteen_cards_and_escape_both_ways() {
        use crate::m13::tests::escape;
        for (profile, closes) in [("", true), ("[ixc.fortune]\nescape = false\n", false)] {
            let mut fixture = fixture_with(profile);
            let mut fortune = Fortune::default();
            fixture.ui(0.0, |ui| {
                fortune.observe(
                    ui,
                    &ServerMessage::FortuneOpen {
                        npc: None,
                        token: 9,
                        cards: 14,
                    },
                );
                let id = ui.id(NAME).unwrap();
                for (index, expected) in [(0, true), (2, true), (6, true), (13, true), (14, false)] {
                    let node = ui.control(NAME, &card_button(index)).unwrap();
                    assert_eq!(
                        ui.windows.window(id).unwrap().tree.is_visible(node),
                        expected,
                        "card {index}"
                    );
                }
                ui.windows.focus(id);
                fortune.input(ui, &escape());
                if closes {
                    assert!(matches!(
                        ui.effects.as_slice(),
                        [Effect::Send(Request::FortuneClose {
                            token: 9,
                            reason: FortuneCloseReason::Closed
                        })]
                    ));
                    assert!(!ui.visible(NAME) && fortune.session.is_none());
                } else {
                    assert!(ui.effects.is_empty());
                    assert!(ui.visible(NAME) && fortune.session.is_some());
                }
            });
        }
    }

    // IXC-060 (Q-2208): `str_greeting` takes UIS-063 markup. A font tag colours the name and `</font>` returns to the
    // control's own colour, with no tag left as text; the name stays literal; unknown tags follow
    // `ui.markup.unknown`; and a later opening with a plain greeting replaces the spans, reading as before.
    #[test]
    fn ixc_060_q_2208_greeting_draws_markup_and_reopens_plain() {
        use cs_formats::strings::markup::{Span, Style};

        fn open(fortune: &mut Fortune, ui: &mut Ui<'_, '_>, token: u32) -> Option<Vec<Span>> {
            fortune.observe(
                ui,
                &ServerMessage::FortuneOpen {
                    npc: None,
                    token,
                    cards: 3,
                },
            );
            match &ui.node_mut(NAME, GREETING).unwrap().control {
                ControlState::Text(state) => state.spans.clone(),
                _ => panic!("str_greeting is a text control"),
            }
        }
        let span = |text: &str, colour| Span {
            text: text.into(),
            style: Style { bold: false, colour },
        };

        let mut fixture = fixture();
        fixture.strings(
            "ixc",
            "\"ixc.fortune.greeting_text\"='<font color=#ffff00>{name}</font>!'",
        );
        let mut fortune = Fortune::default();
        fixture.ui(0.0, |ui| {
            let spans = open(&mut fortune, ui, 8).unwrap();
            assert_eq!(spans, [span("Viewer", Some([0xff, 0xff, 0x00])), span("!", None)]);
            assert_eq!(label(ui, NAME, GREETING), "Viewer!");
            // The player's name is kept literal, never read as markup.
            ui.name = "<b>Viewer";
            let spans = open(&mut fortune, ui, 9).unwrap();
            assert_eq!(
                spans,
                [span("<b>Viewer", Some([0xff, 0xff, 0x00])), span("!", None)]
            );
        });

        fixture.strings("ixc", "\"ixc.fortune.greeting_text\"='<x>Welcome {name}'");
        fixture.ui(0.0, |ui| {
            assert_eq!(
                open(&mut fortune, ui, 10).unwrap(),
                [span("<x>Welcome Viewer", None)]
            );
        });
        let mut hidden = fixture_source(|source| {
            source.insert(
                cs_profile::MANIFEST_ID,
                "name='m13-ui-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\n\
                 values=['boards','boards_ui','item_extras','item_extras_ui','ui']",
            );
            source.insert(cs_profile::value_file("ui"), "markup.unknown = 'hide'\n");
        });
        hidden.strings("ixc", "\"ixc.fortune.greeting_text\"='<x>Welcome {name}'");
        hidden.ui(0.0, |ui| {
            assert_eq!(
                open(&mut Fortune::default(), ui, 11).unwrap(),
                [span("Welcome Viewer", None)]
            );
        });

        fixture.strings("ixc", "\"ixc.fortune.greeting_text\"='Welcome {name}'");
        fixture.ui(0.0, |ui| {
            assert_eq!(
                open(&mut fortune, ui, 12).unwrap(),
                [span("Welcome Viewer", None)]
            );
            assert_eq!(label(ui, NAME, GREETING), "Welcome Viewer");
        });
    }

    #[test]
    fn fortune_pick_draw_result_accept_and_no_close_control() {
        let mut fixture = fixture();
        let mut fortune = Fortune::default();
        fixture.ui(0.0, |ui| {
            fortune.observe(
                ui,
                &ServerMessage::FortuneOpen {
                    npc: None,
                    token: 8,
                    cards: 3,
                },
            );
            let id = ui.id(NAME).unwrap();
            let shown = |path| {
                ui.windows
                    .window(id)
                    .unwrap()
                    .tree
                    .is_visible(ui.control(NAME, path).unwrap())
            };
            assert!(shown("base_pick/btn_card_0"));
            assert!(shown("base_pick/btn_card_2"));
            assert!(!shown("base_pick/btn_card_6"));
            assert!(!shown("btn_ok"));
            assert_eq!(label(ui, NAME, "base_card/str_greeting"), "Welcome Viewer");
        });
        fixture.ui(1.1, |ui| {
            fortune.reconcile(ui);
            fortune.input(ui, &click(ui, NAME, "btn_ok"));
            assert!(ui.effects.is_empty());
            for index in [0, 2] {
                let [l, t, r, b] = ui.layout_rect(NAME, &card_button(index)).unwrap();
                let mut frame = UiFrame::default();
                frame.input.cursor = Some(CursorPosition {
                    x: f64::from(l + r) / 2.0,
                    y: f64::from(t + b) / 2.0,
                });
                frame.input.left = MouseButtonState {
                    press: true,
                    ..Default::default()
                };
                fortune.input(ui, &frame);
                fortune.reconcile(ui);
                assert_eq!(fortune.session.as_ref().unwrap().pick, Some(index));
            }
            fortune.input(ui, &click(ui, NAME, "btn_ok"));
            assert!(matches!(
                ui.effects.as_slice(),
                [Effect::Send(Request::FortuneDraw {
                    seq: 0,
                    token: 8,
                    pick: 2
                })]
            ));
            assert_eq!(fortune.session.as_ref().unwrap().page, Page::Card);
            fortune.observe(ui, &ServerMessage::FortuneCard { token: 7, fortune: 5 });
            assert!(fortune.session.as_ref().unwrap().fortune.is_none());
            fortune.observe(ui, &ServerMessage::FortuneCard { token: 8, fortune: 5 });
            fortune.observe(
                ui,
                &ServerMessage::ItemResult {
                    seq: 0,
                    code: ItemCode::Ok,
                    detail: None,
                },
            );
            assert!(
                !fortune
                    .session
                    .as_ref()
                    .unwrap()
                    .can_advance(ui.now, ui.data.profile)
            );
        });
        fixture.ui(2.2, |ui| {
            fortune.reconcile(ui);
            fortune.input(ui, &click(ui, NAME, "btn_ok"));
            assert_eq!(fortune.session.as_ref().unwrap().page, Page::Result);
            assert_eq!(label(ui, NAME, "base_result/str_title"), "One result");
            assert_eq!(label(ui, NAME, "base_result/str_line_0"), "First");
            assert_eq!(label(ui, NAME, "base_result/str_line_1"), "Second");
            assert_eq!(label(ui, NAME, "base_result/str_line_2"), "");
        });
        fixture.ui(3.3, |ui| {
            fortune.reconcile(ui);
            let tree = &ui.windows.window(ui.id(NAME).unwrap()).unwrap().tree;
            assert!(tree.is_visible(ui.control(NAME, "base_result/img_star_1").unwrap()));
            assert!(!tree.is_visible(ui.control(NAME, "base_result/img_star_2").unwrap()));
            fortune.input(ui, &click(ui, NAME, "btn_ok"));
            assert!(matches!(
                ui.effects.as_slice(),
                [Effect::Send(Request::FortuneAccept { seq: 1, token: 8 })]
            ));
            assert!(!ui.visible(NAME));
            fortune.observe(
                ui,
                &ServerMessage::ItemResult {
                    seq: 1,
                    code: ItemCode::Ok,
                    detail: None,
                },
            );
            fortune.observe(
                ui,
                &ServerMessage::FortuneOpen {
                    token: 9,
                    cards: 3,
                    npc: None,
                },
            );
            fortune.observe(
                ui,
                &ServerMessage::FortuneClose {
                    token: 8,
                    reason: FortuneCloseReason::Timeout,
                },
            );
            assert!(ui.visible(NAME));
            // IXC-066: the window has no close control; a layout's `btn_close` does nothing, Escape closes.
            ui.effects.clear();
            fortune.input(ui, &click(ui, NAME, "btn_close"));
            assert!(ui.visible(NAME) && sent(ui).is_empty() && fortune.session.is_some());
            ui.windows.focus(ui.id(NAME).unwrap());
            fortune.input(ui, &crate::m13::tests::escape());
            assert!(matches!(
                ui.effects.last(),
                Some(Effect::Send(Request::FortuneClose {
                    token: 9,
                    reason: FortuneCloseReason::Closed
                }))
            ));
            assert!(!ui.visible(NAME));
            fortune.open(ui, 10, 3);
            ui.effects.clear();
            fortune.observe(
                ui,
                &ServerMessage::FortuneClose {
                    token: 10,
                    reason: FortuneCloseReason::TooFar,
                },
            );
            assert!(!ui.visible(NAME));
            assert!(ui.effects.is_empty());
        });
    }

    // T-IXC-08 (IXC-061, IXC-063, IXC-064): the drawn loop frames, each loop from its own `start`, wrapping or
    // hiding per `repeat`; the final animation's frame and alpha at sampled times (`final_hold`); and with
    // `ixc.fortune.rate` doubled every phase (OK gating, flight, loops, final, stars) takes half the time.
    #[test]
    fn t_ixc_08_drawn_loops_final_alpha_and_doubled_rate() -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::Arc;

        use cs_formats::font::roles;
        use cs_ui::text::TextEngine;

        const PROFILE: &str = r#"
[ixc.fortune]
final_hold = 0.5
loops = [
    { control = 'img_loop_a', frames = ['textures/a0.ktx2', 'textures/a1.ktx2'], start = 1.0, rate = 2.0, repeat = true },
    { control = 'img_loop_b', frames = ['textures/b0.ktx2', 'textures/b1.ktx2'], start = 2.0, rate = 2.0, repeat = false },
]
final = { control = 'img_final', frames = ['textures/f0.ktx2', 'textures/f1.ktx2'] }
"#;
        let font =
            Arc::<[u8]>::from(&include_bytes!("../../../cs-testdata/fixtures/captures/regular.ttf")[..]);
        let font_roles = roles::read(b"[roles.ui]\nregular='fonts/fixture.ttf'")?;
        let mut controls = Controls::new(
            TextEngine::new(font_roles, |_| Some(font.clone()))?,
            Default::default(),
        );
        // Each drawn frame sequence quad: (texture, alpha).
        let drawn = |fortune: &Fortune, ui: &mut Ui<'_, '_>, controls: &mut Controls| {
            let tree = &ui.windows.window(ui.id(NAME).unwrap()).unwrap().tree;
            let visuals = Visuals {
                data: &ui.data,
                bindings: ui.bindings,
                now: ui.now,
            };
            let mut list = UiDrawList::default();
            fortune
                .draw(&visuals, controls, tree, &mut list)
                .unwrap()
                .unwrap();
            list.quads
                .iter()
                .filter_map(|quad| {
                    let id = quad.texture.asset_id()?;
                    let name = id.strip_prefix("textures/")?.strip_suffix(".ktx2")?;
                    (name.len() == 2).then(|| (name.to_owned(), quad.colour >> 24))
                })
                .collect::<Vec<_>>()
        };
        for rate in [1.0, 2.0] {
            let mut fixture = fixture_with(&format!("{PROFILE}rate = {rate:.1}\n"));
            tables(&mut fixture);
            let mut fortune = Fortune::default();
            // Time t of a page started at `start` is reached at `start + t / rate` seconds.
            let at = |start: f64, time: f64| start + time / rate;
            fixture.ui(0.0, |ui| open(&mut fortune, ui, 8));
            fixture.ui(at(0.0, 0.9), |ui| {
                fortune.reconcile(ui);
                assert!(!shown(ui, "btn_ok"), "rate {rate}: OK hidden until time 1");
            });
            let card = at(0.0, 1.1);
            fixture.ui(card, |ui| {
                fortune.reconcile(ui);
                assert!(shown(ui, "btn_ok"), "rate {rate}");
                draw(&mut fortune, ui, 5);
                fortune.reconcile(ui);
                assert_eq!(fortune.session.as_ref().unwrap().page, Page::Card);
            });
            fixture.ui(at(card, 0.5), |ui| {
                fortune.reconcile(ui);
                let from = ui.layout_rect(NAME, &card_button(2)).unwrap();
                let to = ui.layout_rect(NAME, "base_card/img_card_flying").unwrap();
                let rect = ui.node_mut(NAME, "base_card/img_card_flying").unwrap().rect;
                for ((got, a), b) in rect.into_iter().zip(from).zip(to) {
                    assert_eq!(
                        got,
                        ((f64::from(a) + f64::from(b)) / 2.0).round() as i32,
                        "rate {rate}"
                    );
                }
                assert!(
                    drawn(&fortune, ui, &mut controls).is_empty(),
                    "rate {rate}: no loop before time 1"
                );
                assert!(!shown(ui, "btn_ok"));
            });
            // Loop a runs from time 1, loop b from its own start 2; a wraps, b hides after its last frame.
            for (time, expected) in [
                (1.2, vec!["a0"]),
                (1.6, vec!["a1"]),
                (2.2, vec!["a0", "b0"]),
                (2.7, vec!["a1", "b1"]),
                (3.2, vec!["a0"]),
            ] {
                fixture.ui(at(card, time), |ui| {
                    fortune.reconcile(ui);
                    let frames: Vec<_> = drawn(&fortune, ui, &mut controls)
                        .into_iter()
                        .map(|(name, alpha)| {
                            assert_eq!(alpha, 255);
                            name
                        })
                        .collect();
                    assert_eq!(frames, expected, "rate {rate}, time {time}");
                });
            }
            let result = at(card, 3.3);
            fixture.ui(result, |ui| {
                fortune.reconcile(ui);
                fortune.input(ui, &click(ui, NAME, "btn_ok"));
                assert_eq!(fortune.session.as_ref().unwrap().page, Page::Result);
            });
            // The final animation: frame by time x count, alpha 1 until the hold, then falling to 0 at time 1.
            for (time, frame, alpha) in [
                (0.25, "f0", 255),
                (0.6, "f1", 204),
                (0.75, "f1", 128),
                (0.9, "f1", 51),
            ] {
                fixture.ui(at(result, time), |ui| {
                    fortune.reconcile(ui);
                    let quads = drawn(&fortune, ui, &mut controls);
                    assert_eq!(quads.len(), 1, "rate {rate}, time {time}: {quads:?}");
                    assert_eq!(quads[0].0, frame, "rate {rate}, time {time}");
                    assert!(
                        quads[0].1.abs_diff(alpha) <= 1,
                        "rate {rate}, time {time}: {quads:?}"
                    );
                    assert!(!shown(ui, "base_result/img_star_0"));
                });
            }
            fixture.ui(at(result, 1.1), |ui| {
                fortune.reconcile(ui);
                assert!(drawn(&fortune, ui, &mut controls).is_empty(), "rate {rate}");
                assert!(
                    shown(ui, "base_result/img_star_1"),
                    "rate {rate}: stars after time 1"
                );
            });
        }
        Ok(())
    }

    #[test]
    fn fortune_refuses_every_code_and_closes_only_the_pending_token() {
        let mut fixture = fixture();
        fixture.ui(0.0, |ui| {
            for code in REFUSALS {
                for detail in [None, Some(detail())] {
                    let mut fortune = Fortune::default();
                    fortune.open(ui, 8, 3);
                    fortune.session.as_mut().unwrap().draw = Some((42, 10.0));
                    ui.effects.clear();
                    ui.core.notices.clear();
                    let result = ServerMessage::ItemResult {
                        seq: 42,
                        code,
                        detail: detail.clone(),
                    };
                    assert!(fortune.observe(ui, &result));
                    assert!(matches!(
                        ui.effects.as_slice(),
                        [Effect::Send(Request::FortuneClose { token: 8, .. })]
                    ));
                    let text = if detail.is_some() {
                        Some("Detail 17")
                    } else {
                        code.name()
                    };
                    assert_eq!(ui.core.notices.last().map(|notice| notice.text.as_str()), text);
                    fortune.accepting.insert(42, 10.0);
                    ui.effects.clear();
                    ui.core.notices.clear();
                    assert!(fortune.observe(ui, &result));
                    assert_eq!(ui.core.notices.last().map(|notice| notice.text.as_str()), text);
                    assert!(ui.effects.is_empty());
                }
            }
        });
    }

    #[test]
    fn fortune_frame_sequences_respect_start_rate_hold_and_last_frame() {
        let looping = Frames {
            path: String::new(),
            frames: vec!["first", "last"],
            timing: Timing::Loop {
                start: 1.1,
                rate: 2.0,
                repeat: true,
            },
        };
        assert_eq!(looping.sample(1.0), None);
        assert_eq!(looping.sample(1.2), Some(("first", 1.0)));
        assert_eq!(looping.sample(1.7), Some(("last", 1.0)));
        assert_eq!(looping.sample(2.2), Some(("first", 1.0)));
        let final_frames = Frames {
            timing: Timing::Final { hold: 0.5 },
            ..looping
        };
        assert_eq!(final_frames.sample(0.0), Some(("first", 1.0)));
        assert_eq!(final_frames.sample(0.75), Some(("last", 0.5)));
        assert_eq!(final_frames.sample(1.0), Some(("last", 0.0)));
        assert_eq!(final_frames.sample(1.1), None);
    }

    const FORTUNES: &str = r#"
[[row]]
id = 5
card = 1
stars = 2
title = "test.draw"
text = "test.lines"
[[row]]
id = 6
card = 1
stars = 3
title = "fx.title"
text = "fx.four"
"#;

    fn tables(fixture: &mut Fixture) {
        fixture.strings("fx", "\"fx.title\"='Other result'\n\"fx.four\"=\"A\\nB\\nC\\nD\"");
        fixture
            .tables
            .insert("fortunes".into(), table("fortunes", FORTUNES));
        fixture.tables.insert(
            "fortune_cards".into(),
            table(
                "fortune_cards",
                "[[row]]\ncard = 1\npicture = 'textures/card.ktx2'\nuv = { min = [0.25, 0.5], max = [0.75, 1.0] }\n",
            ),
        );
    }

    fn shown(ui: &Ui<'_, '_>, path: &str) -> bool {
        let tree = &ui.windows.window(ui.id(NAME).unwrap()).unwrap().tree;
        tree.is_visible(ui.control(NAME, path).unwrap())
    }

    fn sent<'a>(ui: &'a Ui<'_, '_>) -> Vec<&'a Request> {
        ui.effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Send(request) => Some(request),
                _ => None,
            })
            .collect()
    }

    fn open(fortune: &mut Fortune, ui: &mut Ui<'_, '_>, token: u32) {
        fortune.observe(
            ui,
            &ServerMessage::FortuneOpen {
                npc: None,
                token,
                cards: 3,
            },
        );
    }

    /// Picks card 2, draws, and answers with `fortune` and an `ok` result at `now`.
    fn draw(fortune: &mut Fortune, ui: &mut Ui<'_, '_>, id: u16) {
        fortune.input(ui, &press(ui, NAME, &card_button(2)));
        fortune.input(ui, &click(ui, NAME, "btn_ok"));
        let (seq, _) = fortune.session.as_ref().unwrap().draw.unwrap();
        let token = fortune.session.as_ref().unwrap().token;
        fortune.observe(ui, &ServerMessage::FortuneCard { token, fortune: id });
        fortune.observe(
            ui,
            &ServerMessage::ItemResult {
                seq,
                code: ItemCode::Ok,
                detail: None,
            },
        );
    }

    #[test]
    fn ixc_061_time_runs_at_the_rate_and_gates_ok_and_fade_strings() {
        let mut fixture =
            fixture_with("[ixc.fortune]\nrate = 2.0\n[ixc.fortune.fade_strings]\npick = ['str_hint']\n");
        tables(&mut fixture);
        let mut fortune = Fortune::default();
        let alpha = |ui: &mut Ui<'_, '_>| match &ui.node_mut(NAME, "base_pick/str_hint").unwrap().kind {
            NodeKind::Text(style) => style.colour >> 24,
            _ => unreachable!(),
        };
        fixture.ui(10.0, |ui| {
            open(&mut fortune, ui, 8);
            assert_eq!(alpha(ui), 0);
            assert!(!shown(ui, "btn_ok"));
        });
        // Time doubles with the rate: 0.4 s is time 0.8.
        fixture.ui(10.4, |ui| {
            fortune.reconcile(ui);
            assert_eq!(alpha(ui), 204);
            assert!(!shown(ui, "btn_ok"));
        });
        fixture.ui(10.6, |ui| {
            fortune.reconcile(ui);
            assert_eq!(alpha(ui), 255);
            assert!(shown(ui, "btn_ok"));
            // The card page starts at time 0 again.
            fortune.input(ui, &press(ui, NAME, &card_button(0)));
            fortune.input(ui, &click(ui, NAME, "btn_ok"));
            fortune.reconcile(ui);
            assert_eq!(fortune.session.as_ref().unwrap().page, Page::Card);
            assert!(!shown(ui, "btn_ok"));
        });
        // After time 1 the card page waits for the drawn fortune.
        fixture.ui(11.2, |ui| {
            fortune.reconcile(ui);
            assert!(!shown(ui, "btn_ok"));
            fortune.observe(ui, &ServerMessage::FortuneCard { token: 8, fortune: 5 });
            fortune.observe(
                ui,
                &ServerMessage::ItemResult {
                    seq: 0,
                    code: ItemCode::Ok,
                    detail: None,
                },
            );
            fortune.reconcile(ui);
            assert!(shown(ui, "btn_ok"));
        });
    }

    #[test]
    fn ixc_062_picking_offsets_the_card_draws_on_ok_and_pulses_the_light() {
        let mut fixture = fixture_with("[ixc.fortune]\npick_offset = 7\n");
        tables(&mut fixture);
        let mut fortune = Fortune::default();
        fixture.ui(0.0, |ui| open(&mut fortune, ui, 8));
        fixture.ui(1.5, |ui| {
            fortune.reconcile(ui);
            // OK with no card picked does nothing.
            fortune.input(ui, &click(ui, NAME, "btn_ok"));
            assert!(ui.effects.is_empty());
            assert_eq!(fortune.session.as_ref().unwrap().page, Page::Pick);
            let top = |ui: &mut Ui<'_, '_>, index| ui.node_mut(NAME, &card_button(index)).unwrap().rect[1];
            let visual =
                |ui: &mut Ui<'_, '_>, index| ui.node_mut(NAME, &card_button(index)).unwrap().button_visual;
            let rest = [top(ui, 0), top(ui, 2)];
            fortune.input(ui, &press(ui, NAME, &card_button(0)));
            fortune.reconcile(ui);
            assert_eq!(top(ui, 0), rest[0] + 7);
            assert_eq!(visual(ui, 0), ButtonVisual::Pressed);
            fortune.input(ui, &press(ui, NAME, &card_button(2)));
            fortune.reconcile(ui);
            assert_eq!([top(ui, 0), top(ui, 2)], [rest[0], rest[1] + 7]);
            assert_eq!(visual(ui, 2), ButtonVisual::Pressed);
            assert_eq!(visual(ui, 0), ButtonVisual::Normal);

            // The light grows the card by (p + base) x width, p a triangle wave of the amplitude.
            let id = ui.id(NAME).unwrap();
            let card = ui.control(NAME, &card_button(2)).unwrap();
            if let Some(node) = ui.node_mut(NAME, "img_light")
                && let NodeKind::Image { texture, .. } = &mut node.kind
            {
                *texture = Some("textures/light.ktx2".into());
            }
            let tree = &ui.windows.window(id).unwrap().tree;
            let [l, t, r, b] = tree.node(card).unwrap().rect.map(|value| value as f32);
            let visuals = Visuals {
                data: &ui.data,
                bindings: ui.bindings,
                now: ui.now,
            };
            for (time, grow) in [(0.0, 0.05), (0.25, 0.1), (0.5, 0.05), (0.125, 0.075)] {
                let mut list = UiDrawList::default();
                light(tree, card, &visuals, time, &mut list);
                let g = grow * (r - l);
                let [ql, qt, qr, qb] = list.quads[0].rect;
                for (got, want) in [(ql, l - g), (qt, t - g), (qr, r + g), (qb, b + g)] {
                    assert!((got - want).abs() < 1e-3, "{time}: {got} != {want}");
                }
            }

            fortune.input(ui, &click(ui, NAME, "btn_ok"));
            assert!(matches!(
                sent(ui).as_slice(),
                [Request::FortuneDraw {
                    seq: 0,
                    token: 8,
                    pick: 2
                }]
            ));
            fortune.reconcile(ui);
            assert!(shown(ui, "base_card") && !shown(ui, "base_pick"));
            assert!(ui.core.notices.is_empty());
        });
    }

    // UIS-030A (#234): cards authored as toggles, clicked through the pointer's walk in turn, back and forth and twice
    // on one. After each click, on the click's frame, a frame with the cursor still on the card and one with it away,
    // exactly the picked card is checked and drawn pressed; a click on the picked card keeps it picked.
    #[test]
    fn uis_030a_234_toggle_cards_show_only_the_picked_one_pressed() {
        let mut fixture = fixture_with("[ixc.fortune]\npick_offset = 0\n");
        tables(&mut fixture);
        let mut fortune = Fortune::default();
        let cards = [0, 2, 6, 13].map(card_button).to_vec();
        fixture.ui(0.0, |ui| {
            fortune.observe(
                ui,
                &ServerMessage::FortuneOpen {
                    npc: None,
                    token: 8,
                    cards: 14,
                },
            );
            assert!(cards.iter().all(|card| shown(ui, card)));
            open_group(ui, NAME, "base_pick");
            make_toggles(ui, NAME, &cards);
        });
        for (step, card) in [2_u8, 0, 2, 2, 13, 6, 6, 0].into_iter().enumerate() {
            let path = card_button(card);
            let (on, away) = fixture.ui(0.0, |ui| points(ui, NAME, &path));
            let still = MouseButtonState::default();
            let frames = [(on, CLICK[0]), (on, CLICK[1]), (on, still), (away, still)];
            for (index, (point, left)) in frames.into_iter().enumerate() {
                let frame = fixture.pass(point, left);
                fixture.ui(0.0, |ui| {
                    fortune.input(ui, &frame);
                    fortune.reconcile(ui);
                    if index > 0 {
                        assert_eq!(fortune.session.as_ref().unwrap().pick, Some(card), "click {step}");
                        assert_one_down(ui, NAME, &cards, &path, &format!("click {step}, frame {index}"));
                    }
                });
            }
        }
    }

    #[test]
    fn ixc_063_card_flight_cycle_loops_and_the_drawn_row() {
        let mut fixture = fixture_with("[ixc.fortune]\ncycle = 3.0\n");
        tables(&mut fixture);
        let mut fortune = Fortune::default();
        fixture.ui(0.0, |ui| {
            open(&mut fortune, ui, 8);
            // A card before any draw cannot advance the page.
            fortune.observe(ui, &ServerMessage::FortuneCard { token: 8, fortune: 5 });
            assert!(fortune.session.as_ref().unwrap().fortune.is_none());
        });
        fixture.ui(2.0, |ui| {
            fortune.reconcile(ui);
            fortune.input(ui, &press(ui, NAME, &card_button(2)));
            fortune.input(ui, &click(ui, NAME, "btn_ok"));
        });
        // Halfway through the flight the image is halfway between the card and its own rectangle.
        fixture.ui(2.5, |ui| {
            fortune.reconcile(ui);
            let from = ui.layout_rect(NAME, &card_button(2)).unwrap();
            let to = ui.layout_rect(NAME, "base_card/img_card_flying").unwrap();
            let rect = ui.node_mut(NAME, "base_card/img_card_flying").unwrap().rect;
            let half: Vec<_> = from
                .iter()
                .zip(to)
                .map(|(a, b)| (f64::from(*a) * 0.5 + f64::from(b) * 0.5).round() as i32)
                .collect();
            assert_eq!(rect.to_vec(), half);
            // The fortune arrives before time 1: OK waits for time 1.
            fortune.observe(ui, &ServerMessage::FortuneCard { token: 8, fortune: 5 });
            fortune.observe(
                ui,
                &ServerMessage::ItemResult {
                    seq: 0,
                    code: ItemCode::Ok,
                    detail: None,
                },
            );
            assert_eq!(fortune.session.as_ref().unwrap().fortune, Some(5));
            fortune.input(ui, &click(ui, NAME, "btn_ok"));
            assert_eq!(fortune.session.as_ref().unwrap().page, Page::Card);
            // With a cycle of 3, time returns to 1 each time it passes 3.
            let session = fortune.session.as_ref().unwrap();
            for (elapsed, time) in [(0.5, 0.5), (2.5, 2.5), (3.5, 1.5), (5.5, 1.5)] {
                assert!((session.time(session.since + elapsed, ui.data.profile) - time).abs() < 1e-9);
            }
        });
        fixture.ui(3.1, |ui| {
            fortune.reconcile(ui);
            fortune.input(ui, &click(ui, NAME, "btn_ok"));
            assert_eq!(fortune.session.as_ref().unwrap().page, Page::Result);
        });
        // A sequence without repeat is hidden after its last frame.
        let once = Frames {
            path: String::new(),
            frames: vec!["first", "last"],
            timing: Timing::Loop {
                start: 1.0,
                rate: 2.0,
                repeat: false,
            },
        };
        assert_eq!(once.sample(1.6), Some(("last", 1.0)));
        assert_eq!(once.sample(2.1), None);
        // An empty sequence draws nothing.
        let empty = Frames {
            frames: vec![],
            ..once
        };
        assert_eq!(empty.sample(1.5), None);
    }

    #[test]
    fn ixc_064_result_page_text_picture_stars_and_unknown_fortunes() {
        let mut fixture = fixture();
        tables(&mut fixture);
        let mut fortune = Fortune::default();
        for (token, id, title, lines, stars) in [
            (8, 6, "Other result", ["A", "B", "C"], 3),
            (9, 5, "One result", ["First", "Second", ""], 2),
        ] {
            fixture.ui(0.0, |ui| open(&mut fortune, ui, token));
            fixture.ui(1.5, |ui| {
                fortune.reconcile(ui);
                draw(&mut fortune, ui, id);
            });
            fixture.ui(3.0, |ui| {
                fortune.reconcile(ui);
                fortune.input(ui, &click(ui, NAME, "btn_ok"));
                assert_eq!(fortune.session.as_ref().unwrap().page, Page::Result);
                assert_eq!(label(ui, NAME, "base_result/str_title"), title);
                // Lines beyond the controls are dropped and surplus lines are cleared on each draw.
                for (index, line) in lines.into_iter().enumerate() {
                    assert_eq!(label(ui, NAME, &format!("base_result/str_line_{index}")), line);
                }
                fortune.reconcile(ui);
                assert!(!shown(ui, "base_result/img_star_0"));
                let id = ui.id(NAME).unwrap();
                let card = ui.control(NAME, "base_result/img_card").unwrap();
                let visuals = Visuals {
                    data: &ui.data,
                    bindings: ui.bindings,
                    now: ui.now,
                };
                let tree = &ui.windows.window(id).unwrap().tree;
                let quad = picture(&visuals, tree, card, fortune.session.as_ref().unwrap().fortune.unwrap()).unwrap();
                assert_eq!(quad.uv, [0.25, 0.5, 0.75, 1.0]);
                assert!(matches!(quad.texture, UiTexture::MappedAsset { ref id, .. } if id == "textures/card.ktx2"));
            });
            fixture.ui(4.1, |ui| {
                fortune.reconcile(ui);
                for index in 0..3 {
                    assert_eq!(shown(ui, &format!("base_result/img_star_{index}")), index < stars);
                }
            });
        }
        // A reply naming an unknown fortune closes the token.
        fixture.ui(5.0, |ui| open(&mut fortune, ui, 10));
        fixture.ui(6.5, |ui| {
            fortune.reconcile(ui);
            ui.effects.clear();
            draw(&mut fortune, ui, 99);
            assert!(matches!(
                sent(ui).last(),
                Some(Request::FortuneClose {
                    token: 10,
                    reason: FortuneCloseReason::Closed
                })
            ));
            assert!(!ui.visible(NAME));
        });
    }

    #[test]
    fn ixc_065_accepting_sends_the_token_hides_and_prints_a_refusal() {
        let mut fixture = fixture();
        tables(&mut fixture);
        let mut fortune = Fortune::default();
        fixture.ui(0.0, |ui| open(&mut fortune, ui, 8));
        fixture.ui(1.5, |ui| {
            fortune.reconcile(ui);
            draw(&mut fortune, ui, 5);
        });
        fixture.ui(3.0, |ui| {
            fortune.reconcile(ui);
            fortune.input(ui, &click(ui, NAME, "btn_ok"));
        });
        fixture.ui(4.5, |ui| {
            fortune.reconcile(ui);
            fortune.input(ui, &click(ui, NAME, "btn_ok"));
            assert!(matches!(
                sent(ui).as_slice(),
                [Request::FortuneAccept { seq: 1, token: 8 }]
            ));
            assert!(!ui.visible(NAME));
            assert!(fortune.observe(
                ui,
                &ServerMessage::ItemResult {
                    seq: 1,
                    code: ItemCode::Cooldown,
                    detail: None,
                },
            ));
            assert_eq!(
                ui.core.notices.last().map(|notice| notice.text.as_str()),
                Some("cooldown")
            );
        });
    }
}

//! Profile notice routing and timed HUD presentation (HUD-130 to HUD-140).

use std::collections::VecDeque;

use cs_formats::{
    layout::{Font, NodeKind},
    strings::{
        StringId,
        format::{Formatter, Value},
        markup::{self, Span, Style},
    },
    table::{RowRef, Table, Value as Column},
};
use cs_profile::{
    Profile, ProfileValue,
    engine::{
        hud::{
            self, ChatRoute, HudSettings, HudString, NoticeQueue, NoticeShow, TextEffect, TextStyle,
            TextStyleRole, WindowRole,
        },
        zone::{ARRIVAL_CLOCK, ARRIVAL_COLOUR, ARRIVAL_TIMING, DEFAULT_NOTICE_COLOUR},
    },
};
use cs_ui::{
    NodeId, UiRuntime,
    controls::Controls,
    draw::UiDrawList,
    text::{TextDraw, TextError, TextMetrics},
    tree::{UiNode, UiTree},
    windows::WindowManager,
};
use cs_world::zone::{AreaEvent, AreaSettings, AreaState};

use super::{
    EarlyInfo, Event, Hud, Line, LineRoute, Text,
    minimap::{self, MapDraw},
    windows::Lookup,
};
use crate::session::messages::ServerMessage;

#[derive(Debug)]
struct TopEntry {
    line: Line,
    timing: NoticeQueue,
}

#[derive(Debug)]
struct TimedLine {
    line: Line,
    start: f64,
}

#[derive(Debug)]
struct Banner {
    spans: Vec<Span>,
    colour: u32,
    start: f64,
    times: [f64; 3],
}

#[derive(Debug, Default)]
pub(super) struct Notices {
    queue: VecDeque<TopEntry>,
    alpha: f64,
    updated: Option<f64>,
    starts: f64,
    x: f32,
    centre: Option<TimedLine>,
    ticker: Option<TimedLine>,
    /// When [Hud::pause_ticker] last ran (HUD-035, Q-2407).
    ticker_tick: Option<f64>,
    banner: Option<Banner>,
    arrival: Option<(u16, f64, bool)>,
    warp_arrival: bool,
    /// A top notice joined the queue since the strip's last update: a new reason to show the strip, even while
    /// hide-all keeps the HUD hidden (UIS-023, Q-1736).
    top_arrived: bool,
    pub areas: AreaState,
}

impl Notices {
    fn top_active(&self) -> bool {
        self.alpha > 0.0 || !self.queue.is_empty()
    }

    fn top(&mut self, line: Line, timing: NoticeQueue, now: f64, settings: &HudSettings) {
        if timing.passes == 0 {
            return;
        }
        let replace = match timing.queue {
            0 | 1 => self
                .queue
                .front()
                .filter(|entry| entry.timing.queue <= 1)
                .map(|_| 0),
            2 => self.queue.iter().position(|entry| entry.timing.queue == 2),
            _ => None,
        };
        let entry = TopEntry { line, timing };
        if let Some(index) = replace {
            if let Some(slot) = self.queue.get_mut(index) {
                *slot = entry;
                self.top_arrived = true;
            }
            if index == 0 {
                self.starts = now;
            }
        } else if self.queue.len() >= usize::from(settings.top_notice_max) {
            tracing::warn!(queue = timing.queue, "top notice queue is full");
        } else if timing.queue <= 1 || self.queue.is_empty() {
            if self.queue.is_empty() {
                self.updated = Some(now);
            }
            self.queue.push_front(entry);
            self.starts = now;
            self.top_arrived = true;
        } else {
            self.queue.push_back(entry);
            self.top_arrived = true;
        }
    }

    fn advance_top(
        &mut self,
        now: f64,
        region_width: f32,
        scale: f32,
        settings: &HudSettings,
        mut measure: impl FnMut(&str) -> f32,
    ) {
        let previous = self.updated.replace(now).unwrap_or(now);
        let fade = f64::from(settings.top_notice_fade);
        let mut empty_at = previous;
        if !self.queue.is_empty() {
            if self.alpha < 1.0 {
                let opaque_at = previous + fade * (1.0 - self.alpha);
                self.starts = self.starts.max(opaque_at);
                self.alpha = if fade == 0.0 {
                    1.0
                } else {
                    (self.alpha + (now - previous) / fade).min(1.0)
                };
            }
            while let Some(entry) = self.queue.front() {
                let width = measure(&entry.line.text);
                let time = (now - self.starts).max(0.0);
                let inset = 15.0 * scale;
                let speed = settings.top_notice_speed * scale;
                let queue_zero = entry.timing.queue == 0;
                let fits = width <= region_width - inset;
                let passes = f64::from(entry.timing.passes);
                let (duration, x) = if queue_zero && fits {
                    (f64::from(settings.top_notice_hold) * passes, inset)
                } else {
                    let hold = if queue_zero {
                        f64::from(settings.top_notice_hold_long)
                    } else {
                        0.0
                    };
                    let pass = f64::from((region_width + width) / speed);
                    let first = if queue_zero {
                        f64::from((inset + width) / speed)
                    } else {
                        pass
                    };
                    let after_hold = (time - hold).max(0.0);
                    let x = if queue_zero && after_hold < first {
                        inset - after_hold as f32 * speed
                    } else if pass > 0.0 {
                        region_width - (after_hold - first).rem_euclid(pass) as f32 * speed
                    } else {
                        region_width
                    };
                    // Ordinary notices start at the right edge, including the first pass.
                    let x = if !queue_zero && time < pass {
                        region_width - time as f32 * speed
                    } else {
                        x
                    };
                    (hold + first + (passes - 1.0) * pass, x)
                };
                self.x = x;
                if now < self.starts + duration {
                    return;
                }
                self.starts += duration;
                empty_at = self.starts;
                self.queue.pop_front();
            }
        }
        self.alpha = if fade == 0.0 {
            0.0
        } else {
            (self.alpha - (now - empty_at) / fade).max(0.0)
        };
    }

    fn banner(&mut self, line: Line, spans: Option<Vec<Span>>, now: f64, times: [f64; 3]) {
        self.banner = Some(Banner {
            spans: spans.unwrap_or_else(|| {
                vec![Span {
                    text: line.text,
                    style: Style::default(),
                }]
            }),
            colour: line.colour,
            start: now,
            times,
        });
    }

    fn place_banner(&mut self, profile: &Profile, line: Line, now: f64, times: [f64; 3]) {
        let mut spans =
            markup::parse_with_policy(&line.text, cs_profile::engine::ui::unknown_markup(profile));
        // An explicit break means the place-name separator has already been expanded.
        if !spans.iter().any(|span| span.text.contains('\n'))
            && let Some(span) = spans.iter_mut().find(|span| span.text.contains('/'))
        {
            span.text = span.text.replacen('/', "\n", 1);
        }
        self.banner = Some(Banner {
            spans,
            colour: line.colour,
            start: now,
            times,
        });
    }

    pub fn schedule_arrival(&mut self, zone: u16, now: f64, entering: bool) {
        self.areas = AreaState::default();
        self.arrival = Some((zone, now, entering));
        self.warp_arrival = false;
    }

    pub fn arrival(
        &mut self,
        text: Text<'_>,
        settings: &HudSettings,
        row: Option<RowRef<'_>>,
        zone: u16,
        now: f64,
    ) {
        let Some((_, received, entering)) = self.arrival.filter(|(id, _, _)| *id == zone) else {
            return;
        };
        self.arrival = None;
        let warp_arrival = std::mem::take(&mut self.warp_arrival);
        let Some(row) = row else { return };
        if entering && !settings.banner_arrival_on_enter
            || matches!(row.get("arrival_notice"), Some(Column::Bool(false)))
            || !warp_arrival && matches!(row.get("arrival_warp_list_only"), Some(Column::Bool(true)))
        {
            return;
        }
        if let Some(Column::Text(name)) = row.get("name") {
            let start = if text.profile.str(ARRIVAL_CLOCK) == Some("zone_change") {
                received
            } else {
                now
            };
            let rgba = text
                .profile
                .int(ARRIVAL_COLOUR)
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or(DEFAULT_NOTICE_COLOUR);
            self.place_banner(
                text.profile,
                Line {
                    text: text.format(name, &[]),
                    colour: rgba_to_argb(rgba),
                },
                start,
                banner_times(text.profile),
            );
        }
    }
}

fn banner_times(profile: &Profile) -> [f64; 3] {
    let mut result = [1.5, 3.0, 1.0];
    for (output, input) in result
        .iter_mut()
        .zip(profile.list(ARRIVAL_TIMING).into_iter().flatten())
    {
        if let cs_profile::ProfileValue::Float(time) = input {
            *output = *time;
        }
    }
    result
}

fn rgba_to_argb(rgba: u32) -> u32 {
    let [r, g, b, a] = rgba.to_le_bytes();
    u32::from_be_bytes([a, r, g, b])
}

fn argb_to_rgba(argb: u32) -> u32 {
    let [a, r, g, b] = argb.to_be_bytes();
    u32::from_le_bytes([r, g, b, a])
}

fn alpha(now: f64, start: f64, [fade_in, hold, fade_out]: [f64; 3]) -> Option<f64> {
    let elapsed = (now - start).max(0.0);
    if elapsed < fade_in {
        Some(elapsed / fade_in)
    } else if elapsed < fade_in + hold {
        Some(1.0)
    } else if elapsed < fade_in + hold + fade_out {
        Some(1.0 - (elapsed - fade_in - hold) / fade_out)
    } else {
        None
    }
}

const ONE_PASS: NoticeQueue = NoticeQueue { queue: 3, passes: 1 };

impl Hud {
    pub(crate) fn mark_warp_arrival(&mut self) {
        self.notices.warp_arrival = true;
    }

    pub(crate) fn schedule_entry_banner(&mut self, now: f64) {
        self.notices.schedule_arrival(self.zone, now, true);
    }

    pub(crate) fn settle_notices(
        &mut self,
        ui: &mut WindowManager,
        controls: &mut Controls,
        text: Text<'_>,
        zones: Option<&Table>,
        active_zone: Option<u16>,
        now: f64,
    ) {
        self.update_notices(ui, controls, text, now);
        self.present_chat_notices(text, now);
        if let Some(zone) = active_zone {
            self.notices
                .arrival(text, &self.settings, minimap::zone_row(zones, zone), zone, now);
        }
    }

    pub(crate) fn update_zone_content(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        (id, zone): (u16, &cs_formats::zone::Zone),
        zones: Option<&Table>,
        [x, _, z]: [f32; 3],
        now: f64,
    ) {
        if id == self.zone {
            self.minimap.set_bounds(zone.header.map_min, zone.header.map_max);
            self.notices
                .arrival(text, &self.settings, minimap::zone_row(zones, id), id, now);
            self.area_actions(ui, text, &zone.areas, [x, z], now);
        }
    }

    pub(crate) fn draw(
        &self,
        ui: &UiRuntime,
        controls: &mut Controls,
        list: &mut UiDrawList,
        scene: MapDraw<'_>,
        now: f64,
        content: &crate::front::roles::FrontContent,
    ) {
        let root = |role| self.windows.tree(&ui.windows, role).and_then(UiTree::root);
        let [map, top, task] = [WindowRole::Minimap, WindowRole::TopNotice, WindowRole::TaskBar].map(root);
        let skills = root(WindowRole::Skills);
        let buffs = root(WindowRole::BuffBar);
        let profile = scene.text.profile;
        let options = cs_profile::engine::items_ui::Options::from_profile(profile);
        let items = crate::front::item_runtime::data(
            content,
            scene.text.language,
            &self.items.player,
            &self.items.rows,
            &options,
        );
        ui.draw_with_overlay(
            controls,
            list,
            |controls, tree, list| {
                if tree.is_some_and(|tree| tree.root().is_some_and(|root| !tree.is_visible(root))) {
                    return;
                }
                let quads_start = list.quads.len();
                let model = tree
                    .and_then(UiTree::root)
                    .and_then(|root| scene.area_models.iter().find(|model| model.root == root));
                let result = match tree {
                    None if !ui.boxes_hidden => self.draw_banners(&ui.windows, controls, list, profile, now),
                    None => Ok(()),
                    Some(tree) if map.is_some() && tree.root() == map => {
                        self.draw_minimap(tree, controls, list, scene, ui, now)
                    }
                    Some(tree) if scene.world_map.is_some_and(|map| Some(map.root) == tree.root()) => {
                        if let Some(map) = scene.world_map {
                            controls
                                .draw_control_tree(tree, map.root, &map.popups, list)
                                .and_then(|()| {
                                    map.war.draw(controls, list, tree.scale().factor() as f32)?;
                                    list.quads.extend(map.quads.iter().cloned());
                                    for &popup in &map.popups {
                                        if tree.is_visible(popup) {
                                            controls.draw_control_tree(tree, popup, &[], list)?;
                                        }
                                    }
                                    Ok(())
                                })
                        } else {
                            Ok(())
                        }
                    }
                    // HUD-133: `text_notice` is only the region the queued notice is drawn in; its
                    // layout text is never drawn, with or without a notice.
                    Some(tree) if top.is_some() && tree.root() == top => {
                        self.draw_notice_window(tree, controls, list, profile)
                    }
                    Some(tree) if task.is_some() && tree.root() == task => {
                        self.draw_ticker(tree, controls, list, profile, now)
                    }
                    Some(tree) if buffs.is_some() && tree.root() == buffs => {
                        use cs_ui::UiBehaviour;
                        controls.draw_tree(tree, list);
                        self.buffs.draw(list, now, profile);
                        Ok(())
                    }
                    Some(tree) if skills.is_some() && tree.root() == skills => {
                        use cs_ui::UiBehaviour;
                        controls.draw_tree(tree, list);
                        self.skill_window.draw(tree, profile, list);
                        self.items
                            .hotkey
                            .cooldowns
                            .draw_window(&self.skill_window, tree, &items, now, list);
                        Ok(())
                    }
                    Some(tree) if let Some(model) = model => crate::items::preview::draw_with_model(
                        controls,
                        tree,
                        (model.root, &[]),
                        Some((model.area, model.quad.clone())),
                        list,
                    ),
                    Some(tree) => self
                        .items
                        .merchants
                        .draw_extras(
                            (&self.items.core, &ui.windows, &self.windows.m13, &items, now),
                            controls,
                            tree,
                            list,
                        )
                        .or_else(|| {
                            self.items.familiars.draw(
                                &self.items.core,
                                (&ui.windows, &self.windows.m13),
                                (&items, now),
                                controls,
                                tree,
                                list,
                            )
                        })
                        .or_else(|| {
                            self.items.merchants.draw(
                                &self.items.core,
                                &ui.windows,
                                &items,
                                controls,
                                tree,
                                list,
                            )
                        })
                        .unwrap_or_else(|| {
                            self.items.draw_window(
                                &ui.windows,
                                &self.item_windows,
                                &items,
                                controls,
                                tree,
                                list,
                            )
                        }),
                };
                if let Some(root) = tree.and_then(UiTree::root)
                    && let Some(alpha) = self
                        .items
                        .familiars
                        .balloon_alpha(&ui.windows, root, profile, now)
                {
                    for quad in list.quads.iter_mut().skip(quads_start) {
                        quad.colour = (quad.colour & 0x00ffffff)
                            | (((quad.colour >> 24) as f32 * alpha).round() as u32) << 24;
                    }
                }
                if let Some(root) = tree.and_then(UiTree::root) {
                    if let Some(help) = scene.helper.filter(|help| help.root == root)
                        && let Err(error) = help.draw(controls, list)
                    {
                        tracing::warn!(%error, "journal help drawing failed");
                    }
                    scene.nqp.draw(root, quads_start, list);
                    if let Some(preview) = scene.symbol_preview.filter(|preview| preview.root == root) {
                        preview.draw(controls, list);
                    }
                    list.quads.extend(
                        scene
                            .party_overlay
                            .iter()
                            .filter(|(owner, _)| *owner == root)
                            .map(|(_, quad)| quad.clone()),
                    );
                    // UIS-065: then the window's overlays, drawn again over those icons (a count over its icon).
                    if let Some(tree) = tree {
                        for &(_, control) in scene
                            .overlay_controls
                            .iter()
                            .filter(|&&(owner, control)| owner == root && tree.is_visible(control))
                        {
                            if let Err(error) = controls.draw_control_tree(tree, control, &[], list) {
                                tracing::warn!(%error, "overlay drawing failed");
                            }
                        }
                    }
                }
                if let Err(error) = result {
                    tracing::warn!(%error, "HUD drawing failed");
                }
            },
            |controls, list| {
                if self.items.inventory.draws_hand() {
                    if let Err(error) =
                        self.items
                            .hotkey
                            .skills
                            .draw_hand(&items, self.items.core.cursor, controls, list)
                    {
                        tracing::warn!(%error, "skill drag drawing failed");
                    }
                    self.items.core.draw_hand(&items, &ui.windows, list);
                    self.items.hotkey.draw_hand(&self.items.core, &items, list);
                }
            },
        );
        if ui.messages.focused().is_none()
            && let Some((point, value, colour)) = scene.world_map.and_then(|map| map.tooltip.as_ref())
            && let Err(error) = controls.draw_pointer_tooltip(
                &ui.windows,
                list,
                cs_ui::input::CursorPosition {
                    x: f64::from(point[0]),
                    y: f64::from(point[1]),
                },
                value,
                Some(*colour),
            )
        {
            tracing::warn!(%error, "map tooltip draw failed");
        }
        if ui.messages.focused().is_none()
            && let Some(point) = self.items.core.cursor
            && let Some(text) = crate::m13::familiars::status_tooltip(
                &ui.windows,
                &self.windows.m13,
                &items,
                &self.items.familiars,
                point,
            )
            && let Err(error) = controls.draw_pointer_tooltip(&ui.windows, list, point, &text, None)
        {
            tracing::warn!(%error, "familiar status tooltip draw failed");
        }
        if ui.messages.focused().is_none()
            && let Some((point, value, colour)) =
                self.buffs
                    .tooltip(&items, scene.text, now, controls.pointer_tooltip_delay())
            && let Err(error) = controls.draw_pointer_tooltip(&ui.windows, list, point, &value, Some(colour))
        {
            tracing::warn!(%error, "buff tooltip draw failed");
        }
    }

    pub(crate) fn notice(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        filter: Option<&Table>,
        message: &ServerMessage,
        now: f64,
    ) -> Option<Line> {
        let ServerMessage::Notice {
            kind,
            text: id,
            args,
            literal,
            from,
        } = message
        else {
            return None;
        };
        let value = match (id, literal) {
            (Some(id), None) => text.positional(id, args),
            (None, Some(value)) => value.clone(),
            (Some(id), Some(value)) => text.with_literal(id, args, value),
            (None, None) => return None,
        };
        self.notice_kind(
            ui,
            text,
            filter,
            (kind, value, from.as_deref()),
            now,
            id.as_ref().map(|id| (id, args.as_slice(), literal.as_deref())),
        )
    }

    pub(crate) fn present_chat_notices(&mut self, text: Text<'_>, now: f64) {
        for event in self.chat.take_notices() {
            if let Event::ChatNotice { route, timing, line } = &event {
                let show = match route {
                    ChatRoute::TopNotice => NoticeShow::Top,
                    ChatRoute::Centre => NoticeShow::Centre,
                    ChatRoute::Ticker => NoticeShow::Ticker,
                    _ => continue,
                };
                self.present(text, (show, timing.unwrap_or(ONE_PASS)), line.clone(), now, None);
                self.events.push(event);
            }
        }
    }

    pub(crate) fn notice_kind(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        filter: Option<&Table>,
        (kind, value, from): (&str, String, Option<&str>),
        now: f64,
        template: Option<BannerTemplate<'_>>,
    ) -> Option<Line> {
        let mut kinds = hud::notices(text.profile);
        let key = if kinds.contains_key(kind) { kind } else { "system" };
        let Some(kind) = kinds.remove(key) else {
            self.present(
                text,
                (NoticeShow::Banner, ONE_PASS),
                Line {
                    text: value,
                    colour: 0xffffffff,
                },
                now,
                template.map(|template| banner_spans(text, template)),
            );
            return None;
        };
        let route = match kind.show {
            NoticeShow::Chat => Some((ChatRoute::Chat, LineRoute::Chat)),
            NoticeShow::Info => {
                // HUD-130 (Q-2509): the fallback to `chat` is for a profile without an `info_box`; a notice
                // that comes before the box is built waits for it in HUD-015's queue.
                if self.info_box && !self.windows.has_layout(ui, WindowRole::InfoBox) {
                    self.chat.set_time(now);
                    let made = self
                        .chat
                        .notice_line(text, (key, &kind), value, from, ChatRoute::Info);
                    if let Some((channel, line, shown)) = made {
                        let from = from.map(str::to_owned);
                        self.queue_early(EarlyInfo::Notice {
                            channel,
                            from,
                            line,
                            shown,
                        });
                    }
                    return None;
                }
                let route = if self.info_box {
                    ChatRoute::Info
                } else {
                    ChatRoute::Chat
                };
                Some((route, LineRoute::InfoWithChatFallback))
            }
            _ => None,
        };
        if let Some((route, record_route)) = route {
            self.chat.set_time(now);
            if let Some(line) = self.chat.notice(text, (key, &kind), value, from, route) {
                self.append_line(ui, record_route, line);
            }
            return None;
        }
        let channel = kind.channel.as_ref().and_then(|name| {
            hud::chat_channels(text.profile)
                .into_iter()
                .find(|channel| channel.name == *name)
        });
        if channel.as_ref().is_some_and(|channel| !channel.shown) {
            return None;
        }
        let word_filter = kind.word_filter || channel.as_ref().is_some_and(|channel| channel.word_filter);
        let from = from.filter(|_| kind.named);
        let spans = if kind.show == NoticeShow::Banner {
            template.map(|template| banner_spans(text, template))
        } else {
            None
        };
        let visible = spans
            .as_ref()
            .map(|spans| spans.iter().map(|span| span.text.as_str()).collect::<String>());
        let plain = visible.clone().unwrap_or(value);
        let value = named(text, self.filter(plain, filter, word_filter), from);
        let spans = spans.filter(|_| visible.as_ref() == Some(&value));
        let line = Line {
            text: value,
            colour: notice_colour(text.profile, key, kind.show, kind.colour),
        };
        self.present(text, (kind.show, kind.timing), line, now, spans)
    }

    fn present(
        &mut self,
        text: Text<'_>,
        (show, timing): (NoticeShow, NoticeQueue),
        mut line: Line,
        now: f64,
        spans: Option<Vec<Span>>,
    ) -> Option<Line> {
        if !matches!(show, NoticeShow::Box | NoticeShow::Banner) {
            line.text = line.text.replace(['\r', '\n'], " ");
        }
        match show {
            NoticeShow::Top => self.notices.top(line, timing, now, &self.settings),
            NoticeShow::Centre => self.notices.centre = Some(TimedLine { line, start: now }),
            NoticeShow::Ticker => self.notices.ticker = Some(TimedLine { line, start: now }),
            NoticeShow::Banner => self.notices.banner(line, spans, now, banner_times(text.profile)),
            NoticeShow::Chat | NoticeShow::Info => {}
            NoticeShow::Box => return Some(line),
        }
        None
    }

    /// Runs the action of a firing zone area (ZON-061): `notice` places the banner and `chat`
    /// prints an information line (HUD-015) in the area's colour, by default the `system` channel's.
    fn area_actions(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        areas: &[cs_formats::zone::Area],
        point: [f32; 2],
        now: f64,
    ) {
        let system = argb_to_rgba(super::system_line_colour(text.profile));
        let settings = AreaSettings::from_profile(text.profile, system);
        let mut banner = None;
        let mut chat = None;
        self.notices
            .areas
            .update(areas, point, settings, |event| match event {
                AreaEvent::Notice {
                    text: id,
                    colour,
                    timing,
                } => {
                    banner = Some((
                        Line {
                            text: text.format(id, &[]),
                            colour: rgba_to_argb(colour),
                        },
                        timing,
                    ));
                }
                AreaEvent::Chat { text: id, colour } => {
                    // ZON-061 (Q-1571): a chat line drops the tags, as `ui.markup.unknown = hide`
                    // would, and shows plain text; a notice keeps its markup.
                    let plain = markup::parse_with_policy(&text.format(id, &[]), markup::UnknownTags::Hide)
                        .into_iter()
                        .map(|span| span.text)
                        .collect();
                    chat = Some(Line {
                        text: plain,
                        colour: rgba_to_argb(colour),
                    });
                }
                AreaEvent::StopEffect(_) => {}
            });
        if let Some((line, times)) = banner {
            self.notices
                .place_banner(text.profile, line, now, times.map(f64::from));
        }
        if let Some(line) = chat {
            self.chat.set_time(now);
            self.information(ui, text, line);
        }
    }

    fn filter(&self, line: String, table: Option<&Table>, enabled: bool) -> String {
        if !enabled {
            return line;
        }
        let Some(table) = table else { return line };
        let words: Vec<_> = table
            .rows()
            .filter_map(|row| match row.get("word") {
                Some(Column::Str(word)) if !word.is_empty() => Some(word.to_lowercase()),
                _ => None,
            })
            .collect();
        filter_words(line, &words, self.settings.chat_filter_lowercase)
    }

    pub(crate) fn update_notices(
        &mut self,
        ui: &mut WindowManager,
        controls: &mut Controls,
        text: Text<'_>,
        now: f64,
    ) {
        let role = WindowRole::TopNotice;
        if self.windows.id(role).is_none() {
            return;
        }
        let arrived = std::mem::take(&mut self.notices.top_arrived);
        // HUD-136: the strip shows only while a notice is queued or fading; whatever else showed it,
        // it hides again here rather than standing empty.
        if !self.notices.top_active() {
            if self.windows.visible(ui, role) {
                self.windows.show(ui, role, false);
                self.place_windows(ui, text);
            }
            return;
        }
        let scale = ui.scale().factor() as f32;
        if let Some(tree) = self.windows.tree(ui, role)
            && let Some(node) = Lookup::new(text.profile, role, tree, None)
                .find(tree, "text_notice")
                .and_then(|id| tree.node(id))
        {
            let [l, _, r, _] = node.rect;
            let font = font(&TextStyleRole::TopNotice.style(text.profile), Some(node));
            self.notices
                .advance_top(now, r.saturating_sub(l) as f32, scale, &self.settings, |line| {
                    controls.text.measure(&font, scale, line).width
                });
        } else {
            self.notices.queue.clear();
            self.notices.alpha = 0.0;
        }
        let visible = self.notices.top_active();
        if self.windows.visible(ui, role) != visible {
            // UIS-023 (Q-1736): a strip that hide-all hid stays hidden while the HUD is hidden, though its notice is
            // still active; only a notice that arrives after the hide shows it meanwhile. Restoring shows it again.
            if visible && !arrived {
                self.windows.show_managed(ui, role);
            } else {
                self.windows.show(ui, role, visible);
            }
            self.place_windows(ui, text);
        }
    }

    /// Whether a top notice is queued or still fading (HUD-136), so the strip's behaviour lets it show.
    pub(crate) fn top_notice_active(&self) -> bool {
        self.notices.top_active()
    }

    /// Text of the opaque top notice at the head of the HUD queue.
    #[cfg(feature = "dev")]
    #[doc(hidden)]
    pub fn top_notice_text(&self) -> Option<&str> {
        (self.notices.alpha >= 1.0)
            .then(|| self.notices.queue.front().map(|entry| entry.line.text.as_str()))
            .flatten()
    }

    /// Text of the banner on screen (HUD-139), its spans joined.
    #[cfg(feature = "dev")]
    #[doc(hidden)]
    pub fn banner_text(&self) -> Option<String> {
        let banner = self.notices.banner.as_ref()?;
        Some(banner.spans.iter().map(|span| span.text.as_str()).collect())
    }

    fn draw_notice_window(
        &self,
        tree: &UiTree,
        controls: &mut Controls,
        list: &mut UiDrawList,
        profile: &Profile,
    ) -> Result<(), TextError> {
        let Some(root) = tree.root() else { return Ok(()) };
        let lookup = Lookup::new(profile, WindowRole::TopNotice, tree, None);
        let [label, left, right] =
            ["text_notice", "img_left", "img_right"].map(|name| lookup.find(tree, name));
        let skip: Vec<_> = [label, left, right].into_iter().flatten().collect();
        let first = list.quads.len();
        controls.draw_control_tree(tree, root, &skip, list)?;
        if self.notices.alpha >= 1.0
            && let Some(entry) = self.notices.queue.front()
            && let Some(label) = label
                .filter(|id| tree.is_visible(*id))
                .and_then(|id| tree.node(id))
        {
            let region @ [left, top, _, bottom] = label.rect.map(|v| v as f32);
            let style = TextStyleRole::TopNotice.style(profile);
            let scale = tree.scale().factor() as f32;
            let font = font(&style, Some(label));
            let height = controls.text.measure(&font, scale, &entry.line.text).line_height;
            draw_line(
                controls,
                list,
                (&font, style.effect, scale),
                &entry.line,
                [
                    (left + self.notices.x).trunc(),
                    top + ((bottom - top - height) / 2.0).floor(),
                ],
                Some(region),
            )?;
        }
        for id in [left, right]
            .into_iter()
            .flatten()
            .filter(|id| tree.is_visible(*id))
        {
            controls.draw_control_tree(tree, id, &[], list)?;
        }
        for quad in list.quads.iter_mut().skip(first) {
            quad.colour = with_alpha(quad.colour, self.notices.alpha);
        }
        Ok(())
    }

    fn draw_ticker(
        &self,
        tree: &UiTree,
        controls: &mut Controls,
        list: &mut UiDrawList,
        profile: &Profile,
        now: f64,
    ) -> Result<(), TextError> {
        let (shown, regions) = self.ticker_regions(tree, profile);
        if let Some(root) = tree.root() {
            controls.draw_control_tree(tree, root, &regions, list)?;
        }
        let (Some(label), Some(message)) = (shown.and_then(|id| tree.node(id)), &self.notices.ticker) else {
            return Ok(());
        };
        let region = label.rect.map(|v| v as f32);
        let style = TextStyleRole::Ticker.style(profile);
        let scale = tree.scale().factor() as f32;
        let font = font(&style, Some(label));
        let width = controls.text.measure(&font, scale, &message.line.text).width;
        let pixels = (font.size * (96.0 / 72.0) * scale).round().max(1.0);
        let inset = self.settings.ticker_inset * pixels;
        let scroll = Scroll {
            speed: self.settings.ticker_speed * scale,
            life: self.settings.ticker_life,
            inset,
        };
        if let Some(origin) = scroll.position(message, region, width, now) {
            draw_line(
                controls,
                list,
                (&font, style.effect, scale),
                &message.line,
                origin,
                Some(region),
            )?;
        }
        Ok(())
    }

    /// HUD-035 (Q-2407): the region the ticker runs in, the first of `hud.taskbar.notices` that is shown, and every
    /// region the bar has, whose layout text is never drawn.
    fn ticker_regions(&self, tree: &UiTree, profile: &Profile) -> (Option<NodeId>, Vec<NodeId>) {
        let lookup = Lookup::new(profile, WindowRole::TaskBar, tree, self.task.lookup_variant());
        let regions: Vec<_> = self
            .task
            .parts
            .notices
            .iter()
            .filter_map(|path| lookup.find(tree, path))
            .collect();
        let shown = regions.iter().copied().find(|&id| tree.is_visible(id));
        (shown, regions)
    }

    /// HUD-035 (Q-2407): with more than one region, the ticker's time stands still while none is shown, so it goes on
    /// from the same place in its text in whichever region shows next. Reading: with one region (the default) it runs
    /// on as HUD-138 has it.
    pub(super) fn pause_ticker(&mut self, ui: &WindowManager, profile: &Profile, now: f64) {
        let last = self.notices.ticker_tick.replace(now);
        if self.task.parts.notices.len() < 2 || self.notices.ticker.is_none() {
            return;
        }
        let shown = self.windows.visible(ui, WindowRole::TaskBar)
            && self
                .windows
                .tree(ui, WindowRole::TaskBar)
                .is_some_and(|tree| self.ticker_regions(tree, profile).0.is_some());
        if !shown
            && let Some(last) = last
            && let Some(ticker) = &mut self.notices.ticker
        {
            ticker.start += (now - last).max(0.0);
        }
    }

    fn draw_banners(
        &self,
        ui: &WindowManager,
        controls: &mut Controls,
        list: &mut UiDrawList,
        profile: &Profile,
        now: f64,
    ) -> Result<(), TextError> {
        let [width, _] = ui.viewport();
        let width = width as f32;
        let scale = ui.scale().factor() as f32;
        if let Some(banner) = &self.notices.banner
            && let Some(alpha) = alpha(now, banner.start, banner.times)
        {
            let style = TextStyleRole::Banner.style(profile);
            let font = font(&style, None);
            let line_gap = hud::banner_line_gap(profile)
                .map_or_else(|| controls.text.line_feed_height(&font, scale), |gap| gap * scale);
            let mut rows = Vec::new();
            let mut row = Vec::new();
            for span in &banner.spans {
                for (index, part) in span.text.split('\n').enumerate() {
                    if index > 0 {
                        rows.push(std::mem::take(&mut row));
                    }
                    row.push((part, &span.style));
                }
            }
            rows.push(row);
            for (index, row) in rows.into_iter().enumerate() {
                let y = self.settings.banner_y * scale + index as f32 * line_gap;
                let mut row_width = 0.0;
                let mut runs = Vec::new();
                for (part, span_style) in row {
                    let mut font = font.clone();
                    font.bold |= span_style.bold;
                    let measurement = controls.text.measure(&font, scale, part);
                    let [a, _, _, _] = banner.colour.to_be_bytes();
                    let colour = span_style
                        .colour
                        .map_or(banner.colour, |[r, g, b]| u32::from_be_bytes([a, r, g, b]));
                    let line = Line {
                        text: part.into(),
                        colour: with_alpha(colour, alpha),
                    };
                    runs.push((font, line, row_width));
                    row_width += measurement.width;
                }
                let left = ((width - row_width) / 2.0).trunc();
                for (font, line, offset) in runs {
                    draw_line(
                        controls,
                        list,
                        (&font, style.effect, scale),
                        &line,
                        [left + offset, y],
                        None,
                    )?;
                }
            }
        }
        if let Some(message) = &self.notices.centre {
            let style = TextStyleRole::Centre.style(profile);
            let font = font(&style, None);
            let line = controls.text.measure(&font, scale, &message.line.text);
            let scroll = Scroll {
                speed: self.settings.centre_speed * scale,
                life: self.settings.centre_life,
                inset: 0.0,
            };
            if let Some(origin) = scroll.position(
                message,
                [0.0, self.settings.centre_y * scale, width, 0.0],
                line.width,
                now,
            ) {
                draw_line(
                    controls,
                    list,
                    (&font, style.effect, scale),
                    &message.line,
                    origin,
                    None,
                )?;
            }
        }
        Ok(())
    }
}

fn notice_colour(profile: &Profile, key: &str, show: NoticeShow, colour: u32) -> u32 {
    if let Some(ProfileValue::Record(kinds)) = profile.get("hud.notices")
        && let Some(ProfileValue::Record(kind)) = kinds.get(key)
        && kind.contains_key("colour")
    {
        return colour;
    }
    let style = match show {
        NoticeShow::Top => TextStyleRole::TopNotice,
        NoticeShow::Centre => TextStyleRole::Centre,
        NoticeShow::Ticker => TextStyleRole::Ticker,
        NoticeShow::Banner => TextStyleRole::Banner,
        _ => return colour,
    };
    style.style(profile).colour
}

pub(super) type BannerTemplate<'a> = (&'a StringId, &'a [String], Option<&'a str>);

fn banner_spans(text: Text<'_>, (id, args, literal): BannerTemplate<'_>) -> Vec<Span> {
    let resolved = text.catalog.resolve(text.language, id.as_str());
    let mut values = super::arguments::Positional::new(text.profile, text.catalog, id.as_str(), args);
    let mut used_literal = false;
    let mut spans = Formatter::new(resolved.language)
        .with_unknown_tags(cs_profile::engine::ui::unknown_markup(text.profile))
        .format_markup(&resolved.text, |name| {
            if let Some(literal) = literal.filter(|_| name == "text") {
                used_literal = true;
                return Some(Value::Text(literal));
            }
            values
                .get(name)
                .map(|value| Value::Text(text.catalog.argument(text.language, value)))
        });
    if let Some(literal) = literal.filter(|_| !used_literal) {
        spans.push(Span {
            text: format!("\n{literal}"),
            style: Style::default(),
        });
    }
    spans
}

fn named(text: Text<'_>, value: String, from: Option<&str>) -> String {
    if let Some(from) = from.filter(|name| !name.is_empty()) {
        text.hud(
            HudString::ChatLine,
            &[("name", Value::Text(from)), ("text", Value::Text(&value))],
        )
    } else {
        value
    }
}

fn filter_words(line: String, words: &[String], lowercase: bool) -> String {
    let mut chars: Vec<_> = line.chars().collect();
    let mut found = false;
    let mut start = 0;
    while start < chars.len() {
        let longest = words
            .iter()
            .filter_map(|word| {
                if chars.get(start) == Some(&' ') {
                    return None;
                }
                let mut rest = word.as_str();
                for (index, ch) in chars.iter().enumerate().skip(start) {
                    if *ch == ' ' {
                        continue;
                    }
                    for lower in ch.to_lowercase() {
                        rest = rest.strip_prefix(lower)?;
                    }
                    if rest.is_empty() {
                        return Some(index);
                    }
                }
                None
            })
            .max();
        if let Some(end) = longest {
            for ch in chars
                .iter_mut()
                .take(end + 1)
                .skip(start)
                .filter(|ch| **ch != ' ')
            {
                *ch = '*';
            }
            found = true;
            start = end + 1;
        } else {
            start += 1;
        }
    }
    if !found {
        return line;
    }
    let masked: String = chars.into_iter().collect();
    if lowercase { masked.to_lowercase() } else { masked }
}

struct Scroll {
    speed: f32,
    life: f32,
    inset: f32,
}

impl Scroll {
    fn position(
        &self,
        message: &TimedLine,
        [left, top, right, _]: [f32; 4],
        width: f32,
        now: f64,
    ) -> Option<[f32; 2]> {
        let elapsed = (now - message.start) as f32;
        if !(0.0..self.life).contains(&elapsed) {
            return None;
        }
        let distance = elapsed * self.speed;
        let first = right - left + width;
        let repeat = (first - self.inset).max(1.0);
        let x = if distance < first {
            right - distance
        } else {
            right - self.inset - (distance - first).rem_euclid(repeat)
        };
        Some([x.trunc(), top])
    }
}

fn font(style: &TextStyle, node: Option<&UiNode>) -> Font {
    let size = if style.size > 0.0 {
        style.size
    } else if let Some(NodeKind::Text(text)) = node.map(|node| &node.kind) {
        text.font.size
    } else {
        12.0
    };
    Font {
        role: style.role.clone(),
        size,
        bold: style.bold,
        italic: false,
    }
}

fn draw_line(
    controls: &mut Controls,
    list: &mut UiDrawList,
    (font, effect, scale): (&Font, TextEffect, f32),
    line: &Line,
    origin: [f32; 2],
    clip: Option<[f32; 4]>,
) -> Result<(), TextError> {
    controls.draw_overlay_text(
        list,
        font,
        scale,
        &line.text,
        (
            TextDraw {
                origin,
                colour: line.colour,
                effect_offsets: Some(effect.offsets()),
                ..Default::default()
            },
            clip,
        ),
    )
}

fn with_alpha(colour: u32, alpha: f64) -> u32 {
    let [a, r, g, b] = colour.to_be_bytes();
    u32::from_be_bytes([(f64::from(a) * alpha) as u8, r, g, b])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> HudSettings {
        let schema = cs_profile::engine::profile_schema().unwrap();
        let tables = cs_profile::engine::engine_tables().unwrap();
        HudSettings::from_profile(&Profile::defaults(&schema, &tables))
    }

    // GM-011, Q-1721: a banner's template takes the declared names too; `{text}` stays the literal.
    #[test]
    fn gm_011_q1721_banner_template_values_take_declared_names() {
        let schema = cs_profile::engine::profile_schema().unwrap();
        let tables = cs_profile::engine::engine_tables().unwrap();
        let profile = Profile::defaults(&schema, &tables);
        let table = cs_formats::strings::parse_source(
            "en",
            "report",
            b"report.new = '{reporter} reported {name}: {text}'",
        )
        .unwrap();
        let mut catalog = cs_formats::strings::Catalog::new("en").unwrap();
        catalog
            .insert(
                "strings/en/report.csstr",
                cs_formats::strings::write(&table).unwrap(),
            )
            .unwrap();
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let id: StringId = "report.new".parse().unwrap();
        let args = ["A".to_owned(), "B".to_owned()];
        let spans = banner_spans(text, (&id, &args, Some("spam")));
        let actual: String = spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(actual, "B reported A: spam");
    }

    // STR-005A, Q-1722: a banner's template takes its package key's declared order, `[b, a]` here.
    #[test]
    fn str_005a_q1722_banner_template_values_take_package_declaration() {
        let schema = cs_profile::engine::profile_schema().unwrap();
        let tables = cs_profile::engine::engine_tables().unwrap();
        let profile = Profile::defaults(&schema, &tables);
        let table = cs_formats::strings::parse_source(
            "en",
            "notice",
            b"notice.pair = { text = '{a} after {b}: {text}', args = ['b', 'a'] }",
        )
        .unwrap();
        let mut catalog = cs_formats::strings::Catalog::new("en").unwrap();
        catalog
            .insert(
                "strings/en/notice.csstr",
                cs_formats::strings::write(&table).unwrap(),
            )
            .unwrap();
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let id: StringId = "notice.pair".parse().unwrap();
        let args = ["X".to_owned(), "Y".to_owned()];
        let spans = banner_spans(text, (&id, &args, Some("spam")));
        let actual: String = spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(actual, "Y after X: spam");
    }

    #[test]
    fn place_banner_keeps_later_slashes_for_raw_and_converted_names() {
        let schema = cs_profile::engine::profile_schema().unwrap();
        let tables = cs_profile::engine::engine_tables().unwrap();
        let profile = Profile::defaults(&schema, &tables);
        let mut notices = Notices::default();
        for name in ["<b>North</b>/S/SE", "<b>North</b><br>S/SE"] {
            notices.place_banner(
                &profile,
                Line {
                    text: name.into(),
                    colour: 0xffffffff,
                },
                0.0,
                [0.0, 1.0, 0.0],
            );
            let banner = notices.banner.as_ref().unwrap();
            let actual: String = banner.spans.iter().map(|span| span.text.as_str()).collect();
            assert_eq!(actual, "North\nS/SE");
        }
    }

    #[test]
    fn t_hud_13_queue_priority_replacement_passes_and_capacity() {
        let mut notices = Notices::default();
        let settings = HudSettings {
            top_notice_max: 4,
            ..settings()
        };
        let enqueue = |notices: &mut Notices, queue, passes, value: &str, now| {
            notices.top(
                Line {
                    text: value.into(),
                    colour: 0xffffffff,
                },
                NoticeQueue { queue, passes },
                now,
                &settings,
            );
        };
        let contents = |notices: &Notices| {
            notices
                .queue
                .iter()
                .map(|entry| entry.line.text.clone())
                .collect::<Vec<_>>()
        };
        enqueue(&mut notices, 3, 1, "ordinary", 0.0);
        enqueue(&mut notices, 2, 1, "replaceable", 0.0);
        enqueue(&mut notices, 3, 1, "tail", 0.0);
        enqueue(&mut notices, 2, 2, "replacement", 0.0);
        enqueue(&mut notices, 1, 1, "urgent", 0.0);
        enqueue(&mut notices, 0, 2, "hold", 0.0);
        enqueue(&mut notices, 3, 1, "overflow", 0.0);
        assert_eq!(contents(&notices), ["hold", "ordinary", "replacement", "tail"]);

        let step = |state: &mut Notices, now| state.advance_top(now, 75.0, 1.0, &settings, |_| 15.0);
        step(&mut notices, 0.25);
        assert_eq!(notices.alpha, 0.5);
        step(&mut notices, 0.5);
        assert_eq!(notices.alpha, 1.0);
        assert_eq!(notices.x, 15.0);
        step(&mut notices, 14.5 - 1.0 / 60.0);
        assert_eq!(contents(&notices).first().unwrap(), "hold");
        step(&mut notices, 14.5 + 1.0 / 60.0);
        assert_eq!(contents(&notices).first().unwrap(), "ordinary");
        assert!((notices.x - 73.75).abs() < 0.001);
        step(&mut notices, 15.75);
        assert_eq!(contents(&notices).first().unwrap(), "replacement");
        enqueue(&mut notices, 2, 2, "new on-screen", 15.75);
        step(&mut notices, 15.75);
        assert_eq!(notices.x, 75.0);
        step(&mut notices, 17.0);
        assert!((notices.x - 71.25).abs() < 0.001);
        step(&mut notices, 20.0);
        assert!(notices.queue.is_empty());
        assert_eq!(notices.alpha, 0.0);
    }

    #[test]
    fn t_hud_13_long_hold_then_scroll_and_t_hud_14_ticker_repeat_inset() {
        let mut notices = Notices::default();
        let settings = HudSettings {
            top_notice_fade: 0.0,
            ..settings()
        };
        let line = Line {
            text: "long".into(),
            colour: 0xffffffff,
        };
        notices.top(line.clone(), NoticeQueue { queue: 0, passes: 2 }, 0.0, &settings);
        for (now, x) in [(1.99, 15.0), (2.2, 0.0), (3.4, 75.0)] {
            notices.advance_top(now, 75.0, 1.0, &settings, |_| 90.0);
            assert!((notices.x - x).abs() < 0.001, "{}", notices.x);
        }
        let message = TimedLine { line, start: 0.0 };
        let ticker = Scroll {
            speed: 50.0,
            life: 20.0,
            inset: 30.0,
        };
        let region = [10.0, 35.0, 110.0, 55.0];
        assert_eq!(ticker.position(&message, region, 20.0, 0.0), Some([110.0, 35.0]));
        assert_eq!(ticker.position(&message, region, 20.0, 2.5), Some([75.0, 35.0]));
        assert_eq!(ticker.position(&message, region, 20.0, 20.0), None);
        assert_eq!(
            filter_words("Good D A r N IT".into(), &["dar".into(), "darn".into()], false),
            "Good * * * * IT"
        );
        assert_eq!(
            filter_words("Good D A r N IT".into(), &["darn".into()], true),
            "good * * * * it"
        );
    }

    #[test]
    fn hlp_095_warp_list_only_arrival_shows_only_after_a_warp_arrival() {
        use cs_formats::{
            strings::Catalog,
            table::{KeyRef, Lookup, Table, source},
        };
        let schema = cs_profile::engine::profile_schema().unwrap();
        let tables = cs_profile::engine::engine_tables().unwrap();
        let profile = Profile::defaults(&schema, &tables);
        let catalog = Catalog::new("en").unwrap();
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let zones = tables.get(cs_profile::engine::zone::ZONES).unwrap();
        let compiled = source::compile_with_schema(
            zones,
            "tables/zones.toml",
            b"[[row]]\nid=15\nname='fixture.warp'\nlabel='fixture.warp'\nzone='zones/b.cszone'\nenvironment='env/b.csenv'\narrival_warp_list_only=true\n\
              [[row]]\nid=16\nname='fixture.gate'\nlabel='fixture.gate'\nzone='zones/c.cszone'\nenvironment='env/c.csenv'\n",
            &|_: &str, _: KeyRef<'_>| Lookup::Found,
            &Default::default(),
        )
        .unwrap();
        let zones = Table::from_bytes_expecting(&compiled.bytes, zones).unwrap();
        let settings = settings();
        let mut notices = Notices::default();
        let mut arrive = |zone: u16, warp: bool| {
            notices.banner = None;
            notices.schedule_arrival(zone, 1.0, false);
            if warp {
                notices.warp_arrival = true;
            }
            notices.arrival(text, &settings, zones.get(u32::from(zone)), zone, 1.0);
            // The zone change uses the warp arrival: it never carries over to the next one.
            assert!(!notices.warp_arrival);
            notices.banner.is_some()
        };
        // A gate or respawn into the zone shows no banner; a warp-list move does.
        assert!(!arrive(15, false));
        assert!(arrive(15, true));
        assert!(!arrive(15, false));
        // Zones without the column show their banner either way.
        assert!(arrive(16, false));
        assert!(arrive(16, true));
    }
}

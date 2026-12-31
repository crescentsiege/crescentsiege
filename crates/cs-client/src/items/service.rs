//! Table-driven item service windows (IWN-086–089, IWN-089A).

mod playback;
mod rows;

use std::{collections::BTreeMap, mem};

use cs_formats::layout::NodeKind;
use cs_profile::engine::items_ui::{
    CellRole, ConfirmAt, Service as UiRules, ServiceCellRole, ServiceFailure, ServiceRun,
};
use cs_ui::{
    BoxAnswer, NodeId, UiFrame,
    input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey},
    windows::{WindowId, WindowManager},
};
use cs_world::effects::random::Pcg32;

use self::{
    playback::{Alpha, Cover, Playback, Roulette, Timings},
    rows::{Animation, Row, Text},
};
use super::{
    Windows,
    core::{self, Cell, Core, Data, Gesture, Place, Places, Source, place, pos},
    inventory::{self, Effect},
    moves::AreaKind,
    npc::controls,
    tooltip::{DrawnCell, ServiceCell},
};
use crate::m10::service_help::{Help, HelpAction};

/// NQP-053 (engine#75): the `item_service` helper key of a performed service's outcome: 1 for an outcome
/// whose ISV-080 `animation` is `success`, 2 for `failure`, none for `none` or an outcome the row lacks.
pub(crate) fn helper_key(
    tables: &std::collections::BTreeMap<String, cs_formats::table::Table>,
    service: u16,
    outcome: u8,
) -> Option<i32> {
    let row = tables.get("item_services")?.get(u32::from(service))?;
    let animation = rows::outcomes(row)?
        .into_iter()
        .find(|candidate| candidate.id == outcome)?
        .animation;
    match animation {
        Animation::Success => Some(1),
        Animation::Failure => Some(2),
        Animation::None => None,
    }
}
use crate::session::messages::{
    ClientMessage, EntityId, ItemCode, ItemInst, NpcWindow, ServerMessage, ServiceAction, ServiceInput,
    ServiceItem,
};

pub(crate) const CONFIRM: &str = "items.service.confirm";
const COVERS: [&str; 2] = ["img_cover_01", "img_cover_02"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct RoleCell {
    role: u8,
    index: u8,
}

#[derive(Debug, Default)]
pub struct Service {
    session: Option<Session>,
    pending_open: Option<(EntityId, u16)>,
    /// NQP-053, IWN-089A (Q-2577): the `(service, outcome)` of each performed reply whose outcome a run held, once
    /// the run is over or the window closed during it; the helper's `item_service` event comes with the outcome.
    ended_runs: Vec<(u16, u8)>,
}

#[derive(Debug)]
struct Session {
    npc: EntityId,
    id: u16,
    row: Row,
    rules: UiRules,
    window: WindowId,
    staged: BTreeMap<RoleCell, ServiceInput>,
    revision: u64,
    request: Option<Request>,
    confirming: bool,
    playback: Option<Playback>,
    roulette: Option<Roulette>,
    cover: Cover,
    /// IWN-089A (Q-2544): the opacity a run's cover draws with.
    alpha: Alpha,
    /// IWN-089A (Q-2544): a run's outcome, held until its last frame.
    held: Option<Held>,
    /// The time of the frame being handled, kept from `observe`, `reconcile` and `input`, so a request sent from a box
    /// answer starts a run's clock on its own frame (IWN-089A, Q-2547).
    now: f64,
    result: Option<ResultItem>,
    settled_prompt: Option<Option<String>>,
    rolling_prompt: bool,
    help: Option<WindowId>,
    help_page: Option<Help>,
    clear_text: bool,
    /// Whether the last refresh showed `edit_name`; staging that shows it gives it the text focus (IWN-086).
    text_shown: bool,
}

#[derive(Debug)]
struct Request {
    seq: u16,
    action: ServiceAction,
    failure_matches: Vec<bool>,
    /// IWN-089A (Q-2544): with a run, the bag copy as the window showed it when the request was sent.
    slots: Option<Places>,
}

/// What an `ok` reply's outcome changes beyond the result: the staging (after `perform`), the prompt, the outcome's
/// text line (string ID, text, colour) and its sound.
#[derive(Debug)]
struct Outcome {
    perform: bool,
    prompt: Option<String>,
    line: Option<(String, String, u32)>,
    sound: Option<String>,
}

impl Outcome {
    /// Prints the outcome's text line and plays its sound, once.
    fn notify(&mut self, core: &mut Core) {
        if let Some((id, text, colour)) = self.line.take() {
            core.notice_from(&id, text, colour);
        }
        core.sounds.extend(self.sound.take());
    }
}

/// IWN-089A (Q-2544): an outcome a run holds until its last frame is over. Until then the window shows the bag copy
/// as it was when the request was sent, so the inputs stay in their cells under the cover however the reply changed
/// the copy.
#[derive(Debug)]
struct Held {
    slots: Places,
    outcome: Outcome,
    /// NQP-053 (Q-2577): the reply's service and outcome, for the helper's event when the outcome comes.
    reply: (u16, u8),
}

impl Request {
    fn matches(&self, seq: u16, action: ServiceAction) -> bool {
        self.seq == seq && self.action == action
    }
}

fn matching_failure<'a>(
    failures: &'a [ServiceFailure],
    matches: &[bool],
    code: ItemCode,
) -> Option<&'a ServiceFailure> {
    failures.iter().zip(matches).find_map(|(row, matches)| {
        (*matches && row.code.as_deref().is_none_or(|name| Some(name) == code.name())).then_some(row)
    })
}

#[derive(Debug)]
struct ResultItem {
    item: ServiceItem,
    action: ServiceAction,
    animation: Animation,
}

impl Service {
    pub(crate) fn accepts(&self, message: &ServerMessage) -> bool {
        match message {
            ServerMessage::ServiceResult {
                seq, service, action, ..
            } => self.session.as_ref().is_some_and(|session| {
                session.id == *service
                    && session
                        .request
                        .as_ref()
                        .is_some_and(|request| request.matches(*seq, *action))
            }),
            _ => true,
        }
    }

    /// NQP-053, IWN-089A (Q-2577): whether a run holds the outcome of the reply to `service`, so that the helper's
    /// `item_service` event waits for the run's end too.
    pub(crate) fn holds_outcome(&self, service: u16) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.id == service && session.held.is_some())
    }

    /// NQP-053 (Q-2577): the `(service, outcome)` of the replies whose held outcome came since the last call.
    pub(crate) fn take_ended_runs(&mut self) -> Vec<(u16, u8)> {
        mem::take(&mut self.ended_runs)
    }

    pub(crate) fn observe(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        message: &ServerMessage,
        now: f64,
    ) -> Vec<Effect> {
        match message {
            ServerMessage::ServiceOpen { npc, service } => {
                let effects = self.close(core, ui, false);
                self.open(core, ui, windows, data, *npc, *service);
                effects
            }
            ServerMessage::NpcWindowClose {
                npc,
                window: NpcWindow::Service,
                code,
                detail,
            } if self.session.as_ref().is_some_and(|session| session.npc == *npc)
                || self
                    .pending_open
                    .is_some_and(|(pending_npc, _)| pending_npc == *npc) =>
            {
                controls::notice(
                    core,
                    controls::refusal_text(data, NpcWindow::Service, *code, detail.as_ref()),
                    data.fail_colour(),
                );
                self.close(core, ui, false)
            }
            ServerMessage::ZoneChange { .. } => self.close(core, ui, false),
            ServerMessage::ServiceResult {
                seq,
                service,
                action,
                code,
                outcome,
                result,
                detail,
                ..
            } => {
                let Some(session) = self.session.as_mut().filter(|s| {
                    s.id == *service
                        && s.request
                            .as_ref()
                            .is_some_and(|request| request.matches(*seq, *action))
                }) else {
                    return Vec::new();
                };
                let Some(request) = session.request.take() else {
                    return Vec::new();
                };
                session.now = now;
                let reply = (*service, *outcome);
                if *code != ItemCode::Ok {
                    session.rolling_prompt = false;
                    let row = matching_failure(&session.rules.failures, &request.failure_matches, *code);
                    let text = match (detail, row) {
                        (Some(detail), _) => Some(data.detail_text(detail)),
                        (None, Some(row)) if row.text.is_empty() => None,
                        (None, Some(row)) => data.text(&row.text, &[]),
                        (None, None) => data.failure_text(Some("service_request"), *code, None),
                    };
                    let colour = row
                        .and_then(|row| row.colour)
                        .unwrap_or_else(|| data.fail_colour());
                    controls::notice(core, text.clone(), colour);
                    session.reset();
                    session.settled_prompt = Some(text);
                    return Vec::new();
                }
                // IWN-089 (Q-1870): a preview changes nothing, so it plays no frames, opens the covers at once
                // and skips the outcome's text and sound; only its result shows.
                let outcome = (*action == ServiceAction::Perform)
                    .then(|| session.row.outcomes.iter().find(|row| row.id == *outcome))
                    .flatten();
                let animation = outcome.map_or(Animation::None, |outcome| outcome.animation);
                let effects = Outcome {
                    perform: *action == ServiceAction::Perform,
                    prompt: outcome
                        .and_then(|outcome| outcome.text.as_deref())
                        .and_then(|id| data.text(id, &[])),
                    line: outcome.and_then(|outcome| {
                        let id = outcome.text.as_ref()?;
                        Some((id.clone(), data.text(id, &[])?, outcome.colour))
                    }),
                    sound: outcome
                        .and_then(|outcome| outcome.sound)
                        .and_then(|id| data.sound_id(id))
                        .map(str::to_owned),
                };
                // IWN-089A (Q-2414): with a `run`, its frames play for a success and a failure alike; missing ones are
                // skipped without extending the lock.
                let frames: Vec<_> = if animation == Animation::None {
                    Vec::new()
                } else if session.rules.run.is_some() {
                    session.run_frames(ui, windows)
                } else if let Some(prefix) = frame_prefix(animation) {
                    (0..=18)
                        .filter(|n| {
                            windows
                                .control(ui, &session.row.window, &format!("{prefix}{n}"))
                                .is_some()
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                // IWN-089A (Q-2547): a run with a fade started on sending goes on with the reply's animation; any other
                // reply ends it at once, whatever its cover shows.
                let started = session
                    .playback
                    .take()
                    .filter(|playback| playback.reply.is_none());
                session.playback = (animation != Animation::None).then(|| match started {
                    Some(mut playback) => {
                        playback.animation = animation;
                        playback.reply = Some(now);
                        playback
                    }
                    None => Playback {
                        start: now,
                        frames,
                        animation,
                        opens: session.rules.run.is_none(),
                        fade: 0,
                        reply: Some(now),
                    },
                });
                let timings = Timings::new(data.profile);
                session.cover = session
                    .playback
                    .as_ref()
                    .map_or(Cover::Hidden, |playback| playback.cover(timings, now));
                session.alpha = session
                    .playback
                    .as_ref()
                    .map_or(Alpha::FULL, |playback| playback.alpha(timings, now));
                session.result = result.clone().map(|item| ResultItem {
                    item,
                    action: *action,
                    animation,
                });
                // IWN-089A (Q-2544): with a run the whole outcome waits for its last frame, the inputs staying in
                // their cells under the cover; without one, or with no frame to play, it comes with the reply.
                if session.rules.run.is_some() && matches!(session.cover, Cover::Frame(..)) {
                    session.held = Some(Held {
                        slots: request.slots.unwrap_or_else(|| core.copy.slots.clone()),
                        outcome: effects,
                        reply,
                    });
                } else {
                    session.settle(core, effects);
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn open(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        npc: EntityId,
        id: u16,
    ) {
        let Some(row) = Row::read(data, id) else { return };
        let Some(window) = windows.id(&row.window) else {
            // The world stub may publish its item messages before the HUD registers layouts.
            self.pending_open = Some((npc, id));
            return;
        };
        let rules = data.rows.services.get(&row.key).cloned().unwrap_or_default();
        self.session = Some(Session {
            npc,
            id,
            row,
            rules,
            window,
            staged: BTreeMap::new(),
            revision: core.copy.revision,
            request: None,
            confirming: false,
            playback: None,
            roulette: None,
            cover: Cover::Hidden,
            alpha: Alpha::FULL,
            held: None,
            now: 0.0,
            result: None,
            settled_prompt: None,
            rolling_prompt: false,
            help: None,
            help_page: None,
            clear_text: true,
            text_shown: false,
        });
        // IWN-086 (Q-1893): a click elsewhere in the window, on `str_label` included, leaves the entry's focus alone.
        ui.set_keep_entry_focus(window, true);
        ui.show(window, false);
        // IWN-006 (Q-2247): a `ServiceOpen` that replaces the open service opens its window afresh.
        core.opened(window);
    }

    pub(crate) fn close(&mut self, core: &mut Core, ui: &mut WindowManager, send: bool) -> Vec<Effect> {
        self.pending_open = None;
        let Some(session) = self.session.take() else {
            return Vec::new();
        };
        // IWN-089A (Q-2544, Q-2577): closing the window during a run ends it; its outcome's text and sound, and the
        // helper's event, come at once.
        if let Some(mut held) = session.held {
            held.outcome.notify(core);
            self.ended_runs.push(held.reply);
        }
        controls::close(core, ui, session.window, false);
        ui.set_keep_entry_focus(session.window, false);
        if let Some(help) = session.help {
            ui.hide(help);
        }
        let mut effects = vec![Effect::DismissBox(CONFIRM)];
        if send {
            effects.push(controls::close_message(session.npc, NpcWindow::Service));
        }
        effects
    }

    pub(crate) fn close_on_movement(&mut self, core: &mut Core, ui: &mut WindowManager) -> Vec<Effect> {
        if self.session.as_ref().is_some_and(|session| {
            session.help.is_some()
                || ui
                    .window(session.window)
                    .is_some_and(|window| window.has_style(cs_formats::layout::WindowStyle::HideOnMove))
        }) {
            return self.close(core, ui, true);
        }
        Vec::new()
    }

    pub(crate) fn reconcile(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        (now, random): (f64, &mut Pcg32),
    ) -> Vec<Effect> {
        if let Some((npc, id)) = self.pending_open.take() {
            self.open(core, ui, windows, data, npc, id);
            self.pending_open = None;
        }
        let Some(session) = &mut self.session else {
            return Vec::new();
        };
        session.now = now;
        if !controls::showing(ui, session.window)
            && session.help.is_none_or(|help| !controls::showing(ui, help))
        {
            return self.close(core, ui, true);
        }
        if session
            .request
            .as_ref()
            .is_some_and(|request| !core.pending(request.seq))
        {
            // A failed send or timed-out reply releases the covers and keeps valid inputs; a run started on sending
            // ends with it (IWN-089A, Q-2547).
            session.request = None;
            session.cover = Cover::Hidden;
            session.alpha = Alpha::FULL;
            session.playback = None;
        }
        if session.roulette.is_none()
            && session.request.is_none()
            && session.held.is_none()
            && !session.confirming
        {
            // IWN-088 (Q-2173, Q-2177): with no roll, request or confirm box left, no reply will settle
            // the roll (Stop's box declined, nothing sent, or a timeout), so the rolling prompt and its
            // hidden result cover end.
            session.rolling_prompt = false;
        }
        let timings = Timings::new(data.profile);
        if let Some(playback) = &session.playback {
            session.cover = playback.cover(timings, now);
            session.alpha = playback.alpha(timings, now);
            if session.cover == Cover::Hidden {
                session.playback = None;
            }
        }
        // IWN-089A (Q-2544, Q-2547): when the last frame's time is over (with a fade, the cover's time alone after it
        // too), the held outcome comes on this frame, as the cover begins to clear.
        if matches!(session.cover, Cover::Clearing(_) | Cover::Hidden)
            && let Some(held) = session.held.take()
        {
            session.settle(core, held.outcome);
            // NQP-053 (Q-2577): the helper's event comes with the outcome's text.
            self.ended_runs.push(held.reply);
        }
        if session.request.is_none() && session.held.is_none() && session.revision != core.copy.revision {
            session.rebuild(core, data);
        }
        session.advance_roulette(ui, windows, timings, (now, random));
        Vec::new()
    }

    pub(crate) fn key(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        key: &KeyboardEvent,
        effects: &mut Vec<Effect>,
    ) -> bool {
        if !matches!(key, KeyboardEvent::Key(key) if key.state == ButtonState::Pressed
            && key.logical == LogicalKey::Named(NamedKey::Escape))
        {
            return false;
        }
        let Some(session) = &self.session else {
            return false;
        };
        if ![Some(session.window), session.help].contains(&ui.focused_target()) || core.count.is_some() {
            return false;
        }
        if core.hand.is_some() {
            core.return_hand();
        } else if let Some(help) = session.help.filter(|&help| ui.focused_target() == Some(help)) {
            if controls::showing(ui, session.window) {
                ui.hide(help);
                if let Some(session) = &mut self.session {
                    session.help = None;
                    session.help_page = None;
                }
            } else {
                effects.extend(self.close(core, ui, true));
            }
        } else if !core.locked(session.window) && session.playback.is_none() {
            effects.extend(self.close(core, ui, true));
        }
        true
    }

    pub(crate) fn input(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        frame: &UiFrame,
        (now, metrics, random): (f64, &mut impl cs_ui::text::TextMetrics, &mut Pcg32),
    ) -> Option<Vec<Effect>> {
        let session = self.session.as_mut()?;
        session.now = now;
        if core.count.is_some() {
            return None;
        }
        let point = frame.input.cursor;
        let top = point.and_then(|point| core::window_at(ui, point, |_| true));
        if let Some(help) = session.help {
            if !controls::showing(ui, help) {
                session.help = None;
                session.help_page = None;
            } else if let Some(page) = &mut session.help_page {
                let focused = ui.focused() == Some(help);
                if let Some(window) = ui.window_mut(help) {
                    match page.update(&mut window.tree, data, metrics, frame, focused, true) {
                        HelpAction::Return => {
                            session.reset();
                            ui.show(session.window, false);
                            return Some(Vec::new());
                        }
                        HelpAction::Close => {
                            ui.hide(help);
                            if !controls::showing(ui, session.window) {
                                return Some(self.close(core, ui, true));
                            }
                            session.help = None;
                            session.help_page = None;
                            return Some(Vec::new());
                        }
                        HelpAction::None => {}
                    }
                }
            }
        }
        let source = core.hand.as_ref().map(|hand| hand.cell.window);
        let dropping = frame.input.left.release && source.is_some();
        let icon_window = dropping
            .then(|| {
                point.and_then(|point| {
                    core::window_at(ui, point, |name| {
                        name == session.row.window
                            || windows
                                .bindings(name)
                                .is_some_and(|bindings| !bindings.cells.is_empty())
                    })
                })
            })
            .flatten();
        if top != Some(session.window)
            && !(dropping && (source == Some(session.window) || icon_window == Some(session.window)))
        {
            return None;
        }
        if core.locked(session.window) || session.playback.is_some() {
            if dropping {
                core.return_hand();
            }
            return Some(Vec::new());
        }
        if (frame.input.left.press || frame.input.right.press)
            && top == Some(session.window)
            && session
                .result
                .as_ref()
                .is_some_and(|result| result.action == ServiceAction::Perform)
        {
            session.result = None;
        }
        let clicked = |role| controls::clicked(frame, windows.control(ui, &session.row.window, role));
        if clicked("btn_close") {
            return Some(self.close(core, ui, true));
        }
        if clicked("btn_cancel") {
            session.reset();
            core.return_hand();
            return Some(Vec::new());
        }
        if clicked("btn_conversation") {
            session.open_help(ui, data, metrics);
            core.return_hand();
            return Some(Vec::new());
        }
        if clicked("btn_start") {
            session.start_roulette(core, ui, windows, now);
            session.advance_roulette(ui, windows, Timings::new(data.profile), (now, random));
            return Some(Vec::new());
        }
        if clicked("btn_stop") && session.roulette.is_some() {
            session.roulette = None;
            return Some(session.perform(core, ui, windows, data));
        }
        if session.roulette.is_some() {
            if dropping {
                core.return_hand();
            }
            return Some(Vec::new());
        }
        if clicked("btn_ok") {
            return Some(session.perform(core, ui, windows, data));
        }
        if clicked("btn_review") && session.row.preview {
            return Some(session.request(core, ui, windows, data, ServiceAction::Preview));
        }
        let bag = session.copy_cells(ui, windows, core, data);
        let copy = point
            .and_then(|point| inventory::cell_at(ui, &bag, point))
            .and_then(|cell| {
                let Source::Place(at) = cell.source else {
                    return None;
                };
                Some((cell, session.copy_item(core, at)?.count))
            });
        let available = copy.as_ref().map_or(0, |(_, count)| *count);
        let role_cells = session.role_cells(ui, windows);
        let role = point.and_then(|point| {
            role_cells.iter().find_map(|(&cell, &node)| {
                let tree = &ui.window(session.window)?.tree;
                (tree.is_visible(node) && tree.node(node)?.icon_hit_test(point)).then_some(cell)
            })
        });
        let hand_cell = |name: &str, role| match role {
            CellRole::Copy => bag.first().map(|cell| cell.node),
            CellRole::Service => session
                .rules
                .cells
                .iter()
                .flat_map(|group| &group.controls)
                .find_map(|control| {
                    let node = windows.control(ui, name, control)?;
                    matches!(
                        ui.window(session.window)?.tree.node(node)?.kind,
                        NodeKind::Area { .. }
                    )
                    .then_some(node)
                }),
            _ => windows.hand_cells(ui)(name, role),
        };
        match core.gesture(
            ui,
            data,
            hand_cell,
            &frame.input,
            copy.map(|(cell, _)| cell),
            true,
        ) {
            Gesture::Picked => {
                if let Some(hand) = &mut core.hand {
                    let context = data.context(&hand.item, &session.row.window);
                    let count = session
                        .row
                        .inputs
                        .iter()
                        .find(|input| input.accept.evaluate(&context))
                        .map_or(1, |input| input.count);
                    hand.item.count = available.min(count);
                }
            }
            Gesture::Drop(hand) => {
                if icon_window == Some(session.window)
                    && let (Some(role), Source::Place(at)) = (role, hand.cell.source)
                {
                    session.stage(core, ui, data, at, hand.item.serial, std::iter::once(role));
                }
            }
            Gesture::Right(cell, item) => {
                if let Source::Place(at) = cell.source {
                    let candidates: Vec<_> = session
                        .row
                        .inputs
                        .iter()
                        .flat_map(|input| {
                            role_cells
                                .keys()
                                .filter(move |cell| cell.role == input.role)
                                .copied()
                        })
                        .collect();
                    session.stage(core, ui, data, at, item.serial, candidates.into_iter());
                }
            }
            _ => {}
        }
        Some(Vec::new())
    }

    pub(crate) fn answer(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        answer: BoxAnswer,
    ) -> Vec<Effect> {
        let Some(session) = &mut self.session else {
            return Vec::new();
        };
        if !mem::take(&mut session.confirming) || answer != BoxAnswer::Yes {
            return Vec::new();
        }
        session.request(core, ui, windows, data, ServiceAction::Perform)
    }
}

impl Session {
    fn reset(&mut self) {
        self.staged.clear();
        self.request = None;
        self.confirming = false;
        self.cover = Cover::Hidden;
        self.alpha = Alpha::FULL;
        self.held = None;
        self.playback = None;
        self.roulette = None;
        self.result = None;
        self.settled_prompt = None;
        self.rolling_prompt = false;
        self.clear_text = true;
    }

    /// The result as the window shows it: its icon in the result cell, its overlay (`img_upgrade`, else `img_result`)
    /// and its final name. IWN-089A (Q-2414, #225, Q-2544): a run plays its frames, "then all are hidden and the
    /// result shows", so while its outcome is held the reply's result waits, for a success and a failure alike; the
    /// window looks as with no result until the last frame. A reply that plays no frames (a preview, an outcome
    /// without animation) shows at once, and IWN-089's covers open over a result already in its cell.
    fn shown_result(&self) -> Option<&ResultItem> {
        if self.held.is_some() {
            return None;
        }
        self.result.as_ref()
    }

    /// The outcome comes: after `perform` the inputs leave their cells, the prompt changes, the outcome's text prints
    /// and its sound plays.
    fn settle(&mut self, core: &mut Core, mut outcome: Outcome) {
        self.rolling_prompt = false;
        if outcome.perform {
            self.staged.clear();
            self.clear_text = true;
        }
        self.settled_prompt = Some(outcome.prompt.take());
        outcome.notify(core);
    }

    /// IWN-089A (Q-2414): the indices of the run's frames the layout has; missing ones are skipped.
    fn run_frames(&self, ui: &WindowManager, windows: &Windows) -> Vec<u8> {
        self.rules.run.as_ref().map_or_else(Vec::new, |run| {
            (0..=u8::MAX)
                .zip(run.frame_paths())
                .filter(|(_, path)| windows.control(ui, &self.row.window, path).is_some())
                .map(|(index, _)| index)
                .collect()
        })
    }

    /// The bag copy as the window shows it: while a run holds its outcome, as it was when the request was sent
    /// (IWN-089A, Q-2544).
    fn slots<'a>(&'a self, core: &'a Core) -> &'a Places {
        self.held.as_ref().map_or(&core.copy.slots, |held| &held.slots)
    }

    fn result_cells(&self, ui: &WindowManager, windows: &Windows) -> Vec<NodeId> {
        self.rules
            .result_controls()
            .iter()
            .filter_map(|control| {
                let id = windows.control(ui, &self.row.window, control)?;
                let tree = &ui.window(self.window)?.tree;
                matches!(tree.node(id)?.kind, NodeKind::Area { .. }).then_some(id)
            })
            .collect()
    }

    fn prompt(&self, core: &Core, data: &Data<'_>) -> String {
        let prompts = &self.rules.prompts;
        if prompts.idle.is_none() && prompts.staged.is_none() && prompts.rolling.is_none() {
            return String::new();
        }
        if let Some(settled) = &self.settled_prompt {
            return settled.clone().unwrap_or_default();
        }
        let id = if self.rolling_prompt {
            prompts.rolling.as_deref()
        } else if self.roulette_items(core).is_some() {
            prompts.staged.as_deref()
        } else {
            prompts.idle.as_deref()
        };
        id.and_then(|id| data.text(id, &[])).unwrap_or_default()
    }

    fn role_cells(&self, ui: &WindowManager, windows: &Windows) -> BTreeMap<RoleCell, NodeId> {
        self.rules
            .cells
            .iter()
            .filter_map(|group| match group.role {
                ServiceCellRole::Input(role) => Some((role, &group.controls)),
                ServiceCellRole::Result => None,
            })
            .flat_map(|(role, controls)| {
                let slots = self
                    .row
                    .inputs
                    .iter()
                    .find(|input| input.role == role)
                    .map_or(9, |input| usize::from(input.slots));
                controls
                    .iter()
                    .take(slots)
                    .enumerate()
                    .filter_map(move |(index, control)| {
                        let node = windows.control(ui, &self.row.window, control)?;
                        let tree = &ui.window(self.window)?.tree;
                        matches!(tree.node(node)?.kind, NodeKind::Area { .. }).then_some((
                            RoleCell {
                                role,
                                index: u8::try_from(index).ok()?,
                            },
                            node,
                        ))
                    })
            })
            .collect()
    }

    fn copy_cells(&self, ui: &WindowManager, windows: &Windows, core: &Core, data: &Data<'_>) -> Vec<Cell> {
        let name = &self.row.window;
        if name == "familiar_service" && windows.mapped_familiar_service() {
            let Some(bag) = core
                .copy
                .areas(data)
                .into_iter()
                .find(|area| area.kind == AreaKind::Bag)
            else {
                return Vec::new();
            };
            return (0..bag.size)
                .map_while(|index| {
                    Some(Cell {
                        window: self.window,
                        node: windows.control(ui, name, &format!("a_slot_{index}"))?,
                        count: windows.control(ui, name, &format!("s_count_{index}")),
                        role: CellRole::Copy,
                        source: Source::Place((bag.id, index)),
                    })
                })
                .collect();
        }
        let Some(bindings) = windows.bindings(name) else {
            return Vec::new();
        };
        let areas = core.copy.areas(data);
        bindings
            .cells
            .iter()
            .filter(|cell| cell.role == CellRole::Copy)
            .filter_map(|cell| {
                let bag = areas.iter().find(|area| {
                    matches!(area.kind, AreaKind::Bag | AreaKind::Extra)
                        && (cell.area.is_empty() && area.kind == AreaKind::Bag
                            || area.matches_reference(&cell.area))
                })?;
                bag.has_place(data, cell.index).then_some(Cell {
                    window: self.window,
                    node: windows.node(ui, name, &cell.control)?,
                    count: cell.count.as_ref().and_then(|path| windows.node(ui, name, path)),
                    role: CellRole::Copy,
                    source: Source::Place((bag.id, cell.index)),
                })
            })
            .collect()
    }

    fn staged_item<'a>(&'a self, core: &'a Core, staged: &ServiceInput) -> Option<&'a ItemInst> {
        self.slots(core)
            .get(&place(staged.pos))
            .filter(|item| item.serial == staged.serial)
    }

    fn copy_item(&self, core: &Core, at: Place) -> Option<ItemInst> {
        let mut item = self.slots(core).get(&at)?.clone();
        if self.shown_result().is_some_and(|result| {
            result.action == ServiceAction::Perform
                && result.item.pos.is_some_and(|pos| place(pos) == at)
                && result.item.inst.serial == item.serial
        }) {
            return None;
        }
        for staged in self
            .staged
            .values()
            .filter(|input| place(input.pos) == at && input.serial == item.serial)
        {
            item.count = item.count.saturating_sub(staged.count);
        }
        (item.count != 0).then_some(item)
    }

    fn validate(
        &self,
        core: &Core,
        data: &Data<'_>,
        cell: RoleCell,
        at: Place,
        item: &ItemInst,
    ) -> Result<u32, Refusal> {
        let input = self
            .row
            .inputs
            .iter()
            .find(|row| row.role == cell.role)
            .ok_or(Refusal::Default)?;
        let context = data.context(item, &self.row.window);
        if self.staged.len() >= 16
            || self.staged.contains_key(&cell)
            || !input.accept.evaluate(&context)
            || context.flagged("no_service") && !(cell.role == 0 && self.row.unseal_state == Some(item.state))
        {
            return Err(Refusal::Default);
        }
        let mut count = u64::from(input.count);
        let mut limit = 0;
        for staged in self.staged.values() {
            let Some(other) = self.staged_item(core, staged) else {
                continue;
            };
            if place(staged.pos) == at {
                if input.one_per_place
                    || self
                        .row
                        .inputs
                        .iter()
                        .any(|row| row.role == staged.role && row.one_per_place)
                {
                    return Err(Refusal::Default);
                }
                count += u64::from(staged.count);
            }
            // ISV-080 (Q-2608): roles with the same `same_divisor` and `same_modulus` are tested together, so the
            // input agrees with the staged inputs of each such role, its own included.
            if let Some((divisor, modulus)) = input.same
                && self
                    .row
                    .inputs
                    .iter()
                    .find(|row| row.role == staged.role)
                    .is_some_and(|row| row.same == input.same)
                && (other.item / divisor, other.item % modulus) != (item.item / divisor, item.item % modulus)
            {
                return Err(Refusal::Default);
            }
            // The limit test stays per role.
            if staged.role == cell.role
                && input
                    .limit
                    .as_ref()
                    .is_some_and(|(rule, _)| rule.evaluate(&data.context(other, &self.row.window)))
            {
                limit += 1;
            }
        }
        if count > u64::from(item.count)
            || input
                .limit
                .as_ref()
                .is_some_and(|(rule, max)| limit + u8::from(rule.evaluate(&context)) > *max)
        {
            return Err(Refusal::Default);
        }
        let target = self
            .staged
            .values()
            .find(|staged| staged.role == 0)
            .and_then(|staged| self.staged_item(core, staged));
        if let Some(rule) = self.rules.needs_target.iter().find(|rule| rule.role == cell.role)
            && target.is_none()
        {
            return Err(Refusal::Text(rule.text.clone()));
        }
        if let Some(rule) = self
            .rules
            .level_from
            .as_ref()
            .filter(|rule| rule.role == cell.role)
        {
            let level = target
                .and_then(|target| familiar_level(data, target))
                .ok_or(Refusal::Silent)?;
            let required = context
                .view
                .and_then(|view| view.get(&rule.column))
                .and_then(|value| value.as_u32())
                .ok_or(Refusal::Silent)?;
            if level < required {
                return Err(Refusal::Text(rule.text.clone()));
            }
        }
        Ok(input.count)
    }

    fn stage(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        data: &Data<'_>,
        at: Place,
        serial: u64,
        cells: impl Iterator<Item = RoleCell>,
    ) {
        let Some(item) = core.copy.slots.get(&at).filter(|item| item.serial == serial) else {
            return;
        };
        if !core.copy.areas(data).iter().any(|area| {
            area.id == at.0
                && matches!(area.kind, AreaKind::Bag | AreaKind::Extra)
                && area.has_place(data, at.1)
        }) {
            return;
        }
        let mut refusal = Refusal::Default;
        for cell in cells {
            match self.validate(core, data, cell, at, item) {
                Ok(count) => {
                    core.sounds.extend(data.item_sound(ui, self.window, item));
                    // IWN-006 (Q-2247): staging places the unit and changes its copy cell's count.
                    core.change_cell(self.window, Source::Place(at));
                    self.staged.insert(
                        cell,
                        ServiceInput {
                            role: cell.role,
                            pos: pos(at),
                            serial,
                            count,
                        },
                    );
                    return;
                }
                Err(reason) if matches!(refusal, Refusal::Default) => refusal = reason,
                Err(_) => {}
            }
        }
        match refusal {
            Refusal::Default => {
                let context = data.context(item, &self.row.window);
                let row = self
                    .rules
                    .refusals
                    .iter()
                    .find(|row| data.matches(&row.when, &context));
                let text = row.map_or("items.service.not_accepted", |row| row.text.as_str());
                if !text.is_empty() {
                    let colour = row
                        .and_then(|row| row.colour)
                        .unwrap_or_else(|| data.fail_colour());
                    core.line(data, text, colour);
                }
            }
            Refusal::Text(text) => core.line(data, &text, 0xffff0000),
            Refusal::Silent => {}
        }
    }

    fn rebuild(&mut self, core: &Core, data: &Data<'_>) {
        self.revision = core.copy.revision;
        for (cell, staged) in mem::take(&mut self.staged) {
            if let Some(item) = core
                .copy
                .slots
                .get(&place(staged.pos))
                .filter(|item| item.serial == staged.serial)
                && self.validate(core, data, cell, place(staged.pos), item) == Ok(staged.count)
            {
                self.staged.insert(cell, staged);
            }
        }
    }

    fn ready(&self) -> bool {
        !self.busy() && self.filled()
    }

    /// IWN-088: a request is pending or a run plays.
    fn busy(&self) -> bool {
        self.request.is_some() || self.playback.is_some()
    }

    /// IWN-088: every role's `required` cells are filled.
    fn filled(&self) -> bool {
        self.row.inputs.iter().all(|input| {
            self.staged.keys().filter(|cell| cell.role == input.role).count() >= usize::from(input.required)
        })
    }

    fn text_visible(&self, core: &Core, data: &Data<'_>) -> bool {
        self.final_name(data).is_none()
            && if self.rules.text_when.is_empty() {
                self.row.text != Text::None && !self.staged.is_empty()
            } else {
                self.rules.text_when.iter().any(|row| {
                    self.staged.values().any(|staged| {
                        staged.role == row.role
                            && self.staged_item(core, staged).is_some_and(|item| {
                                data.matches(&row.condition, &data.context(item, &self.row.window))
                            })
                    })
                })
            }
    }

    fn request_text(
        &self,
        core: &Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
    ) -> Option<String> {
        if !self.text_visible(core, data) {
            return None;
        }
        let entry = windows.control(ui, &self.row.window, "edit_name")?;
        let text = ui.window(self.window)?.tree.node(entry)?.text.as_ref()?;
        (!text.is_empty() && text.len() <= 64).then(|| text.clone())
    }

    fn request(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        action: ServiceAction,
    ) -> Vec<Effect> {
        self.rebuild(core, data);
        if !self.ready() || core.locked(self.window) || !controls::ready(core, data) {
            return Vec::new();
        }
        let text = self.request_text(core, ui, windows, data);
        if text.is_none() && matches!(self.row.text, Text::Required | Text::Secret) {
            // IWN-088 (Q-2506): each service may name its own line; default `items.service.text_needed`.
            core.line(data, &self.rules.text_needed, data.fail_colour());
            return Vec::new();
        }
        let seq = core.sequence();
        let target = self
            .staged
            .values()
            .find(|input| input.role == 0)
            .and_then(|input| {
                let mut item = self.staged_item(core, input)?.clone();
                item.count = input.count;
                Some(item)
            });
        let context = target.as_ref().map(|item| data.context(item, &self.row.window));
        let failure_matches = self
            .rules
            .failures
            .iter()
            .map(|row| {
                row.when.is_empty() || context.as_ref().is_some_and(|ctx| data.matches(&row.when, ctx))
            })
            .collect();
        let run = self.rules.run.as_ref();
        self.request = Some(Request {
            seq,
            action,
            failure_matches,
            slots: (run.is_some() && action == ServiceAction::Perform).then(|| core.copy.slots.clone()),
        });
        self.cover = Cover::Closed;
        self.alpha = Alpha::FULL;
        // IWN-089A (Q-2547): with a fade the run's clock starts on sending: the first frame shows at once, the cover
        // clear.
        let fade = run.map_or(0, |run| run.fade);
        let frames = if fade > 0 {
            self.run_frames(ui, windows)
        } else {
            Vec::new()
        };
        if !frames.is_empty() {
            let playback = Playback {
                start: self.now,
                animation: Animation::None,
                frames,
                opens: false,
                fade,
                reply: None,
            };
            let timings = Timings::new(data.profile);
            self.cover = playback.cover(timings, self.now);
            self.alpha = playback.alpha(timings, self.now);
            self.playback = Some(playback);
        }
        vec![Effect::WindowRequest {
            message: ClientMessage::ServiceRequest {
                seq,
                npc: self.npc,
                service: self.id,
                action,
                inputs: self.staged.values().copied().collect(),
                text,
            },
            windows: vec![self.window],
            seq,
            sound: None,
        }]
    }

    fn perform(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
    ) -> Vec<Effect> {
        if !self.ready() {
            return Vec::new();
        }
        if matches!(self.row.text, Text::Required | Text::Secret)
            && self.request_text(core, ui, windows, data).is_none()
        {
            core.line(data, &self.rules.text_needed, data.fail_colour());
            return Vec::new();
        }
        let confirm = self
            .rules
            .confirms
            .iter()
            .find(|rule| {
                self.staged
                    .values()
                    .filter_map(|staged| self.staged_item(core, staged))
                    .any(|item| data.matches(&rule.when, &data.context(item, &self.row.window)))
            })
            .map(|rule| rule.text.as_str())
            .or(self.row.confirm.as_deref());
        if let Some(text) = confirm.and_then(|id| data.text(id, &[])) {
            self.confirming = true;
            // IWN-088 (Q-2021): `confirm_at = "window"` gives the window a box of its own instead of the shared one.
            vec![match self.rules.confirm_at {
                ConfirmAt::Screen => Effect::YesNo { id: CONFIRM, text },
                ConfirmAt::Window => Effect::WindowYesNo {
                    id: CONFIRM,
                    text,
                    window: self.window,
                    nation: self.rules.confirm_layout_nation,
                },
            }]
        } else {
            self.request(core, ui, windows, data, ServiceAction::Perform)
        }
    }

    fn roulette_items(&self, core: &Core) -> Option<&[u32]> {
        self.staged
            .values()
            .filter_map(|staged| self.staged_item(core, staged))
            .find_map(|item| {
                self.rules
                    .roulette
                    .get(&item.item.to_string())
                    .filter(|items| !items.is_empty())
            })
            .map(Vec::as_slice)
    }

    fn advance_roulette(
        &mut self,
        ui: &WindowManager,
        windows: &Windows,
        timings: Timings,
        (now, random): (f64, &mut Pcg32),
    ) {
        if self.roulette.is_none() {
            return;
        }
        let cells = self.result_cells(ui, windows);
        if let Some(roulette) = &mut self.roulette {
            roulette.advance(timings, now, &cells, random);
        }
    }

    fn start_roulette(&mut self, core: &Core, ui: &WindowManager, windows: &Windows, now: f64) {
        if !self.ready() || self.roulette.is_some() || self.result_cells(ui, windows).is_empty() {
            return;
        }
        if let Some(items) = self.roulette_items(core) {
            self.roulette = Some(Roulette {
                start: now,
                step: None,
                items: items.to_vec(),
                shown: None,
            });
            // A stale preview must not compete with the roulette for the result cell.
            self.result = None;
            self.settled_prompt = None;
            self.rolling_prompt = true;
        }
    }

    fn final_name<'a>(&self, data: &'a Data<'_>) -> Option<&'a str> {
        let result = self.shown_result().filter(|result| {
            self.rules.final_name
                && result.action == ServiceAction::Perform
                && result.animation != Animation::Failure
        })?;
        let item = &result.item.inst;
        let kind = data.item(item.item)?.get("familiar");
        if !matches!(
            kind,
            Some(cs_world::items::ItemValue::Enum { name: "familiar", .. })
        ) {
            return None;
        }
        Some(&data.player.familiar_records.get(&item.serial)?.name)
    }

    fn open_help(
        &mut self,
        ui: &mut WindowManager,
        data: &Data<'_>,
        metrics: &mut impl cs_ui::text::TextMetrics,
    ) {
        let Some(mut page) = self.row.help.and_then(|page| Help::new(page, data)) else {
            return;
        };
        let Some(help) = ui.named_window("help") else {
            return;
        };
        let Some(window) = ui.window_mut(help) else { return };
        page.update(&mut window.tree, data, metrics, &UiFrame::default(), false, true);
        ui.hide(self.window);
        ui.show(help, false);
        self.help = Some(help);
        self.help_page = Some(page);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    Default,
    Text(String),
    Silent,
}

fn familiar_level(data: &Data<'_>, item: &ItemInst) -> Option<u32> {
    Some(u32::from(data.player.familiar_records.get(&item.serial)?.level))
}

fn frame_prefix(animation: Animation) -> Option<&'static str> {
    match animation {
        Animation::None => None,
        Animation::Success => Some("img_s_load_"),
        Animation::Failure => Some("img_f_load_"),
    }
}

impl Service {
    pub(crate) fn inspect_cells(
        &self,
        core: &Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
    ) -> Vec<Cell> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        let mut cells = session.copy_cells(ui, windows, core, data);
        cells.retain(|cell| match cell.source {
            Source::Place(at) => session.copy_item(core, at).is_some(),
            _ => false,
        });
        cells.extend(
            session
                .role_cells(ui, windows)
                .into_iter()
                .filter_map(|(role, node)| {
                    let item = session.staged.get(&role)?;
                    session.staged_item(core, item)?;
                    Some(Cell {
                        window: session.window,
                        node,
                        count: None,
                        role: CellRole::Copy,
                        source: Source::Place(place(item.pos)),
                    })
                }),
        );
        cells
    }

    /// IWN-001, IWN-050 (Q-1909): the units each copy cell draws, less those staged; none for a cell that shows no
    /// item (all its units staged or performed, or its icon held), so no tooltip shows over it and a tooltip's
    /// `{count}` is the cell's. Staging changes only the window (IWN-087), so the bag copy still holds these items.
    pub(crate) fn drawn_cells(
        &self,
        core: &Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
    ) -> Vec<DrawnCell> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        session
            .copy_cells(ui, windows, core, data)
            .into_iter()
            .filter_map(|cell| {
                let Source::Place(at) = cell.source else {
                    return None;
                };
                let item = (!core.icon_held(cell.node))
                    .then(|| session.copy_item(core, at))
                    .flatten();
                Some((cell.node, item.map(|item| item.count)))
            })
            .collect()
    }

    /// IWN-050A (Q-2506): the items the staged and result cells show, as their tooltips read them: a staged unit with
    /// its staged count, a result with the values of the reply's `result` (after `perform` and `preview` alike), each
    /// in the cell it is drawn in. None from the send until the covers or the run are done, nor while a roulette rolls.
    pub(crate) fn hover_cells(&self, core: &Core, ui: &WindowManager, windows: &Windows) -> Vec<ServiceCell> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        if session.busy() || session.roulette.is_some() || session.cover != Cover::Hidden {
            return Vec::new();
        }
        let result_cell = session
            .result
            .as_ref()
            .and(session.result_cells(ui, windows).first().copied());
        let mut cells: Vec<_> = session
            .role_cells(ui, windows)
            .into_iter()
            .filter(|&(_, node)| Some(node) != result_cell)
            .filter_map(|(cell, node)| {
                let input = session.staged.get(&cell)?;
                let mut item = session.staged_item(core, input)?.clone();
                item.count = input.count;
                Some(ServiceCell {
                    node,
                    item,
                    pos: Some(input.pos),
                })
            })
            .collect();
        if let (Some(result), Some(node)) = (&session.result, result_cell) {
            cells.push(ServiceCell {
                node,
                item: result.item.inst.clone(),
                pos: result.item.pos,
            });
        }
        cells
    }

    pub(crate) fn window(&self) -> Option<WindowId> {
        Some(self.session.as_ref()?.window)
    }

    pub(crate) fn refresh(
        &mut self,
        core: &Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
    ) {
        let Some(session) = &mut self.session else { return };
        let name = &session.row.window;
        let set_visible = |ui: &mut WindowManager, role: &str, visible: bool| {
            if let Some(node) = windows.control(ui, name, role)
                && let Some(window) = ui.window_mut(session.window)
            {
                window.tree.set_hidden(node, !visible);
            }
        };
        let balance = if session.row.currency == 0 {
            core.copy.money
        } else {
            controls::currency_stat(data, session.row.currency)
                .and_then(|stat| data.player.stats.get(&stat))
                .and_then(|&amount| u64::try_from(amount).ok())
                .unwrap_or_default()
        };
        windows.set_text(ui, name, "text_gold", data.money(balance));
        let show_text = session.text_visible(core, data);
        set_visible(ui, "edit_name", show_text);
        set_visible(ui, "str_label", show_text);
        if let Some(node) = windows
            .control(ui, name, "edit_name")
            .and_then(|id| ui.window_mut(session.window)?.tree.node_mut(id))
        {
            if mem::take(&mut session.clear_text) {
                node.text = Some(String::new());
            }
            if let NodeKind::Entry(entry) = &mut node.kind {
                entry.password = session.row.text == Text::Secret;
                entry.max_bytes = entry.max_bytes.min(64);
            }
        }
        // IWN-086 (Q-1893): when staging shows `edit_name`, it takes the text focus (UIS-034) without a click. Only
        // on the change from hidden: a player who then focuses another entry keeps that focus.
        let shown = show_text && !session.text_shown;
        session.text_shown = show_text;
        if shown
            && let Some(entry) = windows.control(ui, name, "edit_name")
            && let Some(window) = ui.window_mut(session.window)
        {
            window.tree.focus_entry(Some(entry));
        }
        set_visible(ui, "btn_review", session.row.preview);
        set_visible(
            ui,
            "btn_conversation",
            session.row.help.is_some_and(|page| {
                data.tables
                    .get("help_pages")
                    .and_then(|table| table.get(page))
                    .is_some()
            }),
        );
        let prompt = session.prompt(core, data);
        windows.set_text(ui, name, "text_prompt", prompt.clone());
        windows.set_text(ui, name, "text_prompt_sub", prompt);
        let roulette = session.roulette.is_some();
        // IWN-088: a roulette service shows both buttons throughout (no rule hides them); Start
        // and Stop do nothing until a piece is staged or the roulette runs.
        let rolls = session.rules.roulette.values().any(|items| !items.is_empty())
            && !session.result_cells(ui, windows).is_empty();
        set_visible(ui, "btn_start", rolls);
        set_visible(ui, "btn_stop", rolls);
        // IWN-088: a pending request or a playing run only blocks presses, so the buttons keep their look then
        // (UIS-030, Q-2474); missing inputs or a roulette disable them.
        let busy = session.busy();
        let filled = session.filled();
        for (button, enabled) in [
            ("btn_ok", filled && !roulette),
            ("btn_review", filled && !roulette),
            ("btn_start", filled),
            ("btn_cancel", true),
        ] {
            if let Some(node) = windows
                .control(ui, name, button)
                .and_then(|id| ui.window_mut(session.window)?.tree.node_mut(id))
            {
                node.disabled = !enabled;
                node.ignores_input = busy;
            }
        }
        // IWN-089A (Q-2414): a run replaces the covers and frame rows, which stay hidden. Outside a run its group and
        // frames are hidden; sending shows the group and the cover, and a reply with an animation shows one frame at
        // a time.
        let run = session.rules.run.as_ref();
        let shown = session.cover != Cover::Hidden;
        for name in COVERS {
            set_visible(ui, name, shown && run.is_none());
        }
        for animation in [Animation::Success, Animation::Failure] {
            if let Some(prefix) = frame_prefix(animation) {
                for i in 0..=18 {
                    set_visible(
                        ui,
                        &format!("{prefix}{i}"),
                        run.is_none() && session.cover == Cover::Frame(animation, i),
                    );
                }
            }
        }
        if let Some(run) = run {
            for path in run.group.iter().chain(&run.cover_paths()) {
                set_visible(ui, path, shown);
            }
            for (index, path) in (0..=u8::MAX).zip(run.frame_paths()) {
                set_visible(
                    ui,
                    &path,
                    matches!(session.cover, Cover::Frame(_, at) if at == index),
                );
            }
        }
        // IWN-088 (Q-2167): `img_upgrade` shows over the target cell after a success, until the press that returns
        // the result; `img_result` covers the result cell while neither a success nor a preview shows: from opening,
        // after a reset or a reply without `result`, and over a perform result that is not a success. A rolling
        // roulette counts as a preview from Start until the reply settles it (Q-2173). A run's result, and so its
        // overlay, waits for the last frame (IWN-089A, #225).
        let shown = session
            .shown_result()
            .filter(|_| !session.result_cells(ui, windows).is_empty());
        let success = shown.is_some_and(|result| result.animation == Animation::Success);
        let preview = shown.is_some_and(|result| result.action == ServiceAction::Preview);
        set_visible(ui, "img_upgrade", success);
        set_visible(ui, "img_result", !success && !preview && !session.rolling_prompt);
        let final_name = session.final_name(data);
        set_visible(ui, "txt_final_name", final_name.is_some());
        set_visible(ui, "img_final_0", final_name.is_some());
        set_visible(ui, "img_final_1", final_name.is_some());
        windows.set_text(ui, name, "txt_final_name", final_name.unwrap_or_default().into());
        for cell in session.copy_cells(ui, windows, core, data) {
            let Source::Place(at) = cell.source else { continue };
            let count = (!core.icon_held(cell.node))
                .then(|| session.copy_item(core, at))
                .flatten()
                .and_then(|item| {
                    data.count(
                        &item,
                        name,
                        CellRole::Copy,
                        core.as_opened(session.window, cell.source),
                    )
                });
            if let Some(node) = cell
                .count
                .and_then(|id| ui.window_mut(session.window)?.tree.node_mut(id))
            {
                node.text = Some(count.map_or_else(String::new, |count| count.to_string()));
                crate::hud::set_text_effect(node, cs_profile::engine::hud::TextEffect::Drop);
            }
        }
    }

    pub(crate) fn draw(
        &self,
        core: &Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        controls: &mut cs_ui::controls::Controls,
        list: &mut cs_ui::draw::UiDrawList,
    ) -> Result<(), cs_ui::text::TextError> {
        let Some(session) = &self.session else {
            return Ok(());
        };
        let Some(tree) = ui.window(session.window).map(|window| &window.tree) else {
            return Ok(());
        };
        let Some(root) = tree.root() else { return Ok(()) };
        let name = &session.row.window;
        let cells = session.copy_cells(ui, windows, core, data);
        let roles = session.role_cells(ui, windows);
        let covers = COVERS.map(|cover| windows.control(ui, name, cover));
        let overlays = ["img_upgrade", "img_result"].map(|role| windows.control(ui, name, role));
        let counts: Vec<_> = cells.iter().filter_map(|cell| cell.count).collect();
        let run = session
            .rules
            .run
            .as_ref()
            .map(|run| RunNodes::resolve(run, ui, windows, name));
        let frame = match (session.cover, &run) {
            (Cover::Frame(_, index), Some(run)) => run.frames.get(usize::from(index)).copied().flatten(),
            (Cover::Frame(animation, index), None) => frame_prefix(animation)
                .and_then(|prefix| windows.control(ui, name, &format!("{prefix}{index}"))),
            _ => None,
        };
        let skipped: Vec<_> = counts
            .iter()
            .copied()
            .chain(covers.into_iter().flatten())
            .chain(overlays.into_iter().flatten())
            .chain(frame)
            .chain(run.iter().flat_map(RunNodes::all))
            .collect();
        controls.draw_control_tree(tree, root, &skipped, list)?;
        let draw_item = |list: &mut cs_ui::draw::UiDrawList, node, item: &ItemInst| {
            if tree.is_visible(node)
                && let Some(node) = tree.node(node)
            {
                data.draw_icon(list, item, name, node.rect.map(|n| n as f32), false);
            }
        };
        for cell in cells {
            if let Source::Place(at) = cell.source
                && !core.icon_held(cell.node)
                && let Some(item) = session.copy_item(core, at)
            {
                draw_item(list, cell.node, &item);
            }
        }
        let result_cell = session.result_cells(ui, windows).first().copied();
        // IWN-089A (#225): while a run's frames play, its result is not drawn yet.
        let result = session.shown_result();
        for (cell, node) in &roles {
            if let Some(input) = session.staged.get(cell)
                && let Some(item) = session.staged_item(core, input)
                && (result_cell != Some(*node) || result.is_none())
            {
                draw_item(list, *node, item);
            }
        }
        if let Some(result) = result
            && let Some(node) = result_cell
        {
            draw_item(list, node, &result.item.inst);
        }
        if let Some((node, item)) = session.roulette.as_ref().and_then(|roulette| roulette.shown) {
            draw_item(
                list,
                node,
                &ItemInst {
                    serial: 0,
                    item,
                    count: 1,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                },
            );
        }
        for node in counts
            .into_iter()
            .chain(overlays.into_iter().flatten())
            .filter(|&node| tree.is_visible(node))
        {
            controls.draw_control_tree(tree, node, &[], list)?;
        }
        if session.cover != Cover::Hidden {
            for (bottom, node) in [false, true].into_iter().zip(covers) {
                if let Some(node) = node.filter(|&node| tree.is_visible(node))
                    && let Some(mut quad) = tree.image_quad(node, u32::MAX)
                {
                    if let Cover::Open(step) = session.cover {
                        let fraction = (f32::from(step) + 1.0).min(10.0) / 10.0;
                        let [left, top, right, lower] = quad.rect;
                        let [u0, v0, u1, v1] = quad.uv;
                        let y = (lower - top) * fraction;
                        let v = (v1 - v0) * fraction;
                        if bottom {
                            quad.rect = [left, top, right, lower - y];
                            quad.uv = [u0, v0 + v, u1, v1];
                        } else {
                            quad.rect = [left, top + y, right, lower];
                            quad.uv = [u0, v0, u1, v1 - v];
                        }
                    }
                    if quad.rect[1] < quad.rect[3] {
                        list.quads.push(quad);
                    }
                }
            }
        }
        // IWN-089A (Q-2414): the run draws over the cells as the covers do: its group, then the cover, then the frame
        // that shows.
        if let Some(run) = &run {
            let parts: Vec<_> = run
                .cover
                .into_iter()
                .chain(run.frames.iter().copied().flatten())
                .collect();
            if let Some(group) = run.group.filter(|&node| tree.is_visible(node)) {
                controls.draw_control_tree(tree, group, &parts, list)?;
            }
            if let Some(cover) = run.cover.filter(|&node| tree.is_visible(node)) {
                // IWN-089A (Q-2544): the cover draws at its fade's opacity, stepping linearly.
                let first = list.quads.len();
                controls.draw_control_tree(tree, cover, &[], list)?;
                for quad in list.quads.iter_mut().skip(first) {
                    quad.colour = session.alpha.apply(quad.colour);
                }
            }
        }
        if let Some(frame) = frame.filter(|&node| tree.is_visible(node)) {
            controls.draw_control_tree(tree, frame, &[], list)?;
        }
        Ok(())
    }
}

/// IWN-089A (Q-2414): the nodes of a service's `run` in its window: the group, the cover (as given, else in the group)
/// and each frame in order, `None` for one the layout lacks.
struct RunNodes {
    group: Option<NodeId>,
    cover: Option<NodeId>,
    frames: Vec<Option<NodeId>>,
}

impl RunNodes {
    fn resolve(run: &ServiceRun, ui: &WindowManager, windows: &Windows, window: &str) -> Self {
        Self {
            group: run
                .group
                .as_deref()
                .and_then(|group| windows.control(ui, window, group)),
            cover: run
                .cover_paths()
                .iter()
                .find_map(|path| windows.control(ui, window, path)),
            frames: run
                .frame_paths()
                .iter()
                .map(|path| windows.control(ui, window, path))
                .collect(),
        }
    }

    fn all(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.group
            .into_iter()
            .chain(self.cover)
            .chain(self.frames.iter().copied().flatten())
    }
}

#[cfg(test)]
mod count_opening_tests;
#[cfg(test)]
mod text_focus_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_first_failure_matching_the_sent_input_and_code() {
        let row = |code: Option<&str>, text: &str| ServiceFailure {
            code: code.map(str::to_owned),
            when: String::new(),
            text: text.into(),
            colour: None,
        };
        let rows = [
            row(Some("failed"), "first"),
            row(Some("busy"), "second"),
            row(Some("failed"), ""),
            row(None, "fallback"),
        ];
        let matches = [false, true, true, true];
        assert_eq!(
            matching_failure(&rows, &matches, ItemCode::Failed).map(|r| r.text.as_str()),
            Some("")
        );
        assert_eq!(
            matching_failure(&rows, &matches, ItemCode::Busy).map(|r| r.text.as_str()),
            Some("second")
        );
        assert_eq!(
            matching_failure(&rows, &matches, ItemCode::Stale).map(|r| r.text.as_str()),
            Some("fallback")
        );
        assert!(matching_failure(&[], &[], ItemCode::Failed).is_none());
    }
}

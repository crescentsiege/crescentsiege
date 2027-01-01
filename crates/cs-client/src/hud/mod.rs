//! Profile-driven world HUD built on the M4 window manager and controls.

pub(crate) mod arguments;
mod balloons;
mod bars;
pub(crate) mod chat;
mod combat;
mod death;
pub(crate) use death::{RESPAWN_PROMPT, RESPAWN_REFUSED};
mod exp;
mod hp_bar;
mod minimap;
pub(crate) use minimap::MapDraw;
mod notices;
pub(crate) mod plates;
pub(crate) mod row_list;
pub mod rules;
pub(crate) mod runtime_text;
mod server_notice;
pub(crate) mod target;
mod task_bar;
pub(crate) mod windows;

/// The task bar's two variant groups, for TST-042A's experience check.
#[cfg(feature = "dev")]
pub(crate) const TASK_BAR_VARIANTS: [&str; 2] = task_bar::VARIANTS;
pub(crate) use windows::find_control;

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, VecDeque},
};

use cs_formats::{
    strings::{
        Catalog, StringId,
        format::{Formatter, Value},
    },
    table::{Table, Value as Column},
};
use cs_profile::{
    Profile,
    engine::{
        hud::{self, ChatRoute, HudSettings, HudString, MpSet, NoticeQueue, TaskbarButton, WindowRole},
        npcs::{LEVELS, NPC_TEMPLATES},
    },
};
use cs_render::hud::world_text::{Label, View};
use cs_ui::{
    UiEvent, UiFrame, UiPlatform,
    windows::{WindowId, WindowManager},
};
use cs_world::{
    effects::{
        events::EventTable,
        motion::Motion,
        random::{Pcg32, streams},
        request::{Destination, EffectRequest, EntityJoint},
    },
    entities::{Entity, EntityStore, Kind},
};

use crate::{
    front::messages::CharacterState,
    session::messages::{CharState, EntityId, ServerMessage},
};
use balloons::Balloons;
use bars::Update;
pub(crate) use combat::subject_visible;
use combat::{Combat, CombatFrame};
use exp::{Experience, LevelRows};
use hp_bar::{Vital, VitalLine};
pub(crate) use plates::{PartyPlate, PlatePose};
use plates::{PlateFrame, PlateMarks, Plates};
pub(crate) use plates::{effective_npc_type, npc_type as plate_npc_type};
use task_bar::TaskBar;
pub(crate) use task_bar::{OwnMarks, Player};
use windows::{Lookup, Windows, set_text};

/// One localized system information line, with an ARGB colour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub colour: u32,
}

/// TST-051A item 4 (Q-2386): an own blow's result as the HUD took it: an own `AttackResult`, or an entry of an own
/// cast's `SkillEffect` as it lands (SKC-054). The played-sequence runner reads its `miss` events from these, since
/// a blow that did nothing may print no line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnBlow {
    /// The result was `miss`.
    pub missed: bool,
    /// The hit points the target lost: the strike's damage, or the entry's hp loss (0 for none or a gain).
    pub lost: u32,
    /// A blow meant to take hp: every own strike, and the entries, on an entity other than the caster, of a cast of a
    /// skill whose effects take hp as it lands ([`crate::skills::cast::takes_hp`]). Other entries (a status that took
    /// hold, a heal, a buff) are no blow.
    pub damaging: bool,
    /// The HUD printed a line for it (HUD-090: a missed or a damage line), which the runner reads as its event.
    pub printed: bool,
    /// The entity struck: the strike's or the entry's target.
    pub target: EntityId,
    /// TST-051A item 10 (Q-2540): an entry of a later `SkillEffect` of a cast that has already landed, a periodic
    /// tick of an effect over time (SKC-054, SKS-054). A strike and a cast's landing are none.
    pub periodic: bool,
    /// TST-051A item 12 (Q-2554): an entry of the `SkillEffect` that answers the client's `ProjectileHit` (SKC-053),
    /// the landing of a flight the client reported. A strike, a tick and a landing the client reported no hit for are
    /// none.
    pub projectile: bool,
}

impl OwnBlow {
    /// The blow of `message` when it is an `AttackResult` by `own`; `printed` is whether its line was printed.
    pub(crate) fn strike(message: &ServerMessage, own: Option<EntityId>, printed: bool) -> Option<Self> {
        match message {
            ServerMessage::AttackResult {
                attacker,
                target,
                result,
                damage,
                ..
            } if Some(*attacker) == own => Some(Self {
                missed: *result == crate::session::messages::AttackOutcome::Miss,
                lost: *damage,
                damaging: true,
                printed,
                target: *target,
                periodic: false,
                projectile: false,
            }),
            _ => None,
        }
    }

    /// The blow of an entry of a cast by `own`, of a skill whose effects take hp when `damaging` (SKC-054).
    pub(crate) fn entry(
        hit: &crate::session::messages::SkillHit,
        own: Option<EntityId>,
        damaging: bool,
        printed: bool,
    ) -> Self {
        Self {
            missed: hit.result == crate::session::messages::SkillHitResult::Miss,
            lost: hit.hp.min(0).unsigned_abs(),
            damaging: damaging && own != Some(hit.target),
            printed,
            target: hit.target,
            periodic: false,
            projectile: false,
        }
    }

    /// TST-051A item 10 (Q-2540): the blow is an entry of a periodic tick when `periodic`.
    pub(crate) fn ticked(mut self, periodic: bool) -> Self {
        self.periodic = periodic;
        self
    }

    /// TST-051A item 12 (Q-2554): the blow is an entry of the answer to a `ProjectileHit` when `projectile`.
    pub(crate) fn answering(mut self, projectile: bool) -> Self {
        self.projectile = projectile;
        self
    }
}

#[derive(Debug, Clone, Copy)]
enum LineRoute {
    System,
    Chat,
    Info,
    InfoWithChatFallback,
}

/// HUD-015 (Q-2491), HUD-130 (Q-2509): a line that came before `info_box` was built.
#[derive(Debug)]
enum EarlyInfo {
    /// An information line, with its string ID.
    Information(Line, Option<String>),
    /// An `info` notice made for the information box: its channel, sender and line, and whether the channel is
    /// shown.
    Notice {
        channel: Option<usize>,
        from: Option<String>,
        line: Line,
        shown: bool,
    },
}

/// Events shared with the world presentation and later HUD features.
#[derive(Debug, Clone)]
pub enum Event {
    Effect(EffectRequest),
    RefreshStatusAndSkills,
    HelperLevelUp,
    HelperRespawn,
    /// Chat routed to a notice presentation by the profile.
    ChatNotice {
        route: ChatRoute,
        timing: Option<NoticeQueue>,
        line: Line,
    },
}

#[derive(Clone, Copy)]
pub(crate) struct Text<'a> {
    pub profile: &'a Profile,
    pub catalog: &'a Catalog,
    pub language: &'a str,
}

#[derive(Clone, Copy)]
pub(crate) struct WorldTextContext<'a> {
    pub entities: &'a EntityStore,
    pub hostility: crate::world::hostility::Hostility<'a>,
    pub text: Text<'a>,
    pub zone: u16,
    pub gm_level: u8,
    pub event_player: Option<u32>,
    pub now: f64,
    pub symbol: &'a dyn Fn(u32, u16) -> Option<String>,
}

impl<'a> Text<'a> {
    /// MSG-009A: the spawn carries a literal name (a player's, or a named familiar's) or nothing; an unnamed NPC,
    /// monster or companion (FMS-030: a guard, an unnamed familiar) shows its template's localized `name`.
    pub(crate) fn entity_name(self, entity: &'a Entity, npcs: Option<&Table>) -> Cow<'a, str> {
        if matches!(entity.kind, Kind::Npc | Kind::Monster) {
            return self.template_named(&entity.name, entity.template, npcs);
        }
        Cow::Borrowed(&entity.name)
    }

    /// MSG-009A: a non-empty name is literal and never looked up; an empty one is the template's `name` string ID,
    /// resolved in the player's language (a template without one shows none).
    pub(crate) fn template_named(self, name: &'a str, template: u32, npcs: Option<&Table>) -> Cow<'a, str> {
        if name.is_empty()
            && let Some(id) = npc_template_name(npcs, template)
        {
            return self.catalog.resolve(self.language, id).text;
        }
        Cow::Borrowed(name)
    }

    pub fn format(self, id: &str, args: &[(&str, Value<'_>)]) -> String {
        arguments::check_kinds(id, args);
        let resolved = self.catalog.resolve(self.language, id);
        Formatter::new(resolved.language).format_text(id, &resolved.text, |name| {
            args.iter()
                .find_map(|(key, value)| (*key == name).then_some(*value))
        })
    }

    pub(crate) fn optional_format(self, id: &str, args: &[(&str, Value<'_>)]) -> Option<String> {
        arguments::check_kinds(id, args);
        let resolved = self.optional_string(id)?;
        Some(
            Formatter::new(resolved.language).format_text(id, &resolved.text, |name| {
                args.iter()
                    .find_map(|(key, value)| (*key == name).then_some(*value))
            }),
        )
    }

    pub(crate) fn optional_string(self, id: &str) -> Option<cs_formats::strings::Resolved<'a>> {
        let default = cs_profile::engine::fonts::default_language(self.profile).to_ascii_lowercase();
        self.catalog
            .get(&self.language.to_ascii_lowercase(), id)
            .or_else(|| self.catalog.get(&default, id))
    }

    pub fn optional(self, id: HudString) -> Option<String> {
        Some(
            id.resolve(self.profile, self.catalog, self.language)?
                .text
                .to_string(),
        )
    }

    /// STR-012 with specs/32 `Args` (Q-1721): the i-th value fills the i-th argument name the key declares
    /// ([`arguments::Positional`]).
    pub(crate) fn positional(self, id: &StringId, args: &[String]) -> String {
        let resolved = self.catalog.resolve(self.language, id.as_str());
        let mut values = arguments::Positional::new(self.profile, self.catalog, id.as_str(), args);
        Formatter::new(resolved.language).format_text(id.as_str(), &resolved.text, |name| {
            values
                .get(name)
                .map(|value| Value::Text(self.catalog.argument(self.language, value)))
        })
    }

    /// HUD-131 (Q-1019): a notice with both a template and literal text fills the template's `{text}` from the
    /// literal (which is never parsed); a template without `{text}` is followed by the literal on its own line.
    /// The other placeholders take the positional arguments as `positional` does.
    pub(crate) fn with_literal(self, id: &StringId, args: &[String], literal: &str) -> String {
        let resolved = self.catalog.resolve(self.language, id.as_str());
        let mut values = arguments::Positional::new(self.profile, self.catalog, id.as_str(), args);
        let mut used = false;
        let text = Formatter::new(resolved.language).format_text(id.as_str(), &resolved.text, |name| {
            if name == "text" {
                used = true;
                return Some(Value::Text(literal));
            }
            values
                .get(name)
                .map(|value| Value::Text(self.catalog.argument(self.language, value)))
        });
        if used { text } else { format!("{text}\n{literal}") }
    }

    fn hud(self, id: HudString, args: &[(&str, Value<'_>)]) -> String {
        self.format(id.id(), args)
    }
}

fn npc_template_name(npcs: Option<&Table>, template: u32) -> Option<&str> {
    match npcs?.get(template)?.get("name")? {
        Column::Text(id) => Some(id),
        _ => None,
    }
}

/// SKC-054, HUD-090: the line an own cast's entry prints: `hud.combat.missed` for a `miss` entry unless
/// `hud.combat.missed_skills` is false (Q-2387), `hud.target.damaged` for an hp loss while the damage lines come from
/// the results (`hud.combat.damage_lines` = `attack_result`), else none.
fn skill_hit_string(settings: &HudSettings, hit: &crate::session::messages::SkillHit) -> Option<HudString> {
    if hit.result == crate::session::messages::SkillHitResult::Miss {
        settings.combat_missed_skills.then_some(HudString::Missed)
    } else if hit.hp < 0 && settings.combat_damage_lines == hud::DamageLines::AttackResult {
        Some(HudString::TargetDamaged)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy)]
enum Alert {
    Attacked,
    Death,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Preferences {
    pub names: bool,
}

#[derive(Debug)]
pub(crate) enum Confirmation {
    Window(String),
    Action(hud::Action, Option<hud::ActionArgument>),
}

#[derive(Debug)]
pub struct Hud {
    pub(crate) windows: Windows,
    pub(crate) item_windows: crate::items::Windows,
    pub(crate) item_info: crate::items::status::ItemInfo,
    pub(crate) items: crate::items::ItemUi,
    pub(crate) buffs: crate::skills::buffs::Buffs,
    pub(crate) skill_window: crate::skills::window::SkillWindow,
    pub(crate) class_window: crate::skills::class_window::ClassWindow,
    pub(crate) chat: chat::Chat,
    command_list: chat::command_list::CommandList,
    task: TaskBar,
    placement: hp_bar::Placement,
    settings: HudSettings,
    target: target::TargetBar,
    hp: Vital,
    mp: Vital,
    experience: Experience,
    mp_set: Option<MpSet>,
    bindings: EventTable,
    /// The HUD's choices (specs/29): ENG-100's HUD stream.
    pub(crate) random: Pcg32,
    /// The `random` choices of the event effects the HUD requests (FXR-098): FXR-004's client generator, stream 0.
    effect_random: Pcg32,
    lines: VecDeque<Line>,
    line_routes: VecDeque<LineRoute>,
    system_route: ChatRoute,
    /// HUD-015 (Q-2491): whether the profile lists an `info_box` window. Only a profile without one sends
    /// information lines to `chat`.
    info_box: bool,
    /// HUD-015 (Q-2491): information lines, with their string IDs, that came before `info_box` was built (as
    /// on arriving in a zone), in order; they go there once it is. HUD-130 (Q-2509): `info` notices wait here
    /// too.
    early_info: VecDeque<EarlyInfo>,
    plates: Plates,
    balloons: Balloons,
    combat: Combat,
    notices: notices::Notices,
    server_notice: server_notice::ServerNotice,
    minimap: minimap::Minimap,
    death: death::Death,
    class: u16,
    events: Vec<Event>,
    alerts: Vec<(f64, Alert)>,
    last_attacked: Option<f64>,
    names: bool,
    saved_names: Option<bool>,
    pub(crate) zone: u16,
    pub(crate) confirmation: Option<Confirmation>,
    /// HUD-150 (Q-1910, Q-1911): `hud.minimap.start_visible`, until this HUD's first [Self::enter] (world entry).
    start_minimap: bool,
    /// TST-051A item 4 (Q-2386): the own blows taken since the runner last took them, while it traces them (`None`
    /// otherwise, so nothing is kept in play).
    pub(crate) own_blows: Option<Vec<OwnBlow>>,
    /// TST-051A item 10 (Q-2540): while the own blows are traced, the entity of each `hud.target.damaged` line printed
    /// since the runner last took them, in print order (`None` otherwise).
    pub(crate) damage_lines: Option<Vec<EntityId>>,
}

impl Hud {
    pub(crate) fn command_list_key(&mut self, ui: &WindowManager, key: &cs_ui::input::KeyboardEvent) -> bool {
        self.command_list.key(ui, &self.windows, key)
    }

    pub(crate) fn command_list_input(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        frame: &mut UiFrame,
        player: Player,
        player_target: bool,
    ) -> Option<chat::command::Invocation> {
        let line = self.command_list.update(
            ui,
            &self.windows,
            text,
            &self.settings,
            frame,
            (player, player_target),
        )?;
        self.chat.parse(text, &line, player)
    }

    /// `seed` is the presentation random source's seed (ENG-100, [`crate::front::FrontRuntime::presentation_seed`]).
    pub(crate) fn new(profile: &Profile, initial: &CharState, zone: u16, seed: u64) -> Self {
        let settings = HudSettings::from_profile(profile);
        let start_minimap = settings.minimap_start_visible;
        Self {
            windows: Windows::default(),
            item_windows: crate::items::Windows::default(),
            item_info: crate::items::status::ItemInfo::new(profile),
            items: crate::items::ItemUi::new(profile, initial),
            buffs: Default::default(),
            skill_window: crate::skills::window::SkillWindow::new(profile, initial.class, initial.level),
            class_window: Default::default(),
            chat: chat::Chat::new(profile),
            command_list: Default::default(),
            task: TaskBar::new(
                settings.taskbar_start_variant,
                hud::taskbar_buttons(profile),
                task_bar::Parts::from_profile(profile),
            ),
            placement: hp_bar::Placement::default(),
            plates: Plates::new(profile, &settings),
            balloons: Balloons::new(profile, &settings),
            combat: Combat::new(profile),
            minimap: minimap::Minimap::new(profile, &settings, initial.class),
            settings,
            target: Default::default(),
            hp: Vital::new(initial.hp, initial.hp_max),
            mp: Vital::new(initial.mp, initial.mp_max),
            experience: Experience::new(initial.experience, initial.experience_next),
            mp_set: hud::vitals_mp_sets(profile)
                .into_iter()
                .find(|set| set.classes.contains(&initial.class)),
            bindings: EventTable::from_profile(profile),
            random: Pcg32::new(seed, streams::HUD),
            effect_random: Pcg32::new(seed, streams::CLIENT),
            lines: VecDeque::new(),
            line_routes: VecDeque::new(),
            system_route: hud::chat_channels(profile)
                .into_iter()
                .find(|channel| channel.name == "system")
                .map_or(ChatRoute::Info, |channel| channel.route),
            info_box: profile
                .front_data()
                .windows
                .contains_key(WindowRole::InfoBox.name()),
            early_info: VecDeque::new(),
            notices: notices::Notices::default(),
            server_notice: Default::default(),
            death: death::Death::default(),
            class: initial.class,
            events: Vec::new(),
            alerts: Vec::new(),
            last_attacked: None,
            names: true,
            saved_names: None,
            zone,
            confirmation: None,
            start_minimap,
            own_blows: None,
            damage_lines: None,
        }
    }

    pub fn lines(&self) -> &VecDeque<Line> {
        &self.lines
    }

    /// Chat or information scrollback in arrival order, before applying the active tab and view.
    pub fn chat_lines(&self, information: bool) -> impl Iterator<Item = &Line> {
        self.chat.lines(information)
    }

    /// Layout assets or registry roles and controls that did not bind because the layout lacks them (LAY-060).
    pub fn missing_bindings(&self) -> impl Iterator<Item = (&str, &str)> {
        self.windows.missing().chain(self.item_windows.missing())
    }

    /// Layout assets and controls that did not bind because they have the wrong kind (HUD-008, HLP-001); they are
    /// reported `wrong kind`, not `missing`.
    pub fn wrong_kind_bindings(&self) -> impl Iterator<Item = (&str, &str)> {
        self.windows.wrong_kind()
    }

    /// Finds an M10 control in the currently bound layout.
    pub fn m10_control(&self, window: &str, canonical: &str) -> Option<cs_ui::NodeId> {
        self.windows.m10_control(window, canonical)
    }

    pub(crate) fn set_social_plate_marks(
        &mut self,
        friends: std::collections::BTreeSet<String>,
        blocked: std::collections::BTreeSet<String>,
    ) {
        self.plates.friends = friends;
        self.plates.blocked = blocked;
    }

    pub(crate) fn m11_window(&self, name: &str) -> Option<WindowId> {
        self.windows.m11_window(name)
    }

    /// The control resolved under a canonical M11 layout path (CSC-001).
    pub fn m11_control(&self, window: &str, path: &str) -> Option<cs_ui::NodeId> {
        self.windows.m11_control(window, path)
    }

    /// The control resolved under a canonical M12 layout path (WKC-001).
    pub(crate) fn m12_window(&self, name: &str) -> Option<cs_ui::windows::WindowId> {
        self.windows.m12_window(name)
    }

    /// Resolves a canonical control in an M13 registry layout.
    pub fn m13_control(&self, window: &str, path: &str) -> Option<cs_ui::NodeId> {
        self.windows.m13_control(window, path)
    }

    pub fn m12_control(&self, window: &str, path: &str) -> Option<cs_ui::NodeId> {
        self.windows.m12_control(window, path)
    }

    /// Finds a canonical skill or class-change control in the active layout.
    pub fn skill_control(
        &self,
        ui: &WindowManager,
        window: cs_profile::engine::skills_ui::Window,
        canonical: &str,
    ) -> Option<cs_ui::NodeId> {
        self.windows.skill_control(ui, window, canonical)
    }

    #[cfg(feature = "dev")]
    pub(crate) fn smoke_task_control(
        &self,
        ui: &WindowManager,
        profile: &Profile,
        role: &str,
    ) -> Option<[i32; 4]> {
        let id = self.windows.id(hud::WindowRole::TaskBar)?;
        self.task.visible_control(&ui.window(id)?.tree, profile, role)
    }

    /// Item-control bindings for the currently selected layout variants.
    pub fn item_windows(&self) -> &crate::items::Windows {
        &self.item_windows
    }

    pub fn item_core(&self) -> &crate::items::core::Core {
        &self.items.core
    }

    pub fn names_visible(&self) -> bool {
        self.names
    }

    pub(crate) fn sync_character(&self, character: &mut CharacterState) {
        character.summary.class = self.class;
        character.hp = self.hp.current;
        character.hp_max = self.hp.max;
        character.mp = self.mp.current;
        character.mp_max = self.mp.max;
        character.experience = self.experience.value;
        character.experience_next = self.experience.next;
    }

    pub(crate) fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    pub(crate) fn take_gameplay_effects(&mut self) -> Vec<EffectRequest> {
        let mut requests = Vec::new();
        self.events.retain(|event| {
            if let Event::Effect(request) = event
                && !matches!(request.motion, Motion::Float { .. })
            {
                requests.push(request.clone());
                return false;
            }
            true
        });
        requests
    }

    pub(crate) fn take_effects(&mut self) -> (Vec<EffectRequest>, BTreeSet<EntityId>) {
        let mut effects = Vec::new();
        self.events.retain(|event| {
            if let Event::Effect(request) = event {
                effects.push(request.clone());
                false
            } else {
                true
            }
        });
        (effects, self.combat.take_stopped())
    }

    pub(crate) fn enter(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        tables: &BTreeMap<String, Table>,
        name: &str,
        nation: u8,
        level: u16,
    ) -> Vec<WindowId> {
        self.confirmation = None;
        let ids = self.windows.create(ui, text.profile, u32::from(nation));
        self.windows.diagnose(ui, text.profile, tables, self.class);
        let show_map = self.placement.minimap_shown && self.has_map(tables.get("zones"));
        if let Some(id) = self
            .windows
            .id(WindowRole::Minimap)
            .filter(|_| self.windows.has_layout(ui, WindowRole::Minimap) && show_map)
        {
            ui.show_silently(id);
        }
        // HUD-150 (Q-1911): at world entry only, so later zone changes keep HUD-151's rule.
        if std::mem::take(&mut self.start_minimap) && self.has_map(tables.get("zones")) {
            self.show_minimap(ui, tables.get("zones"), true);
        }
        self.placement.reset_layout();
        self.buffs.layer_targets.clear();
        self.init_mail_icons(ui, text);
        self.place(ui, text);
        self.render_vitals(ui, text, [Some(Update::Immediate); 2]);
        self.render_experience(ui, text, Update::Immediate);
        self.render_identity(ui, text, name, level);
        self.chat.bind(ui, &self.windows, text);
        self.post_early_information(ui);
        ids
    }

    pub(crate) fn resize(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        roots: [Option<cs_ui::NodeId>; 4],
        tables: &BTreeMap<String, Table>,
        name: &str,
        level: u16,
    ) {
        self.placement.reset_layout();
        self.buffs.layer_targets.clear();
        self.place(ui, text);
        let [hp, task, ..] = self.roots(ui);
        if hp != roots[0] {
            self.init_mail_icons(ui, text);
            self.render_identity(ui, text, name, level);
            self.render_vitals(ui, text, [Some(Update::Immediate); 2]);
            self.render_experience_in(ui, text, Update::Immediate, [WindowRole::HpBar]);
        }
        if task != roots[1] {
            self.render_experience_in(ui, text, Update::Immediate, [WindowRole::TaskBar]);
        }
        self.windows.diagnose(ui, text.profile, tables, self.class);
        self.chat.bind(ui, &self.windows, text);
        self.post_early_information(ui);
    }

    pub(crate) fn roots(&self, ui: &WindowManager) -> [Option<cs_ui::NodeId>; 4] {
        [
            WindowRole::HpBar,
            WindowRole::TaskBar,
            WindowRole::Chat,
            WindowRole::InfoBox,
        ]
        .map(|role| self.windows.tree(ui, role).and_then(cs_ui::tree::UiTree::root))
    }

    fn init_mail_icons(&self, ui: &mut WindowManager, text: Text<'_>) {
        let role = WindowRole::HpBar;
        if let Some(tree) = self.windows.tree_mut(ui, role) {
            let lookup = windows::Lookup::new(text.profile, role, tree, None);
            for name in ["img_mail_normal", "img_mail_on"] {
                if let Some(icon) = lookup.find(tree, name) {
                    tree.set_hidden(icon, true);
                }
            }
            // HUD-025: the unread icon's tooltip, in its own colour.
            if let Some(node) = lookup
                .find(tree, "img_mail_on")
                .and_then(|icon| tree.node_mut(icon))
            {
                node.tooltip = HudString::MailTooltip
                    .id()
                    .parse()
                    .ok()
                    .map(cs_formats::layout::TextValue::Id);
                node.tooltip_colour = Some(self.settings.mail_tooltip_colour);
            }
        }
    }

    fn place(&mut self, ui: &mut WindowManager, text: Text<'_>) {
        self.task
            .place(ui, &self.windows, text, self.settings.taskbar_exp_overlap);
        // Windows created before the stretch were anchored to the bar's layout width. Those that sit on the bar take
        // their default place against the stretched bar (#84); a position the player saved is kept.
        if let Some(task_bar) = self.windows.id(WindowRole::TaskBar) {
            for role in [WindowRole::Hotkeys, WindowRole::Chat, WindowRole::InfoBox] {
                if let Some(id) = self.windows.id(role) {
                    ui.follow_anchor(id, task_bar);
                }
            }
            // LAY-040 (Q-2400): every window anchored to a control of the bar follows that control after HUD-031A's
            // rules moved it.
            for id in ui.anchored_to_controls_of(task_bar) {
                ui.follow_anchor(id, task_bar);
            }
        }
        self.place_windows(ui, text);
    }

    pub(crate) fn place_windows(&mut self, ui: &mut WindowManager, text: Text<'_>) {
        self.placement.update(ui, &self.windows, text, &self.settings);
        self.windows
            .place_notice_and_target(ui, hp_bar::scaled(ui, self.settings.top_notice_gap));
    }

    pub(crate) fn observe_minimap_party(&mut self, own: Option<u64>, message: &ServerMessage) {
        self.minimap.observe_party(own, message);
    }

    /// TST-051A item 4 (Q-2386, Q-2364, Q-2569): whether the own blow of an own cast's entry that prints no line of
    /// its own is taken on the arrival of its `SkillEffect` ([`Self::skill_blows_arrived`]) rather than at its landing
    /// ([`Self::skill_hit_feedback`]). An unprinted `miss` counts on the frame a hit's damage line would show on: with
    /// `hud.combat.damage_lines` = `target_hp` that is the `TargetHp` the server sends with the result (HUD-057), on
    /// its arrival, while the entries' own lines wait for the caster's hit event (SKC-054); with `attack_result` it is
    /// the entry's own line, at its landing.
    fn skill_blows_on_arrival(&self) -> bool {
        self.settings.combat_damage_lines == hud::DamageLines::TargetHp
    }

    /// TST-051A item 4 (Q-2386, Q-2569): on the arrival of an own cast's `SkillEffect` with `entries`, while the HUD
    /// traces the own blows, the blows of the entries that print no line of their own, when
    /// [`Self::skill_blows_on_arrival`]: a `miss` entry under `hud.combat.missed_skills` = false, an hp loss whose line
    /// is the `TargetHp`'s. The flags are [`Self::skill_hit_feedback`]'s (`damaging`, `periodic`, `projectile`). The
    /// entries themselves still land as SKC-054 says; their landing takes no second blow for them.
    pub(crate) fn skill_blows_arrived(
        &mut self,
        own: Option<EntityId>,
        entries: &[crate::session::messages::SkillHit],
        (damaging, periodic, projectile): (bool, bool, bool),
    ) {
        if !self.skill_blows_on_arrival() {
            return;
        }
        let Some(blows) = &mut self.own_blows else {
            return;
        };
        for hit in entries
            .iter()
            .filter(|hit| skill_hit_string(&self.settings, hit).is_none())
        {
            blows.push(
                OwnBlow::entry(hit, own, damaging, false)
                    .ticked(periodic)
                    .answering(projectile),
            );
        }
    }

    pub(crate) fn skill_hit_feedback(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        entities: &EntityStore,
        npcs: Option<&Table>,
        entries: &[crate::session::messages::SkillHit],
        (damaging, periodic, projectile, now): (bool, bool, bool, f64),
    ) {
        self.chat.set_time(now);
        let own = entities.own();
        let on_arrival = self.skill_blows_on_arrival();
        for hit in entries {
            let name = entities
                .get(hit.target)
                .map(|entity| text.entity_name(entity, npcs));
            let name = ("name", Value::Text(name.as_deref().unwrap_or_default()));
            let line = skill_hit_string(&self.settings, hit).map(|string| match string {
                HudString::Missed => (
                    HudString::Missed,
                    Line {
                        text: text.hud(HudString::Missed, &[name]),
                        colour: u32::MAX,
                    },
                ),
                _ => (
                    HudString::TargetDamaged,
                    Line {
                        text: text.hud(
                            HudString::TargetDamaged,
                            &[name, ("amount", Value::UInt(hit.hp.unsigned_abs().into()))],
                        ),
                        colour: self.settings.target_damaged_colour,
                    },
                ),
            });
            // TST-051A item 4 (Q-2569): an entry that prints no line had its blow taken on arrival, if the HUD takes
            // them there.
            if let Some(blows) = &mut self.own_blows
                && (line.is_some() || !on_arrival)
            {
                blows.push(
                    OwnBlow::entry(hit, own, damaging, line.is_some())
                        .ticked(periodic)
                        .answering(projectile),
                );
            }
            if let Some((string, line)) = line {
                self.trace_damage_line(string, hit.target);
                self.information_from(ui, string.id(), line);
            }
        }
    }

    pub(crate) fn observe(
        &mut self,
        ui: &mut WindowManager,
        frame: WorldTextContext<'_>,
        message: &ServerMessage,
        previous_level: Option<u16>,
        tables: &BTreeMap<String, Table>,
    ) {
        let WorldTextContext {
            text, now, entities, ..
        } = frame;
        self.chat.set_time(now);
        let npcs = tables.get(NPC_TEMPLATES);
        self.target_message(ui, text, message, entities, npcs);
        let combat = CombatFrame {
            entities,
            npcs,
            text,
            settings: &self.settings,
            previous_hp: self.hp.current,
            now,
        };
        let line = self.combat.observe(combat, message, &mut self.events);
        // TST-051A item 4 (Q-2386): an own strike's result, with whether it printed a line.
        if let Some(blows) = &mut self.own_blows
            && let Some(blow) = OwnBlow::strike(message, entities.own(), line.is_some())
        {
            blows.push(blow);
        }
        if let Some((string, line)) = line {
            if let ServerMessage::AttackResult { target, .. } = message {
                self.trace_damage_line(string, *target);
            }
            self.information_from(ui, string.id(), line);
        }
        let frame = WorldTextContext {
            zone: self.zone,
            ..frame
        };
        if let Some((route, line, balloon)) = self.chat.observe(
            ui,
            &self.windows,
            frame,
            message,
            tables,
            &self.plates,
            &mut self.random,
        ) {
            if let Some(id) = balloon {
                self.balloons.receive(frame, id, &line);
            }
            self.record_chat_line(ui, route, line);
        }
        match message {
            ServerMessage::NoticeLines { lines } => self.server_notice(ui, text, lines),
            ServerMessage::SelfStats {
                hp,
                hp_max,
                mp,
                mp_max,
                experience,
                hp_source,
                ..
            } => {
                self.stats(
                    ui,
                    text,
                    [Vital::new(*hp, *hp_max), Vital::new(*mp, *mp_max)],
                    hp_source
                        .and_then(|id| entities.get(id))
                        .filter(|source| source.kind == Kind::Player)
                        .map(|source| source.name.as_str()),
                );
                let (changed, line) = self
                    .experience
                    .update(*experience, text, self.settings.exp_colour);
                if let Some(line) = line {
                    self.information(ui, text, line);
                }
                if changed {
                    self.render_experience(
                        ui,
                        text,
                        Update::Smooth {
                            delay: self.settings.exp_delay,
                            rate: self.settings.exp_rate,
                        },
                    );
                }
            }
            ServerMessage::LevelChange { id, own, .. } => {
                let (Some(player), Some(previous)) = (entities.get(*id), previous_level) else {
                    return;
                };
                if player.level == previous {
                    return;
                }
                let up = player.level > previous;
                if Some(*id) == entities.own() {
                    let rows = LevelRows::new(text.profile, tables.get(LEVELS));
                    if let Some(line) = self.experience.level_change(
                        (previous, player.level),
                        *own,
                        rows,
                        text,
                        self.settings.exp_colour,
                    ) {
                        self.information(ui, text, line);
                    }
                    self.render_identity(ui, text, &player.name, player.level);
                    self.render_experience(ui, text, Update::Immediate);
                    self.events.push(Event::RefreshStatusAndSkills);
                    if up {
                        self.events.push(Event::HelperLevelUp);
                        self.task.blink(hud::level_up_blink(text.profile));
                        self.nation_effect("level_up", *id, player.nation);
                    }
                } else if up && player.kind == Kind::Player {
                    self.nation_effect("level_up", *id, player.nation);
                }
            }
            ServerMessage::ClassChanged { id, class } => {
                if Some(*id) == entities.own() && self.class != *class {
                    self.class = *class;
                    self.windows
                        .diagnose_skills(ui, text.profile, tables.get("skill_trees"), *class);
                }
                if let Some(request) = entities
                    .get(*id)
                    .and_then(|character| crate::skills::class_window::effect(text.profile, character))
                {
                    self.events.push(Event::Effect(request));
                }
            }
            ServerMessage::ExperienceBonus { id, times } => {
                if Some(*id) == entities.own() {
                    self.information(
                        ui,
                        text,
                        Line {
                            text: text.hud(HudString::ExpBonus, &[("times", Value::UInt((*times).into()))]),
                            colour: self.settings.exp_colour,
                        },
                    );
                }
                if entities.get(*id).is_some_and(|entity| entity.kind.is_character())
                    && let Some(row) = hud::exp_bonus_effects(text.profile)
                        .into_iter()
                        .find(|row| row.times == *times)
                {
                    let entity = EntityJoint {
                        entity: *id,
                        joint: -1,
                    };
                    self.events.push(Event::Effect(EffectRequest {
                        effect_id: row.effect,
                        source: Some(entity),
                        destination: Destination::Entity(entity),
                        motion: Motion::Unspecified,
                        tag: None,
                    }));
                }
            }
            // ISV-083 (Q-1615): the effect plays on the NPC (FXR-090, joint −1) only while it is in
            // view; an unknown or vanished NPC, or one seen while the zone is still loading
            // (entering or zone_loading), plays nothing.
            ServerMessage::ServiceEffect { npc, effect } => {
                if !entities.loading() && entities.get(*npc).is_some_and(subject_visible) {
                    let entity = EntityJoint {
                        entity: *npc,
                        joint: -1,
                    };
                    self.events.push(Event::Effect(EffectRequest {
                        effect_id: *effect,
                        source: Some(entity),
                        destination: Destination::Entity(entity),
                        motion: Motion::Unspecified,
                        tag: None,
                    }));
                }
            }
            ServerMessage::EventEffect { id, event } => self.event_effect(entities, *id, event),
            ServerMessage::MoneyBonus { id, times } => {
                use crate::m10::town::row_int;
                if Some(*id) == entities.own() {
                    let line = text.hud(
                        HudString::MoneyBonus,
                        &[("times", Value::UInt(u64::from(*times)))],
                    );
                    self.information(
                        ui,
                        text,
                        Line {
                            text: line,
                            colour: text
                                .profile
                                .int("hlp.money_bonus.colour")
                                .and_then(|colour| u32::try_from(colour).ok())
                                .unwrap_or(u32::MAX),
                        },
                    );
                }
                if entities.get(*id).is_some_and(|entity| entity.kind.is_character())
                    && let Some(effect_id) = text
                        .profile
                        .list("hlp.money_bonus.effects")
                        .unwrap_or_default()
                        .iter()
                        .find(|row| row_int(row, "times") == Some(i64::from(*times)))
                        .and_then(|row| row_int(row, "effect"))
                {
                    let entity = EntityJoint {
                        entity: *id,
                        joint: -1,
                    };
                    self.events.push(Event::Effect(EffectRequest {
                        effect_id: effect_id as u32,
                        source: Some(entity),
                        destination: Destination::Entity(entity),
                        motion: Motion::Unspecified,
                        tag: None,
                    }));
                }
            }
            ServerMessage::Respawn { zone, hp, mp, .. } => {
                if *zone != self.zone {
                    self.zone_change(ui, text, *zone, now, tables);
                }
                self.respawned(ui, entities.own_entity());
                self.hp.current = *hp;
                self.mp.current = *mp;
                self.render_vitals(ui, text, [Some(self.vital_update()); 2]);
            }
            ServerMessage::ZoneChange { zone, .. } => self.zone_change(ui, text, *zone, now, tables),
            ServerMessage::AttackResult {
                attacker,
                target,
                target_hp_pct,
                kind,
                ..
            } if Some(*target) == entities.own() => {
                self.death.last_killing_striker = (*target_hp_pct == 0
                    && matches!(kind, None | Some(crate::session::messages::AttackKind::Strike)))
                .then_some(*attacker);
                self.alerts.push((now, Alert::Attacked));
            }
            ServerMessage::Death { id, killer } if Some(*id) == entities.own() => {
                // HUD-170 (Q-2308): `Death` changes no HP; the bar keeps what the server last sent.
                self.died(ui, text, killer.and_then(|id| entities.get(id)), npcs, now);
            }
            _ => {}
        }
    }

    fn zone_change(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        zone: u16,
        now: f64,
        tables: &BTreeMap<String, Table>,
    ) {
        self.clear_world_text();
        if zone != self.zone {
            let keeps_world = tables
                .get(cs_profile::engine::zone::ZONES)
                .and_then(|zones| Some((zones.get(u32::from(self.zone))?, zones.get(u32::from(zone))?)))
                .is_some_and(|(old, new)| {
                    ["zone", "environment"].into_iter().all(|key| {
                        old.get(key)
                            .zip(new.get(key))
                            .is_some_and(|(old, new)| old == new)
                    })
                });
            self.zone = zone;
            self.task.clear_pending();
            self.chat.zone_change(ui, &self.windows, text, keeps_world);
            self.events.retain(|event| !matches!(event, Event::Effect(_)));
        }
        self.minimap.reset(text.profile, &self.settings, self.class);
        self.notices.schedule_arrival(zone, now, false);
    }

    fn clear_world_text(&mut self) {
        self.plates.clear();
        self.balloons.clear();
        self.combat.clear();
        self.events.retain(|event| {
            !matches!(event, Event::Effect(request)
            if matches!(request.motion, Motion::Float { .. }))
        });
    }

    pub(crate) fn damage_numbers(&mut self, enabled: bool) {
        self.combat.enabled(enabled, &mut self.events);
    }

    pub(crate) fn logout_cancelled(&mut self, ui: &mut WindowManager, text: Text<'_>) {
        let line = Line {
            text: text.hud(HudString::LogoutCancelled, &[]),
            colour: 0xffff0000,
        };
        self.chat.post_line(ChatRoute::Chat, line.clone());
        self.append_line(ui, LineRoute::Chat, line);
    }

    pub(crate) fn advance_world_labels(
        &mut self,
        entities: &EntityStore,
        tables: &BTreeMap<String, Table>,
        now: f64,
        party: &[u32],
    ) {
        self.plates.advance(entities, tables, party);
        self.combat.advance(&self.settings, entities, now);
    }

    pub(crate) fn own_plate_name(
        &self,
        marks: PlateMarks<'_>,
        tables: &BTreeMap<String, Table>,
        text: Text<'_>,
        zone: u16,
        gm_level: u8,
    ) -> Option<cs_render::hud::world_text::Line> {
        let own = marks.entities.own_entity()?;
        if !plates::eligible(own, self.settings.plate_dead_players) {
            return None;
        }
        let frame = plates::NameFrame {
            marks,
            tables,
            text,
            zone,
            gm_level,
            gm_threshold: self.settings.gm_level,
        };
        self.plates.name_line(frame, own, own)
    }

    pub(crate) fn world_labels(
        &self,
        ui: &WindowManager,
        context: WorldTextContext<'_>,
        tables: &BTreeMap<String, Table>,
        view: View,
        party: plates::PartyPlate<'_>,
        pose: &mut dyn FnMut(&Entity) -> Option<PlatePose>,
    ) -> (Vec<Label>, Vec<Label>) {
        let frame = PlateFrame {
            marks: PlateMarks {
                entities: context.entities,
                hostility: context.hostility,
                event_player: context.event_player,
                party: party.members,
            },
            tables,
            text: context.text,
            settings: &self.settings,
            view,
            zone: self.zone,
            gm_level: context.gm_level,
            names: self.names,
            trade_partner: self.items.trade.active_partner(&self.items.core),
            minimap: self.windows.visible(ui, WindowRole::Minimap),
            merchants: &self.items.merchants,
            now: context.now,
            recruit_sign: party.recruit_sign,
            symbol: context.symbol,
            pose,
        };
        (
            self.plates.labels(frame, &self.balloons),
            self.combat
                .labels(&self.settings, context.entities, context.now)
                .collect(),
        )
    }

    pub(crate) fn npc_spawned(
        &mut self,
        ui: &mut WindowManager,
        context: WorldTextContext<'_>,
        tables: &BTreeMap<String, Table>,
        id: EntityId,
    ) {
        if let Some((route, line)) = self.balloons.shout(context, tables, &mut self.chat, id) {
            self.record_chat_line(ui, route, line);
        }
    }

    pub(crate) fn update_shouts(
        &mut self,
        ui: &mut WindowManager,
        context: WorldTextContext<'_>,
        tables: &BTreeMap<String, Table>,
    ) {
        self.chat.set_time(context.now);
        for (route, line) in self.balloons.advance(context, tables, &mut self.chat) {
            self.record_chat_line(ui, route, line);
        }
    }

    pub(crate) fn quest_marker_effect(
        &mut self,
        event: &str,
        id: u32,
        nation: usize,
    ) -> Option<EffectRequest> {
        self.bindings.request(
            event,
            Destination::Entity(EntityJoint {
                entity: id,
                joint: -1,
            }),
            Some(nation),
            &mut self.effect_random,
        )
    }

    pub(crate) fn nation_effect(&mut self, event: &str, id: EntityId, nation: u8) {
        let index = usize::from(nation.saturating_sub(1));
        let endpoint = Destination::Entity(EntityJoint {
            entity: id,
            joint: -1,
        });
        let request = self
            .bindings
            .request(event, endpoint, Some(index), &mut self.effect_random);
        if let Some(request) = request.or_else(|| {
            self.bindings
                .request(event, endpoint, Some(0), &mut self.effect_random)
        }) {
            self.events.push(Event::Effect(request));
        }
    }

    /// FXR-098 (Q-1714, Q-1718): `EventEffect` plays a profile's own event on the entity, with the event's choice
    /// (the entity's nation − 1 for `nation`, the client generator for `random`) and joint, the entity as source
    /// and destination. The request starts as the engine events' do, so one at `highest` waits for the entity's
    /// pose. An entity not in view, a zone still loading (`entering`, `zone_loading`, as for ISV-083), or an
    /// engine event's name or an unbound one starts nothing.
    fn event_effect(&mut self, entities: &EntityStore, id: EntityId, event: &str) {
        if entities.loading() {
            tracing::debug!(id, event, "event effect while the zone loads; not started");
            return;
        }
        let Some(entity) = entities.get(id).filter(|entity| subject_visible(entity)) else {
            tracing::debug!(id, event, "event effect for an entity not in view; not started");
            return;
        };
        let index = usize::from(entity.nation.saturating_sub(1));
        match self
            .bindings
            .action_request(event, id, Some(index), &mut self.effect_random)
        {
            Some(request) => self.events.push(Event::Effect(request)),
            None => tracing::debug!(id, event, "event effect names no profile event; not started"),
        }
    }

    fn vital_update(&self) -> Update {
        Update::Smooth {
            delay: self.settings.vitals_delay,
            rate: self.settings.vitals_rate,
        }
    }

    fn stats(&mut self, ui: &mut WindowManager, text: Text<'_>, [hp, mp]: [Vital; 2], source: Option<&str>) {
        let lines = [
            hp.line(
                self.hp,
                VitalLine {
                    hp: true,
                    source,
                    mp_set: None,
                    settings: &self.settings,
                    text,
                },
            ),
            mp.line(
                self.mp,
                VitalLine {
                    hp: false,
                    source: None,
                    mp_set: self.mp_set.as_ref(),
                    settings: &self.settings,
                    text,
                },
            ),
        ];
        let update = self.vital_update();
        let changes = [
            (self.hp != hp).then_some(update),
            (self.mp != mp).then_some(update),
        ];
        self.hp = hp;
        self.mp = mp;
        self.render_vitals(ui, text, changes);
        for (string, line) in lines.into_iter().flatten() {
            self.information_from(ui, &string, line);
        }
    }

    /// Current client countdown for a timed local status instance.
    pub fn status_remaining(&self, instance: u32, now: f64) -> Option<f32> {
        self.buffs.remaining(instance, now)
    }

    /// Harmful status layers for the local player's vitals and party row.
    pub fn status_layers(&self) -> &[u8] {
        &self.buffs.layers
    }

    /// HUD-023 layer effects requested and not yet taken by the scene host, oldest first.
    #[doc(hidden)]
    pub fn pending_layer_effects(&self) -> &[u32] {
        &self.buffs.layer_effects
    }

    pub(crate) fn refresh_buff_layers(&mut self, ui: &mut WindowManager, profile: &Profile, now: f64) {
        let Some(tree) = self.windows.tree_mut(ui, WindowRole::HpBar) else {
            return;
        };
        let lookup = Lookup::new(profile, WindowRole::HpBar, tree, None);
        let value = bars::ratio(self.hp.current.into(), self.hp.max.into(), 100);
        let layers = hud::vitals_layers(profile);
        let nodes: Vec<_> = layers
            .iter()
            .map(|layer| lookup.find(tree, &layer.control))
            .map(|id| {
                id.filter(|&id| {
                    tree.node(id).is_some_and(|node| {
                        matches!(node.control, cs_ui::controls::ControlState::Progress(_))
                    })
                })
            })
            .collect();
        let active: Vec<_> = layers
            .iter()
            .zip(&nodes)
            .filter_map(|(layer, node)| node.filter(|_| self.buffs.layers.contains(&layer.layer)))
            .collect();
        let current = (!active.is_empty())
            .then(|| active.get(now as usize % active.len()).copied())
            .flatten();
        if let Some(base) = lookup.find(tree, "Progress_HP") {
            tree.set_hidden(base, current.is_some());
        }
        self.buffs.layer_targets.resize(layers.len(), None);
        for ((layer, node), target) in layers.iter().zip(nodes).zip(&mut self.buffs.layer_targets) {
            let Some(node) = node else { continue };
            tree.set_hidden(node, Some(node) != current);
            if *target != Some(value) {
                let update = if target.is_none() {
                    Update::Immediate
                } else {
                    Update::Smooth {
                        delay: layer.delay,
                        rate: layer.rate,
                    }
                };
                bars::update(tree, Some(node), 100, value, update);
                *target = Some(value);
            }
        }
    }

    pub(crate) fn refresh_vitals(&self, ui: &mut WindowManager, text: Text<'_>) {
        self.render_vitals(ui, text, [Some(Update::Immediate); 2]);
    }

    fn render_vitals(&self, ui: &mut WindowManager, text: Text<'_>, [hp, mp]: [Option<Update>; 2]) {
        let Some(tree) = self.windows.tree_mut(ui, WindowRole::HpBar) else {
            return;
        };
        let lookup = Lookup::new(text.profile, WindowRole::HpBar, tree, None);
        if let Some(update) = hp {
            self.hp.render(tree, &lookup, true, update, text);
        }
        if let Some(update) = mp {
            self.mp.render(tree, &lookup, false, update, text);
        }
    }

    fn render_experience(&self, ui: &mut WindowManager, text: Text<'_>, update: Update) {
        self.render_experience_in(ui, text, update, [WindowRole::TaskBar, WindowRole::HpBar]);
    }

    /// HUD-032 (Q-1961): every window in which the experience roles resolve shows the same values, moved the same way.
    fn render_experience_in(
        &self,
        ui: &mut WindowManager,
        text: Text<'_>,
        update: Update,
        roles: impl IntoIterator<Item = WindowRole>,
    ) {
        for role in roles {
            let Some(tree) = self.windows.tree_mut(ui, role) else {
                continue;
            };
            let variants: &[Option<&str>] = match role {
                WindowRole::TaskBar => self.task.lookup_variants(),
                _ => &[None],
            };
            for &variant in variants {
                let lookup = Lookup::new(text.profile, role, tree, variant);
                let tenth = role == WindowRole::HpBar;
                // HUD-031A (Q-2400): the task bar's experience controls are those `hud.taskbar.exp_bars` and
                // `exp_texts` name; the status bar keeps HUD-032's.
                if tenth {
                    self.experience.render(
                        tree,
                        &lookup,
                        text,
                        update,
                        tenth,
                        (["progress_exp"].as_slice(), ["str_exp"].as_slice()),
                    );
                } else {
                    let parts = &self.task.parts;
                    self.experience.render(
                        tree,
                        &lookup,
                        text,
                        update,
                        tenth,
                        (parts.exp_bars.as_slice(), parts.exp_texts.as_slice()),
                    );
                }
            }
        }
    }

    pub(crate) fn render_identity(&self, ui: &mut WindowManager, text: Text<'_>, name: &str, level: u16) {
        if let Some(tree) = self.windows.tree_mut(ui, WindowRole::HpBar) {
            let lookup = Lookup::new(text.profile, WindowRole::HpBar, tree, None);
            set_text(tree, lookup.find(tree, "text_id"), name.to_owned());
            set_text(tree, lookup.find(tree, "text_level"), level.to_string());
        }
    }

    pub(crate) fn coordinates(&self, position: [f32; 3]) -> [Value<'static>; 2] {
        hp_bar::coordinates(position, self.settings.coords_z_sign).map(Value::Int)
    }

    pub(crate) fn location(
        &self,
        ui: &mut WindowManager,
        text: Text<'_>,
        zones: Option<&Table>,
        position: [f32; 3],
    ) {
        let row = minimap::zone_row(zones, self.zone);
        self.minimap_location(ui, text, row.and_then(minimap::minimap_label), position);
        let Some(tree) = self.windows.tree_mut(ui, WindowRole::HpBar) else {
            return;
        };
        let lookup = Lookup::new(text.profile, WindowRole::HpBar, tree, None);
        let [x, z] = self.coordinates(position);
        set_text(
            tree,
            lookup.find(tree, "text_position"),
            text.hud(HudString::Coordinates, &[("x", x), ("z", z)]),
        );
        set_text(
            tree,
            lookup.find(tree, "text_zoneid"),
            row.and_then(minimap::zone_label)
                .map_or_else(String::new, |label| text.format(label, &[])),
        );
    }

    pub(crate) fn social_channel_line(&mut self, ui: &WindowManager, channel: &str, line: Line) {
        if let Some(route) = self.chat.social_line(channel, line.clone()) {
            self.record_chat_line(ui, route, line);
        }
    }

    pub(crate) fn observe_social_marks(&mut self, message: &ServerMessage) {
        self.plates.observe_social(message);
    }

    pub(crate) fn social_plate_mark(&self, entity: &Entity, own: &Entity, name: &str) -> bool {
        self.plates.social_mark(entity, own, name)
    }

    pub(crate) fn plate_colour_mark(
        &self,
        scene: PlateMarks<'_>,
        entity: &Entity,
        own: &Entity,
        name: &str,
    ) -> bool {
        self.plates.colour_mark(scene, entity, own, name)
    }

    /// GM-015 (Q-2266): show a `GmResult` in the chat window.
    pub(crate) fn gm_reply(&mut self, ui: &WindowManager, ok: bool, text: &str) {
        for line in self.chat.gm_reply(ok, text) {
            self.record_chat_line(ui, ChatRoute::Chat, line);
        }
    }

    pub(crate) fn war_chat(&mut self, ui: &WindowManager, line: Line) {
        self.record_chat_line(ui, ChatRoute::Chat, line.clone());
        self.chat.post_line(ChatRoute::Chat, line);
    }

    pub(crate) fn information(&mut self, ui: &mut WindowManager, _text: Text<'_>, line: Line) {
        self.information_line(ui, line, None);
    }

    /// TST-051A item 10 (Q-2540): notes, while the own blows are traced, that a line of `string` is printed for
    /// `target`, when it is a `hud.target.damaged` line.
    pub(crate) fn trace_damage_line(&mut self, string: HudString, target: EntityId) {
        if string == HudString::TargetDamaged
            && let Some(lines) = &mut self.damage_lines
        {
            lines.push(target);
        }
    }

    /// An information line made from string `string`, which puts it in its HUD-109 group (Q-2401).
    pub(crate) fn information_from(&mut self, ui: &mut WindowManager, string: &str, line: Line) {
        self.information_line(ui, line, Some(string));
    }

    fn information_line(&mut self, ui: &mut WindowManager, line: Line, string: Option<&str>) {
        // HUD-015 (Q-2491): the fallback to `chat` is for a profile without an `info_box`; a line that comes
        // before the box is built waits for it.
        let built = self.windows.has_layout(ui, WindowRole::InfoBox);
        if self.system_route == ChatRoute::Info && self.info_box && !built {
            self.queue_early(EarlyInfo::Information(line, string.map(str::to_owned)));
            return;
        }
        self.chat.information(self.info_box, line.clone(), string);
        self.append_line(ui, LineRoute::System, line);
    }

    /// HUD-015 (Q-2491): holds a line that came before `info_box` was built, keeping the last
    /// `hud.chat.scrollback` of them.
    fn queue_early(&mut self, entry: EarlyInfo) {
        if self.early_info.len() >= self.settings.chat_scrollback as usize {
            self.early_info.pop_front();
        }
        if self.settings.chat_scrollback > 0 {
            self.early_info.push_back(entry);
        }
    }

    /// HUD-015 (Q-2491): once `info_box` is built, the information lines that came before it, in order;
    /// HUD-130 (Q-2509): with them the `info` notices.
    fn post_early_information(&mut self, ui: &mut WindowManager) {
        if !self.windows.has_layout(ui, WindowRole::InfoBox) {
            return;
        }
        for entry in std::mem::take(&mut self.early_info) {
            match entry {
                EarlyInfo::Information(line, string) => self.information_line(ui, line, string.as_deref()),
                EarlyInfo::Notice {
                    channel,
                    from,
                    line,
                    shown,
                } => {
                    self.chat
                        .route_notice(channel, ChatRoute::Info, from, line.clone());
                    if shown {
                        self.append_line(ui, LineRoute::InfoWithChatFallback, line);
                    }
                }
            }
        }
    }

    pub(crate) fn fallback_social_whisper(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        delivery: chat::WhisperDelivery,
    ) {
        if delivery.failure {
            self.information(ui, text, delivery.line);
        } else {
            self.record_chat_line(ui, ChatRoute::Chat, delivery.line.clone());
            self.chat.fallback_whisper(delivery);
        }
    }

    fn record_chat_line(&mut self, ui: &WindowManager, route: ChatRoute, line: Line) {
        let route = match route {
            ChatRoute::Chat | ChatRoute::Whisper => LineRoute::Chat,
            ChatRoute::Info => LineRoute::Info,
            _ => return,
        };
        self.append_line(ui, route, line);
    }

    fn line_window(&self, ui: &WindowManager, route: LineRoute) -> Option<WindowRole> {
        let route = match route {
            LineRoute::System if self.system_route == ChatRoute::Info => LineRoute::InfoWithChatFallback,
            LineRoute::System if self.system_route == ChatRoute::Chat => LineRoute::Chat,
            route => route,
        };
        match route {
            LineRoute::Chat => Some(WindowRole::Chat),
            LineRoute::Info => Some(WindowRole::InfoBox),
            LineRoute::InfoWithChatFallback if self.windows.has_layout(ui, WindowRole::InfoBox) => {
                Some(WindowRole::InfoBox)
            }
            LineRoute::InfoWithChatFallback => Some(WindowRole::Chat),
            LineRoute::System => None,
        }
    }

    fn append_line(&mut self, ui: &WindowManager, route: LineRoute, line: Line) {
        if line.text.is_empty() || self.settings.chat_scrollback == 0 {
            return;
        }
        let window = self.line_window(ui, route);
        let matching = |route| self.line_window(ui, route) == window;
        let count = self
            .line_routes
            .iter()
            .copied()
            .filter(|&route| matching(route))
            .count();
        if count >= self.settings.chat_scrollback as usize
            && let Some(index) = self.line_routes.iter().copied().position(matching)
        {
            self.line_routes.remove(index);
            self.lines.remove(index);
        }
        self.line_routes.push_back(route);
        self.lines.push_back(line);
    }

    pub(crate) fn alerts(
        &mut self,
        platform: &mut dyn UiPlatform,
        frame: &mut UiFrame,
        enabled: bool,
        profile: &Profile,
        sounds: Option<&Table>,
    ) {
        let ids = hud::alerts_sounds(profile);
        for (now, alert) in std::mem::take(&mut self.alerts) {
            if !enabled || platform.window_focused() {
                continue;
            }
            let sound = match alert {
                Alert::Death => ids.death,
                Alert::Attacked
                    if self.last_attacked.is_some_and(|then| {
                        now - then + 0.000_001 < f64::from(self.settings.attacked_interval)
                    }) =>
                {
                    continue;
                }
                Alert::Attacked => {
                    self.last_attacked = Some(now);
                    ids.attacked
                }
            };
            platform.request_attention();
            if sound != 0
                && let Some(Column::Asset(asset)) = sounds
                    .and_then(|table| table.get(sound))
                    .and_then(|row| row.get("asset"))
            {
                frame.events.push(UiEvent::PlaySound { asset: asset.into() });
            }
        }
    }

    pub(crate) fn apply_preferences(&mut self, prefs: Preferences) {
        if self.saved_names.replace(prefs.names) != Some(prefs.names) {
            self.names = prefs.names;
        }
    }

    pub(crate) fn before_input(&self, ui: &mut WindowManager, text: Text<'_>, player: Player) {
        if let Some(tree) = self.windows.tree_mut(ui, WindowRole::TaskBar) {
            self.task.visibility(tree, text, player);
            self.task
                .show_blink(tree, text, &hud::level_up_blink(text.profile));
        }
    }

    /// The minimap's show path (HUD-150): shows it when `show` is set and the zone has a map (HUD-151), else hides it.
    /// The next [Self::place_windows] makes `hp_bar`'s location group follow (HUD-026).
    fn show_minimap(&self, ui: &mut WindowManager, zones: Option<&Table>, show: bool) {
        let show = show && self.has_map(zones);
        self.windows.show(ui, WindowRole::Minimap, show);
    }

    #[allow(clippy::too_many_arguments, reason = "one frame of routed world UI input")]
    pub(crate) fn after_input(
        &mut self,
        ui: &mut WindowManager,
        text: Text<'_>,
        frame: &UiFrame,
        actions: &[String],
        player: Player,
        zones: Option<&Table>,
        now: f64,
    ) -> Vec<TaskbarButton> {
        use WindowRole::{HpBar, Minimap, TaskBar, WorldMap};
        let click = |role, canonical| {
            self.windows.visible(ui, role)
                && self.windows.tree(ui, role).is_some_and(|tree| {
                    task_bar::clicked(
                        tree,
                        &Lookup::new(text.profile, role, tree, None),
                        frame,
                        canonical,
                    )
                })
        };
        let toggled = |action| actions.iter().any(|routed| routed == action);
        let map_shown = self.windows.visible(ui, Minimap);
        let minimize = click(Minimap, "btn_minimize");
        let maximize = click(HpBar, "btn_maximize");
        let world_map = click(Minimap, "btn_globalmap") || toggled("hud.world_map");
        if minimize || maximize || toggled("hud.minimap") {
            self.show_minimap(ui, zones, !minimize && (maximize || !map_shown));
        }
        self.minimap_input(ui, text, frame, now);
        if world_map {
            self.windows
                .show(ui, WorldMap, !self.windows.visible(ui, WorldMap));
        }
        if toggled("hud.names") {
            self.names = !self.names;
        }
        let task_bar = self.windows.visible(ui, TaskBar);
        if task_bar && let Some(tree) = self.windows.tree_mut(ui, TaskBar) {
            self.task.click(tree, text, frame, player, now);
        }
        // HUD-108A (Q-2405): the chat window's further buttons act as the bar's, at once.
        let pressed = self.chat.buttons_input(ui, &self.windows, text, frame, player);
        // HUD-031A: a state or control button acts on the bar before it is shown again.
        let mut ready = self.task.ready(now);
        ready.extend(pressed.into_iter().filter_map(|button| self.task.act(button)));
        if task_bar && let Some(tree) = self.windows.tree_mut(ui, TaskBar) {
            self.task.visibility(tree, text, player);
            self.task
                .show_blink(tree, text, &hud::level_up_blink(text.profile));
        }
        self.pause_ticker(ui, text.profile, now);
        ready
    }
}

/// Registry roles referenced by profile actions in addition to the HUD's fixed roles.
pub(crate) fn window_destinations(profile: &Profile) -> Vec<String> {
    use hud::{Action, ActionArgument};
    let destination = |action, arg| match (action, arg) {
        (Action::Window | Action::WindowOpen | Action::WindowKeep, Some(ActionArgument::Text(window))) => {
            Some(window)
        }
        (Action::ConfirmWindow, Some(ActionArgument::ConfirmWindow(arg))) => Some(arg.window),
        _ => None,
    };
    let mut windows: Vec<_> = hud::taskbar_buttons(profile)
        .into_iter()
        .filter_map(|row| destination(row.action, row.arg))
        .chain(
            hud::commands(profile)
                .into_iter()
                .filter_map(|row| destination(row.action, row.arg)),
        )
        .chain(
            cs_profile::engine::merchant_profile::preview_store_action(profile)
                .and_then(|row| destination(row.action, row.arg)),
        )
        .collect();
    if let Some(bindings) = &profile.front_data().bindings {
        windows.extend(
            bindings
                .iter()
                .filter_map(|binding| binding.action.strip_prefix("window:").map(str::to_owned)),
        );
    }
    windows
}

/// Colour of information lines: the `system` channel's (HUD-015, HUD-100), white without one.
pub(crate) fn system_line_colour(profile: &Profile) -> u32 {
    hud::chat_channels(profile)
        .into_iter()
        .find(|channel| channel.name == "system")
        .map_or(0xffffffff, |channel| channel.colour)
}

/// Apply a HUD-004 effect to a runtime text control.
pub(crate) fn set_text_effect(node: &mut cs_ui::tree::UiNode, effect: cs_profile::engine::hud::TextEffect) {
    if let (cs_formats::layout::NodeKind::Text(spec), cs_ui::controls::ControlState::Text(state)) =
        (&mut node.kind, &mut node.control)
    {
        spec.shadow = effect == cs_profile::engine::hud::TextEffect::Drop;
        state.effect_offsets = Some(effect.offsets());
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::{
        strings,
        table::{NoResolver, compile_with_schema},
    };
    use cs_profile::engine::{engine_tables, profile_schema};

    use super::*;

    /// ENG-100: the HUD's choices draw from the HUD stream (2⁶³ + 2) and its event effects' choices from FXR-004's
    /// client generator (stream 0), both seeded with the presentation seed.
    #[test]
    fn eng_100_hud_generators_use_their_streams() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let initial = CharState {
            id: 1,
            name: "Fixture".into(),
            race: 1,
            class: 1,
            nation: 1,
            level: 1,
            zone: 14,
            appearance: vec![],
            equipment: vec![],
            hp: 1,
            hp_max: 1,
            mp: 0,
            mp_max: 0,
            stats: vec![],
            experience: 0,
            experience_next: 1,
            flags: 0,
            social: None,
        };
        let mut hud = Hud::new(&profile, &initial, 14, 57);
        let mut choices = Pcg32::new(57, (1 << 63) + 2);
        let mut effects = Pcg32::new(57, 0);
        for _ in 0..3 {
            assert_eq!(hud.random.next(), choices.next(), "HUD choices");
            assert_eq!(hud.effect_random.next(), effects.next(), "event effect choices");
        }
    }

    #[test]
    fn hud_131_template_and_literal_fill_text_or_follow_on_their_own_line() {
        let schemas = engine_tables().unwrap();
        let profile = Profile::defaults(&profile_schema().unwrap(), &schemas);
        let strings = strings::parse_source(
            "en",
            "notice",
            b"'notice.order'='{nation} orders: {text}'\n'notice.plain'='Order from {nation}'",
        )
        .unwrap();
        let mut catalog = Catalog::new("en").unwrap();
        catalog
            .insert("strings/en/notice.csstr", strings::write(&strings).unwrap())
            .unwrap();
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let id = |value: &str| value.parse::<StringId>().unwrap();
        let args = ["Eastmarch".to_owned()];
        // The literal is inserted as is, never parsed: braces in it stay.
        assert_eq!(
            text.with_literal(&id("notice.order"), &args, "Hold {the} gate"),
            "Eastmarch orders: Hold {the} gate"
        );
        assert_eq!(
            text.with_literal(&id("notice.plain"), &args, "Hold the gate"),
            "Order from Eastmarch\nHold the gate"
        );
    }

    #[test]
    fn str_012_at_arguments_resolve_before_formatting() {
        let schemas = engine_tables().unwrap();
        let profile = Profile::defaults(&profile_schema().unwrap(), &schemas);
        let strings = strings::parse_source(
            "en",
            "notice",
            b"'notice.appointed'='{war}: {nation} appoints {name}'\n'notice.war'='Field Exercise'\n\
              'notice.east'='Eastmarch'\n'notice.order'='{nation} orders: {text}'",
        )
        .unwrap();
        let mut catalog = Catalog::new("en").unwrap();
        catalog
            .insert("strings/en/notice.csstr", strings::write(&strings).unwrap())
            .unwrap();
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let id = |value: &str| value.parse::<StringId>().unwrap();
        // A marked war and nation resolve; a player's name escaped as `@@` shows one `@`.
        let args = ["@notice.war", "@notice.east", "@@Flint"].map(str::to_owned);
        assert_eq!(
            text.positional(&id("notice.appointed"), &args),
            "Field Exercise: Eastmarch appoints @Flint"
        );
        // An unknown string ID shows without its `@`; plain values stay as sent.
        let args = ["@notice.absent", "West", "Reed"].map(str::to_owned);
        assert_eq!(
            text.positional(&id("notice.appointed"), &args),
            "notice.absent: West appoints Reed"
        );
        assert_eq!(
            text.with_literal(&id("notice.order"), &["@notice.east".to_owned()], "Hold"),
            "Eastmarch orders: Hold"
        );
    }

    // STR-010 with 32-messages `Args`: message arguments are text, and a profile string may type their slots.
    #[test]
    fn str_010_message_arguments_fill_typed_slots() {
        let schemas = engine_tables().unwrap();
        let profile = Profile::defaults(&profile_schema().unwrap(), &schemas);
        let strings = strings::parse_source(
            "en",
            "notice",
            b"'notice.left'='{count:int:grouped} left at {hh:int}:{mm:int}, {name}'",
        )
        .unwrap();
        let mut catalog = Catalog::new("en").unwrap();
        catalog
            .insert("strings/en/notice.csstr", strings::write(&strings).unwrap())
            .unwrap();
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let id = "notice.left".parse::<StringId>().unwrap();
        let args = ["12000", "9", "05", "Reed"].map(str::to_owned);
        assert_eq!(text.positional(&id, &args), "12,000 left at 9:05, Reed");
        assert_eq!(
            text.with_literal(&id, &args, "unused"),
            "12,000 left at 9:05, Reed\nunused"
        );
    }

    /// The guard for STR-010 slots: an absent number is `Blank`, which prints nothing in any slot, never empty
    /// text, which a typed slot (`{n:int}`) cannot use and shows as its raw placeholder (STR-013).
    #[test]
    fn str_010_absent_format_arguments_are_blank_not_empty_text() {
        fn scan(dir: &std::path::Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    scan(&path, found);
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    let source = std::fs::read_to_string(&path).unwrap();
                    for (line, text) in source.lines().enumerate() {
                        let flagged = ["Value", "Format", "Arg", "Argument", "FormatValue"]
                            .iter()
                            .any(|name| text.contains(&format!("{name}::Text(\"\")")));
                        if flagged && !text.contains("ActionArgument::Text") {
                            found.push(format!("{}:{}", path.display(), line + 1));
                        }
                    }
                }
            }
        }
        let mut found = Vec::new();
        scan(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert!(
            found.is_empty(),
            "use Value::Blank for absent arguments: {found:?}"
        );
    }

    #[test]
    fn msg_009a_empty_names_take_the_template_name_and_others_stay_literal() {
        let schemas = engine_tables().unwrap();
        let profile = Profile::defaults(&profile_schema().unwrap(), &schemas);
        let compiled = compile_with_schema(
            schemas.get(NPC_TEMPLATES).unwrap(),
            "tables/npc_templates.toml",
            b"[[row]]\nid=1\nname='npc.test.guard'",
            &NoResolver,
            &Default::default(),
        )
        .unwrap();
        let npcs = Table::from_bytes(&compiled.bytes).unwrap();
        let strings = strings::parse_source(
            "en",
            "npc",
            b"'npc.test.guard'='Practice Guard'\n'npc.test.guide'='Practice Guide'",
        )
        .unwrap();
        let mut catalog = Catalog::new("en").unwrap();
        catalog
            .insert("strings/en/npc.csstr", strings::write(&strings).unwrap())
            .unwrap();
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        for (name, expected) in [
            ("", "Practice Guard"),
            ("Sprig", "Sprig"),
            // The server never sends a string ID as a name; one that looks like it stays literal.
            ("npc.test.guard", "npc.test.guard"),
            ("npc.test.guide", "npc.test.guide"),
        ] {
            assert_eq!(text.template_named(name, 1, Some(&npcs)), expected);
        }
        assert_eq!(text.template_named("", 2, Some(&npcs)), "");
        assert_eq!(text.template_named("", 1, None), "");
    }

    /// SKC-054, HUD-090 (Q-2387): an own cast's `miss` entry prints `hud.combat.missed` while
    /// `hud.combat.missed_skills` is true (its default) and nothing when it is false; an entry that lost hp prints its
    /// damage line either way.
    #[test]
    fn skc_054_hud_090_q_2387_a_missed_entry_prints_its_line_only_with_missed_skills() {
        use crate::session::messages::{SkillHit, SkillHitResult};
        let entry = |result, hp| SkillHit {
            target: 7,
            result,
            hp,
            mp: 0,
            hp_pct: 50,
        };
        let miss = entry(SkillHitResult::Miss, 0);
        let damage = entry(SkillHitResult::Hit, -12);
        let mut settings = HudSettings::default();
        assert!(settings.combat_missed_skills, "the key's default is true");
        assert_eq!(skill_hit_string(&settings, &miss), Some(HudString::Missed));
        assert_eq!(
            skill_hit_string(&settings, &damage),
            Some(HudString::TargetDamaged)
        );
        settings.combat_missed_skills = false;
        assert_eq!(skill_hit_string(&settings, &miss), None);
        assert_eq!(
            skill_hit_string(&settings, &damage),
            Some(HudString::TargetDamaged)
        );
    }

    /// The own character (1) in the world beside a monster (7, "Wolf"), with skill 30 (impact effect 20) in the
    /// tables, the HUD up and `hud.target.damaged` = "{name} takes {amount} damage".
    fn ticking_front() -> crate::front::FrontRuntime {
        use std::sync::Arc;

        use cs_formats::table::{RowInput, TableBuilder};

        use crate::{
            front::{FrontOptions, FrontRuntime, roles::FrontContent, stub::StubConfig},
            session::messages::EntityKind,
            world::entities::WorldEntities,
        };

        let schemas = engine_tables().unwrap();
        let profile = Profile::defaults(&profile_schema().unwrap(), &schemas);
        let mut content = FrontContent::empty(profile.clone()).unwrap();
        let mut skills = TableBuilder::new(schemas.get("skills").unwrap());
        assert!(
            skills.push_row(
                RowInput::new(())
                    .with("id", 30u32)
                    .with("name", "skills.fixture")
                    .with("target_effect", 20u32)
            )
        );
        content.tables.insert(
            "skills".into(),
            Table::from_bytes(skills.finish(&NoResolver).unwrap().bytes()).unwrap(),
        );
        let source = strings::parse_source(
            "en",
            "hud",
            b"'hud.target.damaged'='{name} takes {amount} damage'",
        )
        .unwrap();
        let mut catalog = Catalog::new("en").unwrap();
        catalog
            .insert("strings/en/hud.csstr", strings::write(&source).unwrap())
            .unwrap();
        content.strings = Arc::new(catalog);
        let options = FrontOptions {
            language: "en".into(),
            ..FrontOptions::default()
        };
        let mut front = FrontRuntime::new(
            options,
            profile,
            Ok(content),
            Box::new(StubConfig::default().into_port(3, "|").unwrap()),
        )
        .unwrap();
        let character = CharState {
            id: 1,
            name: "Fixture".into(),
            race: 1,
            class: 1,
            nation: 1,
            level: 1,
            zone: 1,
            appearance: vec![],
            equipment: vec![],
            hp: 100,
            hp_max: 100,
            mp: 0,
            mp_max: 0,
            stats: vec![],
            experience: 0,
            experience_next: 1,
            flags: 0,
            social: None,
        };
        let mut world = WorldEntities::new(&front.content.profile, 1);
        for message in [
            ServerMessage::EnterWorld {
                zone: 1,
                position: [3.0, 0.0, 3.0],
                heading: 0.0,
                character: Box::new(character.clone()),
                tick: 0,
                tick_rate: 20,
                time_of_day: 12.0,
                entity: 1,
            },
            ServerMessage::ZoneEntered { zone: 1 },
            ServerMessage::EntitySpawn {
                id: 7,
                kind: EntityKind::Monster,
                template: 0,
                name: "Wolf".into(),
                position: [5.0, 0.0, 3.0],
                heading: 0.0,
                nation: 0,
                level: 3,
                hp_pct: 100,
                state: 0,
                appearance: Vec::new(),
                equipment: Vec::new(),
                zone_object: None,
                form: None,
                player: None,
                wear: None,
                social: None,
                standing: None,
                companion: None,
                reach_radius: None,
                arrival: None,
                npc_type: None,
            },
        ] {
            assert!(world.observe(&message, &front.content, 0.0), "{message:?}");
        }
        front.world_entities = Some(world);
        front.hud = Some(Box::new(Hud::new(&front.content.profile, &character, 1, 0)));
        front
    }

    /// The HUD's lines that are damage lines of the wolf.
    fn wolf_damage_lines(front: &crate::front::FrontRuntime) -> Vec<String> {
        front
            .hud
            .as_ref()
            .unwrap()
            .lines()
            .iter()
            .filter(|line| line.text.starts_with("Wolf takes "))
            .map(|line| line.text.clone())
            .collect()
    }

    /// An entry on the wolf losing `hp` (`hp` 0: the entry of a tick its immunity made 0, SKS-054).
    fn wolf_entry(hp: i32) -> crate::session::messages::SkillHit {
        crate::session::messages::SkillHit {
            target: 7,
            result: crate::session::messages::SkillHitResult::Hit,
            hp,
            mp: 0,
            hp_pct: 50,
        }
    }

    /// SKC-054, HUD-090 (SKS-054): every entry the HUD is handed prints its own damage line, also when it is an
    /// over-time tick of a cast whose first entry already printed one: the landing's hit and three ticks about 2 s
    /// apart give four `hud.target.damaged` lines, each with its own amount, one per message. A tick entry with hp 0
    /// (immune) prints none.
    #[test]
    fn skc_054_hud_090_each_over_time_tick_entry_prints_its_own_damage_line() {
        let mut front = ticking_front();
        let text = Text {
            profile: &front.content.profile,
            catalog: &front.content.strings,
            language: "en",
        };
        let store = &front.world_entities.as_ref().unwrap().store;
        let hud = front.hud.as_mut().unwrap();
        let mut seen = Vec::new();
        for (at, hp) in [(10.0, -20), (12.0, -6), (14.0, -7), (16.0, -8), (18.0, 0)] {
            hud.skill_hit_feedback(
                &mut front.ui.windows,
                text,
                store,
                None,
                &[wolf_entry(hp)],
                (true, false, false, at),
            );
            seen.push(
                hud.lines()
                    .iter()
                    .filter(|line| line.text.starts_with("Wolf takes "))
                    .count(),
            );
        }
        assert_eq!(
            seen,
            [1, 2, 3, 4, 4],
            "one line per message, none for the immune tick"
        );
        assert_eq!(
            wolf_damage_lines(&front),
            [
                "Wolf takes 20 damage",
                "Wolf takes 6 damage",
                "Wolf takes 7 damage",
                "Wolf takes 8 damage"
            ]
        );
    }

    /// TST-051A item 4 (Q-2386, Q-2569; SKC-054, HUD-057): while the HUD traces the own blows, the blow of an own
    /// cast's entry that prints no line of its own is taken on the arrival of its `SkillEffect` when the damage lines
    /// come from `TargetHp`, and its landing takes no second one; an entry that prints a line, and every entry when the
    /// damage lines come from the results, is taken at its landing, with its line. For a `miss` entry and an entry
    /// losing 12 hp: (damage lines, `missed_skills`) → the blows taken on arrival, then at the landing, as (missed,
    /// printed).
    #[test]
    fn tst_051a_q_2386_an_entry_that_prints_no_line_is_taken_on_arrival_under_target_hp_lines() {
        use cs_profile::engine::hud::DamageLines;

        use crate::session::messages::{SkillHit, SkillHitResult};

        /// The blows the HUD took since the last call, as (missed, printed), each on the wolf and meant to take hp.
        fn taken(hud: &mut Hud) -> Vec<(bool, bool)> {
            let blows = std::mem::take(hud.own_blows.as_mut().unwrap());
            assert!(blows.iter().all(|blow| blow.target == 7 && blow.damaging));
            blows.iter().map(|blow| (blow.missed, blow.printed)).collect()
        }

        let miss = SkillHit {
            result: SkillHitResult::Miss,
            ..wolf_entry(0)
        };
        let entries = [miss, wolf_entry(-12)];
        for (damage_lines, missed_skills, arrival, landing) in [
            (
                DamageLines::TargetHp,
                false,
                vec![(true, false), (false, false)],
                vec![],
            ),
            (
                DamageLines::TargetHp,
                true,
                vec![(false, false)],
                vec![(true, true)],
            ),
            (
                DamageLines::AttackResult,
                false,
                vec![],
                vec![(true, false), (false, true)],
            ),
        ] {
            let mut front = ticking_front();
            let text = Text {
                profile: &front.content.profile,
                catalog: &front.content.strings,
                language: "en",
            };
            let store = &front.world_entities.as_ref().unwrap().store;
            let hud = front.hud.as_mut().unwrap();
            hud.own_blows = Some(Vec::new());
            hud.settings.combat_damage_lines = damage_lines;
            hud.settings.combat_missed_skills = missed_skills;
            hud.skill_blows_arrived(Some(1), &entries, (true, false, false));
            assert_eq!(
                taken(hud),
                arrival,
                "{damage_lines:?}, {missed_skills}: on arrival"
            );
            hud.skill_hit_feedback(
                &mut front.ui.windows,
                text,
                store,
                None,
                &entries,
                (true, false, false, 1.0),
            );
            assert_eq!(
                taken(hud),
                landing,
                "{damage_lines:?}, {missed_skills}: at the landing"
            );
        }
    }

    /// SKC-054, HUD-090 (SKS-054): each `SkillEffect` of the own cast prints its damage lines, the over-time ticks the
    /// server sends later under the same cast and skill included. The cast fires and lands on the wolf, then three
    /// ticks arrive about 2 s apart: four `hud.target.damaged` lines, one per message, each with its own amount. A
    /// fifth tick whose entry is 0 (immune) prints none.
    #[test]
    fn skc_054_hud_090_every_skill_effect_of_a_landed_cast_prints_its_damage_line() {
        let mut front = ticking_front();
        let effect = |hp| ServerMessage::SkillEffect {
            cast: 40,
            skill: 30,
            caster: Some(1),
            point: None,
            blocked: false,
            projectile: None,
            entries: vec![wolf_entry(hp)],
        };
        front.time.now = 10.0;
        front.observe_skills(&ServerMessage::SkillFire {
            caster: 1,
            cast: 40,
            skill: 30,
            target: Some(7),
            point: None,
            item: None,
            landing: 0.0,
            seq: Some(3),
            cooldown: None,
        });
        let mut seen = Vec::new();
        for (at, hp) in [(10.0, -20), (12.0, -6), (14.0, -7), (16.0, -8), (18.0, 0)] {
            front.time.now = at;
            front.observe_skills(&effect(hp));
            // The frame's casts and landings, then the wait a landing may take for its caster's hit event.
            front.advance_skill_casts();
            front.advance_skill_landings();
            front.time.now = at + 1.5;
            front.advance_skill_landings();
            seen.push(wolf_damage_lines(&front).len());
        }
        assert_eq!(
            seen,
            [1, 2, 3, 4, 4],
            "one line per message, none for the immune tick"
        );
        assert_eq!(
            wolf_damage_lines(&front),
            [
                "Wolf takes 20 damage",
                "Wolf takes 6 damage",
                "Wolf takes 7 damage",
                "Wolf takes 8 damage"
            ]
        );
    }

    /// SKC-054 (Q-2450, Q-2451): a later `SkillEffect` of a landed cast (an over-time tick, SKS-054) changes the
    /// wolf's hp and prints its line, but plays no `target_effect` (nor its shake), starts no `hit` overlay and
    /// touches nothing of the cast's presentation: for the landing and three ticks, one stop of the cast's
    /// projectiles, one impact effect, one flinch, four hp changes and four lines.
    #[test]
    fn skc_054_q_2451_a_tick_of_a_landed_cast_plays_no_impact_flinch_or_second_stop() {
        use std::sync::Arc;

        use cs_formats::character::clips::{Clip, ClipTable};
        use cs_world::entities::anim::Model;

        use crate::skills::cast::CastVisual;

        let mut front = ticking_front();
        // The wolf's look has a `hit` clip, so a flinch shows as a new overlay.
        let clips = ClipTable::new(vec![Clip::new("idle", 0.0, 10.0), Clip::new("hit", 0.0, 10.0)]).unwrap();
        let model = Model {
            asset: Arc::from("synthetic wolf"),
            clips: Arc::new(clips),
            look: None,
            weapon: Arc::from("none"),
            upper: false,
            placeholder: false,
            turns: true,
            scale: 1.0,
            remove_on_death: false,
        };
        let world = front.world_entities.as_mut().unwrap();
        world.store.attach_model(7, model, None, false, 0.0);
        front.time.now = 10.0;
        front.observe_skills(&ServerMessage::SkillFire {
            caster: 1,
            cast: 40,
            skill: 30,
            target: Some(7),
            point: None,
            item: None,
            landing: 0.0,
            seq: Some(3),
            cooldown: None,
        });
        front.take_skill_visuals();
        let wolf = |front: &crate::front::FrontRuntime| {
            let wolf = front.world_entities.as_ref().unwrap().store.get(7).unwrap();
            (wolf.hp_pct, wolf.animation_overlay_serial())
        };
        assert_eq!(wolf(&front), (100, None), "no flinch before the landing");
        let mut visuals = Vec::new();
        let mut seen = Vec::new();
        for (at, hp, hp_pct) in [(10.0, -20, 80), (12.0, -6, 74), (14.0, -6, 68), (16.0, -6, 62)] {
            front.time.now = at;
            front.observe_skills(&ServerMessage::SkillEffect {
                cast: 40,
                skill: 30,
                caster: Some(1),
                point: None,
                blocked: false,
                projectile: None,
                entries: vec![crate::session::messages::SkillHit {
                    hp_pct,
                    ..wolf_entry(hp)
                }],
            });
            front.advance_skill_casts();
            front.advance_skill_landings();
            front.time.now = at + 1.5;
            front.advance_skill_landings();
            visuals.extend(front.take_skill_visuals());
            seen.push(wolf(&front));
        }
        let flinch = seen[0].1;
        assert!(flinch.is_some(), "the landing flinches the wolf");
        assert_eq!(
            seen,
            [(80, flinch), (74, flinch), (68, flinch), (62, flinch)],
            "each tick takes the hp; none flinches again"
        );
        let stops = visuals
            .iter()
            .filter(|visual| {
                matches!(
                    visual,
                    CastVisual::Stop {
                        flight_only: true,
                        ..
                    }
                )
            })
            .count();
        let impacts: Vec<_> = visuals
            .iter()
            .filter_map(|visual| match visual {
                CastVisual::Land { effect, .. } => Some(*effect),
                _ => None,
            })
            .collect();
        assert_eq!((stops, impacts), (1, vec![20]), "{visuals:?}");
        assert_eq!(wolf_damage_lines(&front).len(), 4);
    }
}

//! TST-056 (Q-2481): two players. Two real client runtimes, A and B, on one embedded server, in one zone and in view
//! of each other, play the features that take two players by pointer and key input alone, through each client's
//! whole input path; after each step the session checks both screens.
//!
//! Only the setting-up uses GM commands (places, items, money, a clan). Every step finds its control by its place
//! on the screen: the control's rectangle from the live layout (through the window's ID map, so another package
//! resolves its own IDs), then a press at its centre.

mod screen;
mod steps;

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use cs_engine::assets::Result;
use cs_profile::engine::hud::HudSettings;
use cs_render::GpuDevice;
use cs_server::content::ContentBundle;
use cs_storage::{CharId, CharacterState, Clock, GmLevel, NewCharacter, SqliteStorage, Storage, password};
use serde::Serialize;
use serde_json::Value as Json;

use super::{Content, Embedded, Live, RATE, create, motion, race_nation, warnings::Warnings};
use crate::session::messages::ClientMessage;

/// The seeded clan chief's account, which never logs in.
const CHIEF_ACCOUNT: &str = "Duo2";
/// How far in front of A the setup places B, in metres: inside every range the steps need (trade, stall browse,
/// a chat room's `rooms.enter_range`).
const APART: f32 = 3.0;
/// The longest a step waits for both screens to show what it expects.
const WAIT: Duration = Duration::from_secs(10);
/// The longest a step waits for a zone change, a logout or a fight to finish.
pub(super) const LONG_WAIT: Duration = Duration::from_secs(45);

/// One feature of TST-056's table, run as its own session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    PlayerMenu,
    Whisper,
    Trade,
    Stall,
    ChatRoom,
    ClanChat,
    /// Invite, refuse, accept, the bars, a leader change, a member leaving and a disband.
    Party,
    /// The party board and its dialog, which open by themselves when the party forms (NQP-066, NQP-074, #192).
    PartyBoard,
    /// A friend added from the friends page, with their online, party and offline marks, and removed.
    Friends,
    /// A letter with an item and coins, read and taken.
    Letters,
    /// A clan founded, an invite, a join, an appointment, a notice and a leave.
    Clan,
    /// A duel asked and accepted, a hit that counts in the arena, and the end.
    Duel,
}

/// What a release offers the steps: the items they trade and sell, and the clan the setup seeds. The synthetic
/// release's are [`TwoPlayerContent::synthetic`]; another release passes its own.
#[derive(Debug, Clone)]
pub struct TwoPlayerContent {
    /// An item that stacks above 5, given to A.
    pub stack_item: u32,
    /// An item of one, given to B.
    pub other_item: u32,
    /// The clan the setup creates before the server starts, with a chief of its own; A and B join it by GM command.
    pub clan: String,
}

impl TwoPlayerContent {
    #[must_use]
    pub fn synthetic() -> Self {
        Self {
            stack_item: cs_testdata::smoke::DUO_HERB,
            other_item: 2001,
            clan: cs_testdata::smoke::DUO_CLAN.to_owned(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct TwoPlayerReport {
    pub feature: Feature,
    pub steps: Vec<TwoPlayerStep>,
    /// Why the two clients could not be set up; then no step ran.
    pub setup_error: Option<String>,
    pub setup: Vec<String>,
    pub elapsed_seconds: f64,
}

#[derive(Debug, Serialize)]
pub struct TwoPlayerStep {
    pub name: &'static str,
    /// The issue the step checks the fix of: a step that fails names it.
    pub issue: Option<&'static str>,
    pub passed: bool,
    pub failure: Option<String>,
    pub measured: Json,
    pub frames: Vec<String>,
}

impl TwoPlayerReport {
    #[must_use]
    pub fn passed(&self) -> bool {
        self.setup_error.is_none() && !self.steps.is_empty() && self.steps.iter().all(|step| step.passed)
    }

    /// The first failure, naming the step and the issue it checks.
    #[must_use]
    pub fn failure(&self) -> Option<String> {
        if let Some(error) = &self.setup_error {
            return Some(format!("{:?}: setup failed: {error}", self.feature));
        }
        if self.steps.is_empty() {
            return Some(format!("{:?}: no step ran", self.feature));
        }
        self.steps.iter().find(|step| !step.passed).map(|step| {
            let waits = step.issue.map_or_else(String::new, |issue| format!(" ({issue})"));
            format!(
                "{:?} step {:?}{waits}: {}",
                self.feature,
                step.name,
                step.failure.as_deref().unwrap_or("failed")
            )
        })
    }
}

/// Runs `feature`'s steps with two fresh clients on a fresh embedded server, and writes `report.json` and the failing
/// steps' frames (`a-<step>.png`, `b-<step>.png`) to `dir`.
pub fn run_two_players(
    release: &Path,
    dir: &Path,
    gpu: &GpuDevice,
    content: &TwoPlayerContent,
    feature: Feature,
) -> Result<TwoPlayerReport> {
    fs::create_dir_all(dir)?;
    // TST-057 (Q-2627): a raw placeholder fails the step in which it was logged. Set before the server starts, so its
    // threads take the same dispatch, as the smoke run's do.
    let raw = Warnings::raw_placeholders();
    let dispatch = raw.run_dispatch();
    let _log = tracing::dispatcher::set_default(&dispatch);
    let start = Instant::now();
    let mut report = TwoPlayerReport {
        feature,
        steps: Vec::new(),
        setup_error: None,
        setup: Vec::new(),
        elapsed_seconds: 0.0,
    };
    let source = Content::open(release)?;
    let profile = source.profile()?;
    let race = *profile
        .front_data()
        .creation
        .race_ids()
        .first()
        .ok_or("the profile has no races")?;
    let tables = &profile.front_data().creation;
    let nation = race_nation(&profile, race).ok_or("the first race has no nation")?;
    let class = tables
        .default_class(race)
        .ok_or("the first race has no default class")?;
    let accounts: Vec<String> = [Side::A, Side::B].map(|side| side.account().0.to_owned()).into();
    let chief = Chief {
        clan: content.clan.clone(),
        nation: u8::try_from(nation)?,
        race: u16::try_from(race)?,
        class: u16::try_from(class)?,
    };
    let seed =
        move |storage: &SqliteStorage,
              bundle: &ContentBundle,
              world: u16,
              hash: &password::EncodedPasswordHash| { chief.seed(storage, bundle, world, hash) };
    let server = if feature == Feature::ClanChat {
        Embedded::start_smoke_seeded(&source, release, &accounts, &seed)?
    } else {
        Embedded::start_smoke(&source, release, &accounts)?
    };
    let pair = Pair::open(&source, &server, gpu, race, &mut report.setup);
    match pair {
        Ok(mut pair) => {
            let mut run = steps::Run::new(&mut pair, &mut report.steps, dir, &raw);
            let ran = steps::play(&mut run, &server, content, feature);
            if let Err(error) = ran {
                report.setup_error = Some(error);
            }
            report.setup.append(&mut pair.notes);
            drop(pair);
        }
        Err(error) => report.setup_error = Some(error),
    }
    server.shutdown()?;
    report.elapsed_seconds = start.elapsed().as_secs_f64();
    fs::write(dir.join("report.json"), serde_json::to_vec_pretty(&report)?)?;
    Ok(report)
}

/// The clan the clan-chat setup seeds before the server starts (the server loads clans at start, and GM commands
/// add members but create none): a chief of its own on the third account, who never logs in.
struct Chief {
    clan: String,
    nation: u8,
    race: u16,
    class: u16,
}

impl Chief {
    fn seed(
        &self,
        storage: &SqliteStorage,
        content: &ContentBundle,
        world: u16,
        hash: &password::EncodedPasswordHash,
    ) -> Result<()> {
        use cs_storage::{
            clans,
            world::{WorldRequest, WorldResponse},
        };
        let account = storage.create_account(CHIEF_ACCOUNT, hash)?;
        let character = storage.create_character(&NewCharacter {
            account_id: account.id,
            world,
            slot: 0,
            name: "Duochief".into(),
            nation: self.nation,
            race: self.race,
            class: self.class,
            appearance: Vec::new(),
            state: CharacterState {
                zone: 1,
                level: 1,
                ..Default::default()
            },
        })?;
        let now = cs_storage::SystemClock.now_unix_secs();
        let tier = content.profile.int("clans.create_tier").unwrap_or(1) as u8;
        let duty = content.profile.int("clans.chief_duty").unwrap_or(1) as u8;
        let mut record = clans::Clan::new(self.nation, self.clan.clone(), character.id, tier, 0, now);
        record.grade = cs_server::clans::seed_grade(content, &record, 1)?
            .ok_or_else(|| format!("clan tier {tier} has no clan_tiers row"))?;
        let chief = clans::Member {
            character: character.id,
            clan: 0,
            name: character.name.clone(),
            level: 1,
            class: self.class,
            duty,
            joined: now,
            donated: 0,
            last_online: now,
            note: String::new(),
        };
        let reply = storage.world_request(&WorldRequest::Clan(Box::new(clans::Request::Create {
            world,
            clan: record,
            chief,
            payment: None,
        })))?;
        if !matches!(reply, WorldResponse::Clan(clans::Response::Created(_))) {
            return Err(format!("clan {:?} setup refused: {reply:?}", self.clan).into());
        }
        Ok(())
    }
}

/// One of the two players.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    A,
    B,
}

impl Side {
    pub(super) const fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }

    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::A => "PlaytestA",
            Self::B => "PlaytestB",
        }
    }

    /// The account the side logs in with, and its index, which the creation step names its character by.
    const fn account(self) -> (&'static str, usize) {
        match self {
            Self::A => ("Duo0", 0),
            Self::B => ("Duo1", 1),
        }
    }

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
        }
    }
}

/// The two clients, in the world, in view of each other.
pub(super) struct Pair<'a> {
    pub a: Live<'a>,
    pub b: Live<'a>,
    pub notes: Vec<String>,
}

impl<'a> Pair<'a> {
    fn open(
        source: &std::sync::Arc<Content>,
        server: &'a Embedded,
        gpu: &GpuDevice,
        race: u32,
        notes: &mut Vec<String>,
    ) -> std::result::Result<Self, String> {
        // TST-042's creation step names the characters by their index: PlaytestA and PlaytestB.
        let mut enter = |side: Side| -> Result<Live<'a>> {
            let (account, index) = side.account();
            let mut live = Live::open_smoke(source.clone(), &server.endpoint, gpu)?;
            let created = create(&mut live, account, index, race, false)?;
            if !created.passed {
                notes.push(format!(
                    "{}: creation's heading checks did not pass ({}); TST-056 does not need them",
                    side.name(),
                    created.measured
                ));
            }
            motion::enter_world(&mut live)?;
            Ok(live)
        };
        let a = enter(Side::A).map_err(|error| format!("A could not enter the world: {error}"))?;
        let b = enter(Side::B).map_err(|error| format!("B could not enter the world: {error}"))?;
        let mut pair = Self {
            a,
            b,
            notes: Vec::new(),
        };
        for (side, live) in [(Side::A, &pair.a), (Side::B, &pair.b)] {
            let name = live
                .front
                .world_player()
                .map(|player| player.character.summary.name.clone());
            if name.as_deref() != Some(side.name()) {
                return Err(format!(
                    "{} entered the world as {name:?}, not {}",
                    side.label(),
                    side.name()
                ));
            }
        }
        pair.place(server)?;
        Ok(pair)
    }

    pub(super) fn live(&mut self, side: Side) -> &mut Live<'a> {
        match side {
            Side::A => &mut self.a,
            Side::B => &mut self.b,
        }
    }

    pub(super) fn get(&self, side: Side) -> &Live<'a> {
        match side {
            Side::A => &self.a,
            Side::B => &self.b,
        }
    }

    /// Setup: B stands [`APART`] m in front of A (GM `goto`), and each turns to face the other, until each client
    /// holds the other's loaded model.
    fn place(&mut self, server: &Embedded) -> std::result::Result<(), String> {
        let controls = self.a.front.world_controls().ok_or("A has no world controls")?;
        let (position, heading) = (controls.mover.position, controls.mover.heading);
        let zone = self.a.front.world_player().ok_or("A has no world player")?.zone;
        let [x, z] = [
            position.x + APART * heading.sin(),
            position.z + APART * heading.cos(),
        ];
        let z_sign = f32::from(HudSettings::from_profile(&self.b.front.content.profile).coords_z_sign);
        let command = format!("goto {zone} {x} {}", z * z_sign);
        let reply = gm(&mut self.b, server, GmLevel::GameMaster, &command)?;
        self.notes.push(format!("B: {command}: {reply}"));
        self.wait("each client to show the other after B's goto", |a, b| {
            screen::other(&a.front, Side::B).is_some() && screen::other(&b.front, Side::A).is_some()
        })?;
        for side in [Side::A, Side::B] {
            let other = screen::other(&self.get(side).front, side.other())
                .and_then(|id| self.get(side).front.world_entities()?.get(id))
                .map(|entity| entity.motion.displayed.position)
                .ok_or_else(|| format!("{} lost {} after the goto", side.label(), side.other().label()))?;
            self.live(side)
                .front
                .world_controls
                .as_mut()
                .ok_or("no world controls")?
                .face(other);
        }
        self.in_view("each client to hold the other's loaded model", WAIT)
    }

    /// Waits at most `limit` until each client holds the other's loaded model, then lets a turn or a placement settle
    /// for a second before the steps press anything.
    pub(super) fn in_view(&mut self, label: &str, limit: Duration) -> std::result::Result<(), String> {
        self.wait_for(label, limit, |a, b| {
            [(&*a, Side::B), (&*b, Side::A)].into_iter().all(|(live, other)| {
                screen::other(&live.front, other)
                    .is_some_and(|id| live.renderer.scene.entity_clips(id).is_some())
            })
        })?;
        for _ in 0..(RATE as usize) {
            self.frame().map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// One frame on both clients, paced at the session's rate.
    pub(super) fn frame(&mut self) -> Result<()> {
        let next = Instant::now() + Duration::from_secs_f64(1.0 / RATE);
        self.a.step()?;
        self.b.step()?;
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        Ok(())
    }

    /// Steps both clients until `ready` holds, at most [`WAIT`]; the error names `label` and what each screen shows.
    pub(super) fn wait(
        &mut self,
        label: &str,
        ready: impl FnMut(&mut Live<'a>, &mut Live<'a>) -> bool,
    ) -> std::result::Result<(), String> {
        self.wait_for(label, WAIT, ready)
    }

    /// [`Pair::wait`] for at most `limit`.
    pub(super) fn wait_for(
        &mut self,
        label: &str,
        limit: Duration,
        mut ready: impl FnMut(&mut Live<'a>, &mut Live<'a>) -> bool,
    ) -> std::result::Result<(), String> {
        let deadline = Instant::now() + limit;
        loop {
            if ready(&mut self.a, &mut self.b) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "{label} (waited {} s); A shows {}; B shows {}",
                    limit.as_secs(),
                    screen::summary(&self.a.front),
                    screen::summary(&self.b.front)
                ));
            }
            self.frame().map_err(|error| format!("{label}: {error}"))?;
        }
    }

    /// Steps both clients for `seconds`, so a step's effect can show and settle.
    pub(super) fn settle(&mut self, seconds: f64) -> std::result::Result<(), String> {
        for _ in 0..((seconds * RATE) as usize).max(1) {
            self.frame().map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

/// A setup GM command from `live`'s character, which holds `level` for the command alone; the server's answer.
pub(super) fn gm(
    live: &mut Live<'_>,
    server: &Embedded,
    level: GmLevel,
    command: &str,
) -> std::result::Result<String, String> {
    let player = live
        .front
        .world_player()
        .ok_or("no world character for the setup")?;
    let (zone, character) = (player.zone, CharId(player.character.summary.id));
    if !server.set_character_gm_level(zone, character, level) {
        return Err(format!("{command}: could not grant the GM level"));
    }
    let result = (|| -> Result<(bool, String)> {
        live.front.send_world(ClientMessage::GmCommand {
            line: command.to_owned(),
        })?;
        live.link.borrow_mut().gm_result()
    })();
    let restored = server.set_character_gm_level(zone, character, GmLevel::Player);
    let (ok, reply) = result.map_err(|error| format!("{command}: {error}"))?;
    if !restored {
        return Err(format!("{command}: could not restore the player level"));
    }
    live.step().map_err(|error| error.to_string())?;
    if ok {
        Ok(reply)
    } else {
        Err(format!("{command}: refused: {reply}"))
    }
}

/// The step's frames of both screens, saved into `dir` for a failed step.
pub(super) fn save_frames(pair: &mut Pair<'_>, dir: &Path, step: usize) -> Vec<String> {
    let mut saved = Vec::new();
    for side in [Side::A, Side::B] {
        let name = format!("{}-step-{}.png", side.label().to_ascii_lowercase(), step + 1);
        match pair.live(side).save_frame(&dir.join(&name)) {
            Ok(()) => saved.push(name),
            Err(error) => saved.push(format!("{name}: {error}")),
        }
    }
    saved
}

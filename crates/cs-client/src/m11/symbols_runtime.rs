//! CSC-080 to CSC-084: symbol discovery, display and registration.

#[path = "symbols_cache.rs"]
mod cache;
#[path = "symbols_jobs.rs"]
mod jobs;
#[path = "symbols_preview.rs"]
pub(crate) mod preview;
#[path = "symbols_store.rs"]
mod store;

/// Tests of the replay's symbol source files (REF-030, Q-2157) read them as a registration source read does.
#[cfg(all(test, feature = "dev"))]
pub(crate) use cache::Pixels as SourcePixels;

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
};

use cs_formats::layout::Rect;
use cs_profile::engine::front::MessageStyle;
use cs_ui::{BoxAnswer, UiEvent, UiFrame};

use crate::{
    front::{FrontRuntime, Screen},
    m11::{
        clan,
        symbols::{self, Source},
    },
    session::{
        m11::ClientMessage as Request,
        messages::ServerMessage as Reply,
        social::{SocialAction, SocialCode},
    },
};

use cache::Pixels;
use store::Store;

pub(super) const CONFIRM: &str = "clans.symbol.confirm";
pub(crate) const PREVIEW_TEXTURE: &str = "@symbol-preview";
pub(crate) const CHARACTER_TEXTURE: &str = "@symbol-preview-character";
const SOURCE: &str = "symbol_source";
const PREVIEW: &str = "symbol_preview";
const CHARACTER: &str = "symbol_preview_char";

#[derive(Debug, Default)]
pub(super) struct State {
    directories: Option<[PathBuf; 2]>,
    size: [u8; 2],
    distribution: RefCell<Store>,
    registration: Registration,
    pub cost: Option<u64>,
    serial: u64,
}

#[derive(Debug, Default)]
enum Registration {
    #[default]
    Idle,
    /// A source file is being read by a job (ENG-041); its answer shows the preview or the error.
    Reading {
        ticket: u64,
        labels: Vec<String>,
    },
    Preview(Pixels),
    Confirm(Pixels),
    Checking {
        clan: Option<u32>,
        pixels: Pixels,
    },
    Uploading {
        clan: u32,
        pixels: Pixels,
    },
}

impl Registration {
    fn reserved(&self) -> Option<u32> {
        match self {
            Self::Checking { clan, .. } => *clan,
            Self::Uploading { clan, .. } => Some(*clan),
            _ => None,
        }
    }

    fn pixels(&self) -> Option<&Pixels> {
        match self {
            Self::Preview(pixels) | Self::Confirm(pixels) => Some(pixels),
            _ => None,
        }
    }
}

impl FrontRuntime {
    /// Supply the PLAT-031 realm roots. Headless sessions can use temporary roots. The symbol files are read and
    /// written by jobs on the pool the settings store runs on (ENG-041, ENG-042); a host without one gives them a
    /// one-worker pool of their own.
    pub fn install_symbol_directories(&mut self, settings: &Path, cache: &Path) {
        self.symbol_folders(settings, cache);
        let tasks = self.settings_store().task_sender();
        if let Some(jobs) = self.clan.symbols.distribution.get_mut().jobs_mut() {
            jobs.attach(tasks);
        }
    }

    /// Tests that drive frames: waits until the symbol file jobs queued so far have run, so that the next frame applies
    /// their answers. The client never calls it: a frame does not wait for the jobs (ENG-041).
    #[doc(hidden)]
    pub fn wait_symbol_jobs(&self) {
        if let Some(jobs) = self.clan.symbols.distribution.borrow().jobs() {
            jobs.wait();
        }
    }

    /// The folders, with the jobs that use them waiting for a pool.
    fn symbol_folders(&mut self, settings: &Path, cache: &Path) {
        let state = &mut self.clan.symbols;
        state.directories = Some([settings.join("symbols"), cache.to_owned()]);
        state.distribution.get_mut().install_jobs(jobs::Jobs::new());
    }

    pub(super) fn reset_symbols(&mut self, world: Option<u16>) {
        let state = &mut self.clan.symbols;
        state.distribution.get_mut().reset();
        state.size = self
            .content
            .profile
            .list("clans.symbol.size")
            .and_then(|size| {
                let [width, height] = size else { return None };
                let read = |value: &cs_profile::ProfileValue| match value {
                    cs_profile::ProfileValue::Int(size) => u8::try_from(*size).ok(),
                    _ => None,
                };
                Some([read(width)?, read(height)?])
            })
            .unwrap_or([32, 32]);
        if let Some(([_, cache], world)) = state.directories.as_ref().zip(world) {
            let max = clan::number(&self.content.profile, "clans.symbol.cache_max", 2048) as usize;
            state.distribution.get_mut().set_cache(cache, world, max);
        }
        state.registration = Registration::Idle;
        state.cost = None;
    }

    pub(crate) fn advertise_symbol(&mut self, clan: u32, version: u16, live: bool) {
        let state = &mut self.clan.symbols;
        state
            .distribution
            .get_mut()
            .advertise(clan, version, live, state.size);
    }

    pub(super) fn observe_symbols(&mut self, message: &Reply) {
        match message {
            Reply::EnterWorld { character, .. } => {
                if let Some(clan) = character.social.as_ref().and_then(|tag| tag.clan.as_ref()) {
                    self.advertise_symbol(clan.id, clan.symbol, true);
                }
            }
            Reply::EntitySpawn {
                social: Some(social), ..
            }
            | Reply::EntitySocial { social, .. } => {
                if let Some(clan) = &social.clan {
                    self.advertise_symbol(clan.id, clan.symbol, true);
                }
            }
            Reply::ClanInfo { clan: Some(clan), .. } => self.advertise_symbol(clan.id, clan.symbol, true),
            Reply::AllianceList { clans, .. } => {
                for clan in clans {
                    self.advertise_symbol(clan.clan, clan.symbol, false);
                }
            }
            Reply::ClanSymbol {
                clan,
                version,
                width,
                height,
                pixels,
            } => {
                let size = [*width, *height];
                let state = &mut self.clan.symbols;
                if *version == 0
                    || (size == state.size && pixels.len() == usize::from(*width) * usize::from(*height) * 4)
                {
                    state.distribution.get_mut().receive(
                        *clan,
                        *version,
                        Pixels {
                            size,
                            rgba: pixels.clone(),
                        },
                        self.time.now,
                    );
                    self.clan_refresh_symbol_views();
                }
            }
            Reply::SymbolAllowed { code, cost, .. } => self.symbol_allowed(*code, *cost),
            Reply::SocialResult {
                action: SocialAction::SymbolUpload,
                code,
                ..
            } => {
                self.symbol_uploaded(*code);
            }
            _ => {}
        }
    }

    pub(super) fn advance_symbols(&mut self) {
        let now = self.time.now;
        // ENG-041: the answers of the symbol file jobs that came back since the last frame.
        for (ticket, pixels) in self.clan.symbols.distribution.get_mut().finish(now) {
            self.symbol_read(ticket, pixels);
        }
        // A preview ends when its windows close; a pending confirmation (both windows hidden, Q-2168) ends with its box.
        let ended = match &self.clan.symbols.registration {
            Registration::Preview(_) => !self.clan_visible(PREVIEW) && !self.clan_visible(CHARACTER),
            Registration::Confirm(_) => !self.boxes.iter().any(|posted| posted.role == CONFIRM),
            _ => false,
        };
        if ended
            || (matches!(
                self.clan.symbols.registration,
                Registration::Preview(_) | Registration::Confirm(_) | Registration::Reading { .. }
            ) && self.screen != Screen::World)
        {
            self.clan.symbols.registration = Registration::Idle;
        }
        let state = &mut self.clan.symbols;
        let linger = self.controls.settings.linger_seconds;
        let store = state.distribution.get_mut();
        store.expire(now, linger);
        if self.screen != Screen::World {
            return;
        }
        let gate = self
            .content
            .profile
            .float("social.gates.symbol_request")
            .unwrap_or(1.0)
            .max(1.0);
        if store.last_send.is_some_and(|sent| now < sent + gate) {
            return;
        }
        let batch = store.batch(now, state.registration.reserved());
        if !batch.is_empty() && self.clan_send(Request::SymbolRequest { clans: batch.clone() }) {
            self.clan.symbols.distribution.get_mut().sent(&batch, now);
        }
    }

    pub(crate) fn symbol_texture(&self, clan: u32, version: u16) -> Option<String> {
        let state = &self.clan.symbols;
        state
            .distribution
            .borrow_mut()
            .texture(clan, version, state.size, self.time.now)
    }

    pub(crate) fn symbol_cleared(&self, clan: u32) -> bool {
        self.clan.symbols.distribution.borrow().cleared(clan)
    }

    pub(crate) fn plate_symbol(&self, clan: u32, version: u16) -> Option<String> {
        if self.symbol_cleared(clan) {
            return None;
        }
        self.symbol_texture(clan, version).or_else(|| {
            self.content
                .profile
                .str("clans.symbol.placeholder")
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
        })
    }

    /// Visit the current draw resources. Loaded symbols share one resource key across the HUD and world.
    pub(crate) fn symbol_pixels(&self, mut visit: impl FnMut(&str, u64, [u8; 2], &[u8], bool)) {
        let state = &self.clan.symbols;
        for (id, generation, pixels, used) in state.distribution.borrow().resident() {
            visit(id, generation, pixels.size, &pixels.rgba, used);
        }
        if let Some(pixels) = state.registration.pixels() {
            visit(PREVIEW_TEXTURE, state.serial, pixels.size, &pixels.rgba, true);
        }
    }

    pub(crate) fn open_symbol_registration(&mut self) {
        if self.screen != Screen::World
            || matches!(
                self.clan.symbols.registration,
                Registration::Checking { .. } | Registration::Uploading { .. }
            )
        {
            return;
        }
        // Q-2586 (CSC-083): registration starts with `social:symbol`, so the source folder is made here (by a job,
        // ENG-041) and a player finds it before any file is there.
        let state = &self.clan.symbols;
        if let Some([folder, _]) = &state.directories {
            state.distribution.borrow().make_folder(folder.clone());
        }
        self.close_box(CONFIRM);
        for name in [SOURCE, PREVIEW, CHARACTER] {
            self.clan_hide(name);
        }
        self.clan.symbols.registration = Registration::Idle;
        let sources = symbols::sources(&self.content.profile);
        let Some(first) = sources.first() else { return };
        if sources.len() == 1 || self.clan_window(SOURCE).is_none() {
            self.load_symbol(first);
            return;
        }
        let nation = self.world_player().map(|p| u32::from(p.character.summary.nation));
        let images: Vec<_> = symbols::nation_images(&self.content.profile)
            .map(|(id, control)| (control.to_owned(), Some(id) == nation))
            .collect();
        for (control, show) in images {
            self.clan_control_show(SOURCE, &control, show);
        }
        self.clan_show(SOURCE, true);
    }

    /// Queues the source file's lookup, read and decode as a job (ENG-041); the job matches the name without regard
    /// to case, an exact match first (Q-2586); [`Self::symbol_read`] shows its answer.
    fn load_symbol(&mut self, source: &Source) {
        let file = Path::new(&source.file);
        let folder = self.clan.symbols.directories.as_ref().and_then(|[folder, _]| {
            (file.file_name()? == file.as_os_str() && !source.file.contains(['/', '\\', ':']))
                .then(|| folder.clone())
        });
        let normalise = self.content.profile.str("clans.symbol.pixel_format") == Some("a1r5g5b5");
        let state = &mut self.clan.symbols;
        let size = state.size;
        let Some(ticket) = folder.and_then(|folder| {
            state
                .distribution
                .get_mut()
                .read(folder, source.file.clone(), size, normalise)
        }) else {
            self.symbol_invalid();
            return;
        };
        state.registration = Registration::Reading {
            ticket,
            labels: source.labels.clone(),
        };
    }

    /// A source file's answer: the normalised image in `symbol_preview`, or `name_invalid` (CSC-083). An answer to a
    /// read that was cancelled or replaced is dropped.
    fn symbol_read(&mut self, ticket: u64, pixels: Option<Pixels>) {
        let registration = &mut self.clan.symbols.registration;
        if !matches!(registration, Registration::Reading { ticket: reading, .. } if *reading == ticket) {
            return;
        }
        let Registration::Reading { labels, .. } = std::mem::take(registration) else {
            return;
        };
        let Some(pixels) = pixels else {
            self.symbol_invalid();
            return;
        };
        if self.clan_node(PREVIEW, "area_crest").is_none() || !self.clan_show(PREVIEW, true) {
            return;
        }
        self.clan_hide(SOURCE);
        self.clan.symbols.serial = self.clan.symbols.serial.wrapping_add(1);
        self.clan.symbols.registration = Registration::Preview(pixels);
        for label in symbols::sources(&self.content.profile)
            .into_iter()
            .flat_map(|row| row.labels)
        {
            self.clan_control_show(PREVIEW, &label, labels.contains(&label));
        }
    }

    fn symbol_invalid(&mut self) {
        self.clan_result(
            SocialAction::SymbolUpload,
            SocialCode::NameInvalid,
            None,
            None,
            None,
        );
    }

    pub(crate) fn symbol_input(&mut self, frame: &UiFrame) {
        if self.screen != Screen::World {
            return;
        }
        if self
            .input
            .frame
            .actions
            .iter()
            .any(|action| action == "social:symbol")
        {
            self.open_symbol_registration();
        }
        for node in frame.events.iter().filter_map(|event| match event {
            UiEvent::Click { node } => Some(*node),
            _ => None,
        }) {
            if self.clan_hit(SOURCE, "btn_cancel", node) {
                self.clan_hide(SOURCE);
                if matches!(self.clan.symbols.registration, Registration::Reading { .. }) {
                    self.clan.symbols.registration = Registration::Idle;
                }
            } else if self.clan_hit(PREVIEW, "btn_cancel", node)
                || self.clan_hit(CHARACTER, "btn_cancel", node)
            {
                self.clan_hide(PREVIEW);
                self.clan_hide(CHARACTER);
                self.clan.symbols.registration = Registration::Idle;
            } else if self.clan_visible(SOURCE)
                && let Some(source) = symbols::sources(&self.content.profile)
                    .into_iter()
                    .find(|source| self.clan_hit(SOURCE, &source.button, node))
            {
                self.load_symbol(&source);
            } else if self.clan_hit(PREVIEW, "btn_ok", node) {
                if self.clan_node(CHARACTER, "area_chr").is_some()
                    && matches!(self.clan.symbols.registration, Registration::Preview(_))
                    && self.clan_show(CHARACTER, true)
                {
                    self.clan_hide(PREVIEW);
                }
            } else if self.clan_hit(CHARACTER, "btn_ok", node)
                && matches!(self.clan.symbols.registration, Registration::Preview(_))
                && self.clan_box_string(CONFIRM, CONFIRM, &[], MessageStyle::YesNo)
                && let Registration::Preview(pixels) = std::mem::take(&mut self.clan.symbols.registration)
            {
                // Q-2168: the window hides as its box is posted.
                self.clan_hide(CHARACTER);
                self.clan.symbols.registration = Registration::Confirm(pixels);
            }
        }
    }

    pub(super) fn symbol_confirm(&mut self, answer: BoxAnswer) {
        // Q-2168: the windows are already hidden; no (or a refused send) ends the registration, nothing reopens.
        if let Registration::Confirm(pixels) = std::mem::take(&mut self.clan.symbols.registration)
            && answer == BoxAnswer::Yes
            && self.clan_send(Request::SymbolCheck {})
        {
            let clan = self.clan.record.as_ref().map(|record| record.id);
            self.clan.symbols.registration = Registration::Checking { clan, pixels };
        }
        for name in [SOURCE, PREVIEW, CHARACTER] {
            self.clan_hide(name);
        }
    }

    fn symbol_allowed(&mut self, code: SocialCode, cost: u64) {
        self.clan.symbols.cost = Some(cost);
        if code != SocialCode::Ok {
            self.clan_result(SocialAction::SymbolCheck, code, None, None, None);
        }
        if !matches!(self.clan.symbols.registration, Registration::Checking { .. }) {
            return;
        }
        if let Registration::Checking {
            clan: Some(clan),
            pixels,
        } = std::mem::take(&mut self.clan.symbols.registration)
            && code == SocialCode::Ok
            && self.clan.record.as_ref().is_some_and(|record| record.id == clan)
            && self.clan_send(Request::SymbolUpload {
                width: pixels.size[0],
                height: pixels.size[1],
                pixels: pixels.rgba.clone(),
            })
        {
            self.clan.symbols.registration = Registration::Uploading { clan, pixels };
        }
    }

    fn symbol_uploaded(&mut self, code: SocialCode) {
        if matches!(self.clan.symbols.registration, Registration::Uploading { .. })
            && let Registration::Uploading { clan, pixels } =
                std::mem::take(&mut self.clan.symbols.registration)
            && code == SocialCode::Ok
            && let Some(record) = self
                .clan
                .record
                .as_ref()
                .filter(|r| r.id == clan && r.symbol != 0)
        {
            self.clan
                .symbols
                .distribution
                .get_mut()
                .receive(clan, record.symbol, pixels, self.time.now);
            self.clan_refresh_symbol_views();
        }
    }

    fn symbol_area(&self, window: &str, area: &str) -> Option<Rect> {
        let tree = &self.ui.windows.window(self.clan_window(window)?)?.tree;
        let id = self.clan_node(window, area)?;
        (self.clan_visible(window) && tree.is_visible(id)).then_some(tree.node(id)?.rect)
    }
}

#[cfg(test)]
mod tests {
    use cs_proto::{self as p, ClientMessage as WireRequest, ServerMessage as WireReply};
    use image::{
        ImageEncoder,
        codecs::{bmp::BmpEncoder, png::PngEncoder, tga::TgaEncoder},
    };

    use super::*;
    use crate::front::social_test::Fixture;

    fn fixture() -> Fixture {
        fixture_with("", "")
    }

    /// [`fixture`] with more `profile/social.toml` lines and more `strings/en/clans.toml` entries.
    fn fixture_with(social: &str, strings: &str) -> Fixture {
        Fixture::new(
            &(social.to_owned()
                + r#"
clans.symbol.size=[8,8]
clans.symbol.pixel_format="a1r5g5b5"
clans.symbol.sources=[
    {button="btn_png", file="shape.png", label_controls=["text_png"]},
    {button="btn_bmp", file="shape.bmp", label_controls=["text_bmp"]},
    {button="btn_tga", file="shape.tga", label_controls=["text_tga"]},
]
clans.symbol.nation_images=[{nation=1, control="img_own"},{nation=2,control="img_other"}]
"#),
            &[
                (
                    SOURCE,
                    &[
                        "btn_png",
                        "btn_bmp",
                        "btn_tga",
                        "img_own",
                        "img_other",
                        "btn_cancel",
                    ],
                ),
                (
                    PREVIEW,
                    &[
                        "area_crest",
                        "btn_ok",
                        "btn_cancel",
                        "text_png",
                        "text_bmp",
                        "text_tga",
                    ],
                ),
                (CHARACTER, &["area_chr", "btn_ok", "btn_cancel"]),
                ("message_box", &["message", "yes", "no", "ok"]),
            ],
            |source| {
                source.insert(
                    "strings/en/clans.toml",
                    format!("\"clans.symbol.confirm\"='Register this symbol?'\n{strings}"),
                );
                source.insert(
                    "strings/en/social.toml",
                    "\"social.code.name_invalid\"='Invalid image'",
                );
            },
        )
    }

    fn symbol_files(f: &mut Fixture) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("symbols");
        std::fs::create_dir(&images).unwrap();
        let rgb = [15, 127, 250].repeat(64);
        let file = |extension| std::fs::File::create(images.join(format!("shape.{extension}"))).unwrap();
        PngEncoder::new(file("png"))
            .write_image(&rgb, 8, 8, image::ExtendedColorType::Rgb8)
            .unwrap();
        BmpEncoder::new(&mut file("bmp"))
            .write_image(&rgb, 8, 8, image::ExtendedColorType::Rgb8)
            .unwrap();
        TgaEncoder::new(file("tga"))
            .write_image(&rgb, 8, 8, image::ExtendedColorType::Rgb8)
            .unwrap();
        // The jobs wait for `settle`, which stands in for the pool.
        f.front.symbol_folders(dir.path(), &dir.path().join("cache"));
        dir
    }

    /// The pool runs the waiting symbol jobs; the clan step applies their answers.
    fn settle(f: &mut Fixture) {
        let store = f.front.clan.symbols.distribution.get_mut();
        store.jobs().unwrap().run_here();
        f.front.advance_symbols();
    }

    #[test]
    fn t_csc_083_symbol_files_decode_normalise_and_select_source_label() {
        let mut f = fixture();
        let dir = symbol_files(&mut f);
        for (button, label) in [
            ("btn_png", "text_png"),
            ("btn_bmp", "text_bmp"),
            ("btn_tga", "text_tga"),
        ] {
            f.front.open_symbol_registration();
            assert!(!f.node(SOURCE, "img_own").hidden);
            assert!(f.node(SOURCE, "img_other").hidden);
            f.front.symbol_input(&f.click(SOURCE, button));
            settle(&mut f);
            assert!(f.visible(PREVIEW));
            assert!(!f.visible(SOURCE));
            let pixels = f.front.clan.symbols.registration.pixels().unwrap();
            assert_eq!(pixels.rgba, [8, 123, 255, 255].repeat(64));
            for path in ["text_png", "text_bmp", "text_tga"] {
                assert_eq!(f.node(PREVIEW, path).hidden, path != label);
            }
        }
        let bad = std::fs::File::create(dir.path().join("symbols/shape.png")).unwrap();
        PngEncoder::new(bad)
            .write_image(&[15, 127, 250], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        f.front.open_symbol_registration();
        f.front.symbol_input(&f.click(SOURCE, "btn_png"));
        settle(&mut f);
        assert!(!f.visible(PREVIEW));
        assert_eq!(
            f.front.hud().unwrap().lines().back().unwrap().text,
            "Invalid image"
        );
    }

    fn record(symbol: u16) -> p::ClanRecord {
        p::ClanRecord {
            id: 9,
            name: "Paper Lanterns".into(),
            nation: 1,
            tier: 1,
            grade: 1,
            ranking: 0,
            points: 0,
            members: 1,
            member_max: 20,
            alliance: 0,
            alliance_leader: false,
            symbol,
            notice: String::new(),
            method: p::ClanMethod::Free,
            cloak: 0,
            cloak_colour: 0,
            wins: 0,
            losses: 0,
        }
    }

    /// ENG-041, CSC-083: the chosen source file is read and decoded by a job, not when the button is clicked; the
    /// preview shows its answer, and a cancelled read's answer is dropped.
    #[test]
    fn eng_041_csc_083_the_source_file_is_read_in_a_job() {
        let mut f = fixture();
        let dir = symbol_files(&mut f);
        let shape = dir.path().join("symbols/shape.png");
        let wrong_size = || {
            PngEncoder::new(std::fs::File::create(&shape).unwrap())
                .write_image(&[15, 127, 250], 1, 1, image::ExtendedColorType::Rgb8)
                .unwrap();
        };
        f.front.open_symbol_registration();
        f.front.symbol_input(&f.click(SOURCE, "btn_png"));
        assert!(matches!(
            f.front.clan.symbols.registration,
            Registration::Reading { .. }
        ));
        assert!(f.visible(SOURCE));
        assert!(!f.visible(PREVIEW));
        // Replaced after the click: what the job reads is the file as it is when the job runs.
        wrong_size();
        settle(&mut f);
        assert!(!f.visible(PREVIEW));
        assert_eq!(
            f.front.hud().unwrap().lines().back().unwrap().text,
            "Invalid image"
        );
        let lines = f.front.hud().unwrap().lines().len();
        f.front.open_symbol_registration();
        f.front.symbol_input(&f.click(SOURCE, "btn_bmp"));
        f.front.symbol_input(&f.click(SOURCE, "btn_cancel"));
        assert!(matches!(f.front.clan.symbols.registration, Registration::Idle));
        settle(&mut f);
        assert!(!f.visible(PREVIEW));
        assert_eq!(f.front.hud().unwrap().lines().len(), lines);
        f.front.open_symbol_registration();
        f.front.symbol_input(&f.click(SOURCE, "btn_bmp"));
        settle(&mut f);
        assert!(f.visible(PREVIEW));
        assert!(!f.visible(SOURCE));
        assert!(!f.node(PREVIEW, "text_bmp").hidden);
    }

    /// ENG-041, CSC-081: through the F4 dispatch and the clan step, a cached symbol is looked up by a job and never
    /// requested, while a version not cached is requested once, after its lookup.
    #[test]
    fn eng_041_csc_081_a_cache_hit_sends_no_request_and_a_miss_requests_once() {
        let mut f = fixture();
        let dir = symbol_files(&mut f);
        f.front.settings_world = Some(1);
        f.front.reset_symbols(Some(1));
        let folder = dir.path().join("cache/symbols/1");
        std::fs::create_dir_all(&folder).unwrap();
        let cached = [60, 70, 80, 255].repeat(64);
        PngEncoder::new(std::fs::File::create(folder.join("9_3.png")).unwrap())
            .write_image(&cached, 8, 8, image::ExtendedColorType::Rgba8)
            .unwrap();
        f.reply(WireReply::ClanInfo(p::ClanInfo {
            duty: 1,
            clan: Some(record(3)),
        }));
        f.front.advance_clan();
        assert!(f.requests().is_empty());
        settle(&mut f);
        f.front.advance_clan();
        assert!(f.requests().is_empty());
        assert_eq!(f.front.symbol_texture(9, 3), None);
        settle(&mut f);
        assert_eq!(f.front.symbol_texture(9, 3), Some(symbols::texture_id(9)));
        let mut shown = Vec::new();
        f.front
            .symbol_pixels(|_, _, _, rgba, _| shown.extend_from_slice(rgba));
        assert_eq!(shown, cached);
        f.front.time.now += 60.0;
        f.front.advance_clan();
        assert!(f.requests().is_empty());

        f.reply(WireReply::ClanInfo(p::ClanInfo {
            duty: 1,
            clan: Some(record(4)),
        }));
        f.front.advance_clan();
        assert!(f.requests().is_empty());
        settle(&mut f);
        assert_eq!(
            f.requests(),
            [WireRequest::SymbolRequest(p::SymbolRequest { clans: vec![9] })]
        );
        f.front.time.now += 2.0;
        settle(&mut f);
        f.front.advance_clan();
        assert!(f.requests().is_empty());
    }

    /// Q-2176 (CSC-084): an `ok` upload result prints `clans.symbol.cost_line` with its `amount` in
    /// `social.fail_colour`, as clan creation's cost line; an amount of 0, no amount or no bound string prints nothing.
    #[test]
    fn q2176_csc_084_an_ok_upload_prints_its_paid_fee() {
        let upload = |amount| {
            WireReply::SocialResult(p::SocialResult {
                action: p::SocialAction::SymbolUpload,
                code: p::SocialCode::Ok,
                name: None,
                amount,
                ids: vec![],
                detail: None,
            })
        };
        let lines = |f: &Fixture| {
            f.front
                .hud()
                .unwrap()
                .lines()
                .iter()
                .map(|line| (line.text.clone(), line.colour))
                .collect::<Vec<_>>()
        };
        let mut f = fixture_with(
            "clans.symbol.cost_line=\"clans.fixture.fee\"\n",
            "\"clans.fixture.fee\"='Lost {amount} coins'\n",
        );
        let before = lines(&f);
        for amount in [Some(0), None] {
            f.reply(upload(amount));
            assert_eq!(lines(&f), before, "{amount:?}");
        }
        f.reply(upload(Some(5_000_000)));
        assert_eq!(
            lines(&f).last(),
            Some(&("Lost 5000000 coins".to_owned(), 0xffff_3b3b))
        );
        // Without the key the optional line is not printed.
        let mut f = fixture();
        let before = lines(&f);
        f.reply(upload(Some(5_000_000)));
        assert_eq!(lines(&f), before);
    }

    /// Q-2168 (CSC-084): each OK hides the window it came from, the confirmation outlives a frame with every window
    /// hidden, no closes the chain without reopening anything, and yes after a frame still checks.
    #[test]
    fn q2168_csc_084_each_ok_hides_its_window_and_no_closes_the_chain() {
        let mut f = fixture();
        let _dir = symbol_files(&mut f);
        f.reply(WireReply::ClanInfo(p::ClanInfo {
            duty: 1,
            clan: Some(record(0)),
        }));
        let all_hidden = |f: &Fixture| [SOURCE, PREVIEW, CHARACTER].iter().all(|name| !f.visible(name));
        for answer in [BoxAnswer::No, BoxAnswer::Yes] {
            f.front.open_symbol_registration();
            f.front.symbol_input(&f.click(SOURCE, "btn_png"));
            settle(&mut f);
            assert!(f.visible(PREVIEW));
            f.front.symbol_input(&f.click(PREVIEW, "btn_ok"));
            assert!(!f.visible(PREVIEW));
            assert!(f.visible(CHARACTER));
            f.front.symbol_input(&f.click(CHARACTER, "btn_ok"));
            assert_eq!(
                f.front.state().boxes.last().unwrap().text,
                "Register this symbol?"
            );
            assert!(all_hidden(&f), "{answer:?}");
            settle(&mut f);
            assert!(matches!(
                f.front.clan.symbols.registration,
                Registration::Confirm(_)
            ));
            f.answer(CONFIRM, answer);
            settle(&mut f);
            assert!(all_hidden(&f), "{answer:?}");
            if answer == BoxAnswer::No {
                assert!(matches!(f.front.clan.symbols.registration, Registration::Idle));
                assert!(f.requests().is_empty());
            } else {
                assert_eq!(f.requests(), [WireRequest::SymbolCheck(p::SymbolCheck {})]);
            }
        }
    }

    #[test]
    fn t_csc_084_symbol_confirmation_checks_uploads_and_caches_the_same_pixels() {
        let mut f = fixture();
        let _dir = symbol_files(&mut f);
        f.reply(WireReply::ClanInfo(p::ClanInfo {
            duty: 1,
            clan: Some(record(0)),
        }));
        f.front.open_symbol_registration();
        f.front.symbol_input(&f.click(SOURCE, "btn_png"));
        settle(&mut f);
        let preview = f.front.clan.symbols.registration.pixels().unwrap().rgba.clone();
        f.front.symbol_input(&f.click(PREVIEW, "btn_ok"));
        assert!(f.visible(CHARACTER));
        assert!(!f.visible(PREVIEW));
        f.front.symbol_input(&f.click(CHARACTER, "btn_ok"));
        assert_eq!(
            f.front.state().boxes.last().unwrap().text,
            "Register this symbol?"
        );
        assert!(f.requests().is_empty());
        f.answer(CONFIRM, BoxAnswer::Yes);
        assert_eq!(f.requests(), [WireRequest::SymbolCheck(p::SymbolCheck {})]);
        f.reply(WireReply::SymbolAllowed(p::SymbolAllowed {
            code: p::SocialCode::Ok,
            cost: 17,
            version: 1,
        }));
        assert_eq!(
            f.requests(),
            [WireRequest::SymbolUpload(p::SymbolUpload {
                width: 8,
                height: 8,
                pixels: preview.clone()
            })]
        );
        f.reply(WireReply::ClanInfo(p::ClanInfo {
            duty: 1,
            clan: Some(record(1)),
        }));
        f.reply(WireReply::SocialResult(p::SocialResult {
            action: p::SocialAction::SymbolUpload,
            code: p::SocialCode::Ok,
            name: None,
            amount: None,
            ids: vec![],
            detail: None,
        }));
        assert_eq!(f.front.symbol_texture(9, 1), Some(symbols::texture_id(9)));
        let mut cached = Vec::new();
        f.front
            .symbol_pixels(|_, _, _, rgba, _| cached.extend_from_slice(rgba));
        assert_eq!(cached, preview);
        f.front.advance_clan();
        assert!(f.requests().is_empty());
    }

    /// A settings folder of its own whose `symbols` folder holds the named 8×8 PNGs, one colour each; with none named
    /// there is no `symbols` folder at all.
    fn source_folder(f: &mut Fixture, files: &[(&str, [u8; 3])]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("symbols");
        if !files.is_empty() {
            std::fs::create_dir(&images).unwrap();
        }
        for (name, colour) in files {
            PngEncoder::new(std::fs::File::create(images.join(name)).unwrap())
                .write_image(&colour.repeat(64), 8, 8, image::ExtendedColorType::Rgb8)
                .unwrap();
        }
        f.front.symbol_folders(dir.path(), &dir.path().join("cache"));
        dir
    }

    /// The preview pixels of a source file, as registration normalises them.
    fn normalised(path: &Path) -> Vec<u8> {
        let mut pixels = Pixels::read(path, None, [8, 8]).unwrap();
        pixels.normalise();
        pixels.rgba
    }

    /// Starts registration, chooses the PNG source (`shape.png`) and lets its read run.
    fn choose_png(f: &mut Fixture) {
        f.front.open_symbol_registration();
        f.front.symbol_input(&f.click(SOURCE, "btn_png"));
        settle(f);
    }

    /// Whether `folder` keeps names differing only in case apart; a folder that does not cannot hold the files the
    /// tests of two such names need, and there the exact name finds either.
    fn keeps_case(folder: &Path) -> bool {
        std::fs::write(folder.join("case-probe"), b"").unwrap();
        let apart = !folder.join("CASE-PROBE").exists();
        std::fs::remove_file(folder.join("case-probe")).unwrap();
        apart
    }

    const RED: [u8; 3] = [200, 16, 16];
    const BLUE: [u8; 3] = [16, 16, 200];

    /// Q-2586 (CSC-083): a file of exactly the source's name loads.
    #[test]
    fn q2586_csc_083_the_exactly_named_file_loads() {
        let mut f = fixture();
        let dir = source_folder(&mut f, &[("shape.png", RED)]);
        choose_png(&mut f);
        assert!(f.visible(PREVIEW));
        assert_eq!(
            f.front.clan.symbols.registration.pixels().unwrap().rgba,
            normalised(&dir.path().join("symbols/shape.png"))
        );
    }

    /// Q-2586 (CSC-083): without a file of the exact name, the one whose name differs only in case loads.
    #[test]
    fn q2586_csc_083_a_name_differing_only_in_case_loads() {
        let mut f = fixture();
        let dir = source_folder(&mut f, &[("Shape.PNG", BLUE), ("shape.bmp.png", RED)]);
        choose_png(&mut f);
        assert!(f.visible(PREVIEW), "the case-differing file is found");
        assert_eq!(
            f.front.clan.symbols.registration.pixels().unwrap().rgba,
            normalised(&dir.path().join("symbols/Shape.PNG"))
        );
    }

    /// Q-2586 (CSC-083): the exact name wins over a name differing in case, though that one sorts first.
    #[test]
    fn q2586_csc_083_an_exact_name_wins_over_a_case_differing_one() {
        let mut f = fixture();
        let probe = tempfile::tempdir().unwrap();
        if !keeps_case(probe.path()) {
            return;
        }
        let dir = source_folder(&mut f, &[("SHAPE.png", BLUE), ("shape.png", RED)]);
        choose_png(&mut f);
        let exact = normalised(&dir.path().join("symbols/shape.png"));
        assert_ne!(exact, normalised(&dir.path().join("symbols/SHAPE.png")));
        assert_eq!(f.front.clan.symbols.registration.pixels().unwrap().rgba, exact);
    }

    /// Q-2586 (CSC-083): of several names differing from the source's only in case, the first in byte order is
    /// taken, whatever order the folder lists them in.
    #[test]
    fn q2586_csc_083_of_several_case_differing_names_the_first_in_byte_order_loads() {
        let mut f = fixture();
        let probe = tempfile::tempdir().unwrap();
        if !keeps_case(probe.path()) {
            return;
        }
        let dir = source_folder(
            &mut f,
            &[("Shape.png", RED), ("SHAPE.PNG", BLUE), ("shaPE.png", RED)],
        );
        let folder = dir.path().join("symbols");
        assert_eq!(
            jobs::source_file(&folder, "shape.png"),
            Some(folder.join("SHAPE.PNG"))
        );
        choose_png(&mut f);
        assert_eq!(
            f.front.clan.symbols.registration.pixels().unwrap().rgba,
            normalised(&folder.join("SHAPE.PNG"))
        );
    }

    /// Q-2586 (CSC-083): with no source folder, starting registration makes it (in a job, ENG-041), so a player
    /// finds it before any file is there; the chooser still opens.
    #[test]
    fn q2586_csc_083_starting_registration_makes_the_source_folder() {
        let mut f = fixture();
        let dir = source_folder(&mut f, &[]);
        let folder = dir.path().join("symbols");
        settle(&mut f);
        assert!(!folder.exists(), "installing the folders makes nothing");
        f.front.open_symbol_registration();
        assert!(f.visible(SOURCE));
        assert!(!folder.exists(), "the frame does not touch the disk");
        settle(&mut f);
        assert!(folder.is_dir());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
    }

    /// Q-2586 (CSC-083): a source with no file of its name, in any case, still fails with `name_invalid`.
    #[test]
    fn q2586_csc_083_a_missing_file_still_fails() {
        let mut f = fixture();
        let _dir = source_folder(
            &mut f,
            &[("shape.bmp", RED), ("shapes.png", RED), ("shape.png.png", RED)],
        );
        choose_png(&mut f);
        assert!(!f.visible(PREVIEW));
        assert!(matches!(f.front.clan.symbols.registration, Registration::Idle));
        assert_eq!(
            f.front.hud().unwrap().lines().back().unwrap().text,
            "Invalid image"
        );
        // A folder that registration made, still empty, fails the same way.
        let mut f = fixture();
        let _dir = source_folder(&mut f, &[]);
        choose_png(&mut f);
        assert!(!f.visible(PREVIEW));
        assert_eq!(
            f.front.hud().unwrap().lines().back().unwrap().text,
            "Invalid image"
        );
    }
}

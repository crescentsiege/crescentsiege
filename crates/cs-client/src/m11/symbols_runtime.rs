//! CSC-080 to CSC-084: symbol discovery, display and registration.

#[path = "symbols_cache.rs"]
mod cache;
#[path = "symbols_preview.rs"]
pub(crate) mod preview;
#[path = "symbols_store.rs"]
mod store;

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
    /// Supply the PLAT-031 realm roots. Headless sessions can use temporary roots.
    pub fn install_symbol_directories(&mut self, settings: &Path, cache: &Path) {
        self.clan.symbols.directories = Some([settings.join("symbols"), cache.to_owned()]);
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
        if self.clan.symbols.registration.pixels().is_some()
            && (self.screen != Screen::World
                || (!self.clan_visible(PREVIEW) && !self.clan_visible(CHARACTER)))
        {
            self.clan.symbols.registration = Registration::Idle;
        }
        let state = &mut self.clan.symbols;
        let now = self.time.now;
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

    fn load_symbol(&mut self, source: &Source) {
        let file = Path::new(&source.file);
        let path = self.clan.symbols.directories.as_ref().and_then(|[settings, _]| {
            (file.file_name()? == file.as_os_str() && !source.file.contains(['/', '\\', ':']))
                .then(|| settings.join(file))
        });
        let Some(mut pixels) = path.and_then(|path| Pixels::read(&path, None, self.clan.symbols.size)) else {
            self.clan_result(
                SocialAction::SymbolUpload,
                SocialCode::NameInvalid,
                None,
                None,
                None,
            );
            return;
        };
        if self.content.profile.str("clans.symbol.pixel_format") == Some("a1r5g5b5") {
            pixels.normalise();
        }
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
            self.clan_control_show(PREVIEW, &label, source.labels.contains(&label));
        }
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
                self.clan.symbols.registration = Registration::Confirm(pixels);
            }
        }
    }

    pub(super) fn symbol_confirm(&mut self, answer: BoxAnswer) {
        if let Registration::Confirm(pixels) = std::mem::take(&mut self.clan.symbols.registration) {
            if answer == BoxAnswer::Yes && self.clan_send(Request::SymbolCheck {}) {
                let clan = self.clan.record.as_ref().map(|record| record.id);
                self.clan.symbols.registration = Registration::Checking { clan, pixels };
                self.clan_hide(CHARACTER);
            } else {
                self.clan.symbols.registration = Registration::Preview(pixels);
            }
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
        Fixture::new(
            r#"
clans.symbol.size=[8,8]
clans.symbol.pixel_format="a1r5g5b5"
clans.symbol.sources=[
    {button="btn_png", file="shape.png", label_controls=["text_png"]},
    {button="btn_bmp", file="shape.bmp", label_controls=["text_bmp"]},
    {button="btn_tga", file="shape.tga", label_controls=["text_tga"]},
]
clans.symbol.nation_images=[{nation=1, control="img_own"},{nation=2,control="img_other"}]
"#,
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
                    "\"clans.symbol.confirm\"='Register this symbol?'",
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
        f.front
            .install_symbol_directories(dir.path(), &dir.path().join("cache"));
        dir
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
        assert!(!f.visible(PREVIEW));
        assert_eq!(
            f.front.hud().unwrap().lines().back().unwrap().text,
            "Invalid image"
        );
    }

    #[test]
    fn t_csc_084_symbol_confirmation_checks_uploads_and_caches_the_same_pixels() {
        let mut f = fixture();
        let _dir = symbol_files(&mut f);
        let record = |symbol| p::ClanRecord {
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
        };
        f.reply(WireReply::ClanInfo(p::ClanInfo {
            duty: 1,
            clan: Some(record(0)),
        }));
        f.front.open_symbol_registration();
        f.front.symbol_input(&f.click(SOURCE, "btn_png"));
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
}

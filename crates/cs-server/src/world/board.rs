//! World-wide, session-scoped sale posts (BLS-001 to BLS-009).
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cs_profile::Profile;
use cs_proto::{
    ClientMessage, EntityId, ItemCode, SaleBoardList, SaleBoardQuery, SaleBoardRegister, SaleBoardRemove,
    SaleBoardTrade, SaleKind, SalePost,
};
use cs_storage::CharId;
use tokio::time::Instant;

#[derive(Debug)]
pub(crate) enum Request {
    Query(SaleBoardQuery),
    Register(SaleBoardRegister),
    Remove(SaleBoardRemove),
    Trade(SaleBoardTrade),
}

impl Request {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        Some(match message {
            ClientMessage::SaleBoardQuery(value) => Self::Query(value.clone()),
            ClientMessage::SaleBoardRegister(value) => Self::Register(value.clone()),
            ClientMessage::SaleBoardRemove(value) => Self::Remove(value.clone()),
            ClientMessage::SaleBoardTrade(value) => Self::Trade(value.clone()),
            _ => return None,
        })
    }

    pub(crate) fn seq(&self) -> u16 {
        match self {
            Self::Query(value) => value.seq,
            Self::Register(value) => value.seq,
            Self::Remove(value) => value.seq,
            Self::Trade(value) => value.seq,
        }
    }

    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Query(_) => "query",
            Self::Register(_) => "register",
            Self::Remove(_) => "remove",
            Self::Trade(_) => "trade",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Settings {
    pub(crate) enabled: bool,
    pub(crate) anywhere: bool,
    pub(crate) trade_fee: u64,
    pub(crate) gm_level: u8,
    posts: usize,
    page_rows: usize,
    title_max: usize,
    memo_max: usize,
    price_max: u64,
    buy_fee: u64,
    sell_fee: u64,
    per_character: usize,
    lifetime: Duration,
    pub(crate) sweep: Duration,
}

impl Settings {
    pub(crate) fn load(profile: &Profile) -> Self {
        let number = |key, default| {
            profile
                .int(key)
                .and_then(|value| u64::try_from(value).ok())
                .unwrap_or(default)
        };
        Self {
            enabled: profile.bool("sale_board.enabled").unwrap_or(false),
            anywhere: profile.bool("sale_board.anywhere").unwrap_or(false),
            trade_fee: number("sale_board.trade_fee", 0),
            gm_level: number("sale_board.gm_level", 2) as u8,
            posts: number("sale_board.posts", 500) as usize,
            page_rows: number("sale_board.page_rows", 20) as usize,
            title_max: number("sale_board.title_max", 20) as usize,
            memo_max: number("sale_board.memo_max", 40) as usize,
            price_max: number("sale_board.price_max", 99_999_999),
            buy_fee: number("sale_board.fees.buy", 0),
            sell_fee: number("sale_board.fees.sell", 0),
            per_character: number("sale_board.per_character", 0) as usize,
            lifetime: Duration::from_secs(number("sale_board.lifetime", 36_000)),
            sweep: Duration::from_secs(number("sale_board.sweep", 300)),
        }
    }

    pub(crate) fn fee(&self, kind: SaleKind) -> u64 {
        match kind {
            SaleKind::Buy => self.buy_fee,
            SaleKind::Sell => self.sell_fee,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Board {
    pub(crate) requests: tokio::sync::Mutex<()>,
    posts: Mutex<Posts>,
}

#[derive(Default, Debug)]
pub(crate) struct Posts {
    next: u32,
    buy: BTreeMap<u32, Post>,
    sell: BTreeMap<u32, Post>,
}

#[derive(Debug)]
struct Post {
    wire: SalePost,
    created: Option<Instant>,
}

impl Board {
    pub(crate) fn posts(&self) -> MutexGuard<'_, Posts> {
        self.posts.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Posts {
    fn list(&self, kind: SaleKind) -> &BTreeMap<u32, Post> {
        match kind {
            SaleKind::Buy => &self.buy,
            SaleKind::Sell => &self.sell,
        }
    }

    fn list_mut(&mut self, kind: SaleKind) -> &mut BTreeMap<u32, Post> {
        match kind {
            SaleKind::Buy => &mut self.buy,
            SaleKind::Sell => &mut self.sell,
        }
    }

    pub(crate) fn get(&self, kind: SaleKind, id: u32) -> Option<&SalePost> {
        let post = self.list(kind).get(&id)?;
        post.created.map(|_| &post.wire)
    }

    pub(crate) fn trade_target(
        &mut self,
        kind: SaleKind,
        post: u32,
        asker: CharId,
        mut online: impl FnMut(CharId) -> bool,
    ) -> Result<CharId, ItemCode> {
        let owner = self.get(kind, post).map(|post| CharId(post.owner));
        self.prune(&mut online);
        match owner {
            None => Err(ItemCode::Stale),
            Some(owner) if owner == asker => Err(ItemCode::NotAllowed),
            Some(owner) if !online(owner) => Err(ItemCode::Unavailable),
            Some(owner) => Ok(owner),
        }
    }

    pub(crate) fn remove(&mut self, kind: SaleKind, id: u32) {
        self.list_mut(kind).remove(&id);
    }

    pub(crate) fn prune(&mut self, mut keep: impl FnMut(CharId) -> bool) {
        for list in [&mut self.buy, &mut self.sell] {
            list.retain(|_, post| keep(CharId(post.wire.owner)));
        }
    }

    pub(crate) fn sweep(&mut self, now: Instant, settings: &Settings) {
        for list in [&mut self.buy, &mut self.sell] {
            list.retain(|_, post| {
                post.created
                    .is_none_or(|created| now.duration_since(created) <= settings.lifetime)
            });
        }
    }

    pub(crate) fn reserve(
        &mut self,
        settings: &Settings,
        mut request: SaleBoardRegister,
        owner: CharId,
        name: String,
        money: u64,
    ) -> Result<u32, ItemCode> {
        let list = self.list(request.kind);
        if request.price > settings.price_max {
            return Err(ItemCode::NotAllowed);
        }
        if list.len() >= settings.posts
            || (settings.per_character != 0
                && list.values().filter(|post| post.wire.owner == owner.0).count() >= settings.per_character)
        {
            return Err(ItemCode::NoSpace);
        }
        if money < settings.fee(request.kind) {
            return Err(ItemCode::NotEnoughMoney);
        }
        let id = self.next.checked_add(1).ok_or(ItemCode::NoSpace)?;
        self.next = id;
        request
            .title
            .truncate(request.title.floor_char_boundary(settings.title_max));
        request
            .memo
            .truncate(request.memo.floor_char_boundary(settings.memo_max));
        self.list_mut(request.kind).insert(
            id,
            Post {
                wire: SalePost {
                    post: id,
                    owner: owner.0,
                    name,
                    title: request.title,
                    memo: request.memo,
                    price: request.price,
                },
                created: None,
            },
        );
        Ok(id)
    }

    pub(crate) fn publish(&mut self, settings: &Settings, kind: SaleKind, id: u32) -> u16 {
        if let Some(post) = self.list_mut(kind).get_mut(&id) {
            post.created = Some(Instant::now());
        }
        (self
            .list(kind)
            .range(..id)
            .filter(|(_, post)| post.created.is_some())
            .count()
            / settings.page_rows) as u16
    }

    pub(crate) fn page(
        &self,
        settings: &Settings,
        kind: SaleKind,
        page: u16,
        open: bool,
        npc: Option<EntityId>,
    ) -> SaleBoardList {
        let posts = self.list(kind).values().filter(|post| post.created.is_some());
        let total = posts.clone().count();
        let pages = total.div_ceil(settings.page_rows).max(1) as u16;
        let page = if open { 0 } else { page.min(pages - 1) };
        SaleBoardList {
            kind,
            page,
            pages,
            total: total as u16,
            posts: posts
                .skip(usize::from(page) * settings.page_rows)
                .take(settings.page_rows)
                .map(|post| post.wire.clone())
                .collect(),
            open,
            npc,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Loads a profile from `files` (path, text) with the C6 value parts declared.
    pub(crate) fn profile(files: &[(&str, &str)]) -> Result<Profile, cs_profile::LoadError> {
        let mut source = cs_profile::MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='1.9'\n[parts]\nvalues=['social','war','boards']",
            )
            .with("profile/social.toml", "")
            .with("profile/war.toml", "")
            .with("profile/boards.toml", "");
        for (path, text) in files {
            source = source.with(*path, *text);
        }
        Profile::load(
            &source,
            &cs_profile::engine::profile_schema().unwrap(),
            &cs_profile::engine::engine_tables().unwrap(),
        )
    }

    /// BLS-050: the server-only sale board keys (`anywhere`, `posts`, `per_character`, `lifetime`, `sweep`) are
    /// read from `profile/world/boards.toml` (Q-1532) into the runtime settings, defaults apply when absent, values
    /// outside the stated ranges are refused at load, and the keys are not accepted from another file.
    const WORLD_BOARDS: &str = "profile/world/boards.toml";

    #[test]
    fn bls_050_server_board_keys_placement_defaults_and_bounds() {
        let defaults = Settings::load(&profile(&[]).unwrap());
        assert_eq!(
            (
                defaults.anywhere,
                defaults.posts,
                defaults.per_character,
                defaults.lifetime,
                defaults.sweep
            ),
            (
                false,
                500,
                0,
                Duration::from_secs(36_000),
                Duration::from_secs(300)
            )
        );
        let set = Settings::load(
            &profile(&[(
                WORLD_BOARDS,
                "[sale_board]\nanywhere=true\nposts=4096\nper_character=65535\nlifetime=604800\nsweep=10",
            )])
            .unwrap(),
        );
        assert_eq!(
            (
                set.anywhere,
                set.posts,
                set.per_character,
                set.lifetime,
                set.sweep
            ),
            (
                true,
                4096,
                65_535,
                Duration::from_secs(604_800),
                Duration::from_secs(10)
            )
        );
        let low = Settings::load(
            &profile(&[(WORLD_BOARDS, "[sale_board]\nposts=1\nlifetime=60\nsweep=3600")]).unwrap(),
        );
        assert_eq!(
            (low.posts, low.lifetime, low.sweep),
            (1, Duration::from_secs(60), Duration::from_secs(3_600))
        );
        for bad in [
            "posts=0",
            "posts=4097",
            "per_character=65536",
            "per_character=-1",
            "lifetime=59",
            "lifetime=604801",
            "sweep=9",
            "sweep=3601",
            "anywhere=1",
        ] {
            let text = format!("[sale_board]\n{bad}");
            assert!(profile(&[(WORLD_BOARDS, &text)]).is_err(), "accepted {bad}");
        }
        for (file, text) in [
            ("profile/social.toml", "[sale_board]\nposts=12"),
            ("profile/war.toml", "[sale_board]\nlifetime=120"),
            ("profile/boards.toml", "[sale_board]\nposts=12"),
            ("profile/boards.toml", "[sale_board]\nanywhere=true"),
        ] {
            assert!(profile(&[(file, text)]).is_err(), "accepted {text} in {file}");
        }
    }

    /// BLS-007: the sweep removes the posts older than `sale_board.lifetime` from both boards
    /// and keeps those of exactly that age or younger.
    #[test]
    fn bls_007_sweep_removes_only_posts_older_than_the_lifetime() {
        let settings = Settings::load(&profile(&[(WORLD_BOARDS, "[sale_board]\nlifetime = 120")]).unwrap());
        assert_eq!(settings.lifetime, Duration::from_secs(120));
        let mut posts = Posts::default();
        let start = Instant::now();
        for kind in [SaleKind::Buy, SaleKind::Sell] {
            let request = SaleBoardRegister {
                seq: 1,
                kind,
                title: String::new(),
                memo: String::new(),
                price: 1,
            };
            let id = posts
                .reserve(&settings, request, CharId(4), "Owner".into(), 0)
                .unwrap();
            posts.publish(&settings, kind, id);
        }
        let published = Instant::now();
        posts.sweep(start + settings.lifetime, &settings);
        let total = |posts: &Posts| {
            [SaleKind::Buy, SaleKind::Sell].map(|kind| posts.page(&settings, kind, 0, false, None).total)
        };
        assert_eq!(total(&posts), [1, 1]);
        posts.sweep(published + settings.lifetime + Duration::from_secs(1), &settings);
        assert_eq!(total(&posts), [0, 0]);
    }

    #[test]
    fn t_bls_04_offline_owner_is_unavailable_before_pruning_then_stale() {
        let owner = CharId(9);
        let asker = CharId(2);
        let post = 1;
        let mut posts = Posts::default();
        posts.sell.insert(
            post,
            Post {
                wire: SalePost {
                    post,
                    owner: owner.0,
                    name: "Owner".into(),
                    title: String::new(),
                    memo: String::new(),
                    price: 42,
                },
                created: Some(Instant::now()),
            },
        );
        assert_eq!(
            posts.trade_target(SaleKind::Sell, post, asker, |id| id == asker),
            Err(ItemCode::Unavailable),
        );
        assert_eq!(
            posts.trade_target(SaleKind::Sell, post, asker, |id| id == asker),
            Err(ItemCode::Stale),
        );
    }
}

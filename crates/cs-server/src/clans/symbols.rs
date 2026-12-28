use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use cs_profile::{Profile, ProfileValue};
use cs_proto::{SymbolAllowed, SymbolUpload};
use cs_storage::{ItemLogEntry, ItemLogKind, ItemParty};

use super::{api::ClanService, symbol_pixels, *};

const RETAIN: Duration = Duration::from_secs(60);
const WINDOW: Duration = Duration::from_secs(1);
const QUEUE_LIMIT: usize = 64;

#[derive(Debug)]
pub(super) struct Settings {
    width: u8,
    height: u8,
    cost: u64,
    cooldown: f64,
    packed: bool,
    pub(super) send_rate: usize,
}

impl Settings {
    pub(super) fn load(profile: &Profile) -> Self {
        let (width, height) = match profile.list("clans.symbol.size") {
            Some([ProfileValue::Int(w), ProfileValue::Int(h)]) => (*w as u8, *h as u8),
            _ => (32, 32),
        };
        Self {
            width,
            height,
            cost: profile.int("clans.symbol.cost").unwrap_or(0) as u64,
            cooldown: profile.float("clans.symbol.cooldown").unwrap_or(60.0),
            packed: profile.str("clans.symbol.pixel_format") == Some("a1r5g5b5"),
            send_rate: profile.int("clans.symbol.send_rate").unwrap_or(20) as usize,
        }
    }
}

impl Settings {
    /// REF-020A (Q-1806): a replay start's clan symbol, a top-to-bottom RGBA image, as the approved symbol an upload
    /// would store (CSS-086): `clans.symbol.size`, its pixels normalized to `clans.symbol.pixel_format`, version 1.
    /// The setter and time are left out, so no upload cooldown starts. The reason, when it is not of that size.
    pub(super) fn seed(
        &self,
        width: u32,
        height: u32,
        mut pixels: Vec<u8>,
    ) -> Result<store::ClanSymbol, String> {
        if (width, height) != (u32::from(self.width), u32::from(self.height))
            || !symbol_pixels::normalize(self.width, self.height, &mut pixels, self.packed)
        {
            return Err(format!(
                "clan symbol is {width} × {height}; clans.symbol.size is {} × {}",
                self.width, self.height
            ));
        }
        Ok(store::ClanSymbol {
            version: 1,
            width: self.width,
            height: self.height,
            pixels,
            setter: None,
            time: None,
        })
    }
}

#[derive(Debug, Default)]
pub(super) struct Delivery {
    queue: VecDeque<u32>,
    recent: BTreeMap<u32, Instant>,
    sent: VecDeque<Instant>,
}

impl ClanService {
    pub(crate) async fn clear_symbol(&self, clan: u32, actor: CharId) -> Result<(), super::api::ClanError> {
        self.edit(|state| {
            let group = state
                .clans
                .get(&clan)
                .ok_or(super::api::ClanError::Refused(SocialCode::NotFound))?;
            let mut change = group.change();
            change.clan.symbol = store::ClanSymbol {
                setter: Some(actor),
                time: Some(crate::login::now()),
                ..store::ClanSymbol::default()
            };
            Ok((Planned::update(None, change, ChangeReply::Symbol), ()))
        })
        .await
    }

    fn symbol_permission(&self, state: &State, id: CharId, utc: i64) -> Result<(), SocialCode> {
        let group = state.group(id).ok_or(SocialCode::NoPermission)?;
        let member = group.members.get(&id).ok_or(SocialCode::NoPermission)?;
        let settings = &self.0.settings;
        if !settings.permits(member.duty, "symbol") {
            return Err(SocialCode::NoPermission);
        }
        if !settings.feature(group.record.tier, "symbol") {
            return Err(SocialCode::TierTooLow);
        }
        if group
            .record
            .symbol
            .time
            .is_some_and(|time| (utc.saturating_sub(time) as f64) < settings.symbol.cooldown)
        {
            return Err(SocialCode::TooSoon);
        }
        Ok(())
    }

    pub(super) fn symbol_check(&self, state: &State, id: CharId, utc: i64) {
        state.send(
            id,
            ServerMessage::SymbolAllowed(SymbolAllowed {
                code: self
                    .symbol_permission(state, id, utc)
                    .err()
                    .unwrap_or(SocialCode::Ok),
                version: state.group(id).map_or(0, |group| group.record.symbol.version),
                cost: self.0.settings.symbol.cost,
            }),
        );
    }

    pub(super) fn symbol_upload(
        &self,
        state: &State,
        actor: &Actor<'_>,
        mut upload: SymbolUpload,
        utc: i64,
    ) -> Result<Planned, SocialCode> {
        let id = actor.session.char_id;
        self.symbol_permission(state, id, utc)?;
        let group = state.group(id).ok_or(SocialCode::NoPermission)?;
        let settings = &self.0.settings.symbol;
        if (upload.width, upload.height) != (settings.width, settings.height)
            || !symbol_pixels::normalize(upload.width, upload.height, &mut upload.pixels, settings.packed)
        {
            return Err(SocialCode::NotAllowed);
        }
        if actor.money < settings.cost {
            return Err(SocialCode::NotEnoughMoney);
        }
        if settings.cost != 0 && actor.item_busy {
            return Err(SocialCode::Busy);
        }
        let mut change = group.change();
        change.clan.symbol = store::ClanSymbol {
            version: change.clan.symbol.version.wrapping_add(1).max(1),
            width: upload.width,
            height: upload.height,
            pixels: upload.pixels,
            time: Some(utc),
            setter: Some(id),
        };
        let mut plan = Planned::update(Some(id), change.clone(), ChangeReply::Symbol);
        if settings.cost != 0 {
            plan.cost = settings.cost;
            plan.request = store::Request::Symbol {
                actor: id,
                change,
                payment: store::Payment {
                    revision: actor.revision,
                    pending: actor.pending(),
                    log: ItemLogEntry {
                        time: utc,
                        kind: ItemLogKind::Clan,
                        item: None,
                        related_serial: None,
                        from: Some(ItemParty::Character {
                            id,
                            name: actor.session.name(),
                        }),
                        to: None,
                        zone: actor.zone,
                        money: settings.cost,
                    },
                },
            };
        }
        Ok(plan)
    }
}

impl State {
    pub(super) fn invalidate_symbol(&mut self, clan: u32) {
        for delivery in self.symbols.values_mut() {
            delivery.recent.remove(&clan);
        }
    }

    pub(super) fn queue_symbols(&mut self, id: CharId, clans: Vec<u32>, now: Instant, rate: usize) {
        let Some(peer) = self.online.get(&id) else { return };
        let delivery = self.symbols.entry(id).or_default();
        delivery
            .recent
            .retain(|_, sent| now.duration_since(*sent) < RETAIN);
        for clan in clans {
            if delivery.recent.contains_key(&clan)
                || delivery.queue.contains(&clan)
                || delivery.queue.len() == QUEUE_LIMIT
            {
                peer.count_interaction_drop();
                tracing::trace!(character = %id, clan, "ignored clan symbol request");
                continue;
            }
            delivery.queue.push_back(clan);
        }
        delivery.send(&self.clans, peer, now, rate);
    }

    pub(super) fn send_symbols(&mut self, now: Instant, rate: usize) {
        for (id, delivery) in &mut self.symbols {
            if !delivery.queue.is_empty()
                && let Some(peer) = self.online.get(id)
            {
                delivery.send(&self.clans, peer, now, rate);
            }
        }
    }
}

impl Delivery {
    fn send(&mut self, clans: &BTreeMap<u32, Group>, peer: &ZoneSession, now: Instant, rate: usize) {
        self.sent.retain(|sent| now.duration_since(*sent) < WINDOW);
        self.recent.retain(|_, sent| now.duration_since(*sent) < RETAIN);
        while self.sent.len() < rate {
            let Some(clan) = self.queue.pop_front() else { break };
            let symbol = clans
                .get(&clan)
                .map(|group| &group.record.symbol)
                .filter(|symbol| symbol.version != 0);
            let message = cs_proto::ClanSymbol {
                clan,
                version: symbol.map_or(0, |symbol| symbol.version),
                width: symbol.map_or(0, |symbol| symbol.width),
                height: symbol.map_or(0, |symbol| symbol.height),
                pixels: symbol.map_or_else(Vec::new, |symbol| symbol.pixels.clone()),
            };
            if !peer.send_clan(ServerMessage::ClanSymbol(message)) {
                break;
            }
            self.sent.push_back(now);
            self.recent.insert(clan, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use cs_profile::{MANIFEST_ID, MemorySource, engine};

    use super::*;

    fn settings(social: &str) -> Settings {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='symbol_test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['social']",
            )
            .with("profile/social.toml", social);
        let profile = Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
        .unwrap();
        Settings::load(&profile)
    }

    /// REF-020A (Q-1806): a seeded symbol is the profile's size, version 1, with no setter or time, and its pixels
    /// normalized as an upload's are; another size is refused with the reason.
    #[test]
    fn q1806_seeded_symbol_is_version_one_of_the_profile_size() {
        let packed = settings("[clans.symbol]\nsize = [8, 8]\npixel_format = 'a1r5g5b5'\n");
        let mut pixels = [17, 47, 127, 128].repeat(64);
        pixels[..4].copy_from_slice(&[255, 241, 192, 127]);
        let symbol = packed.seed(8, 8, pixels).unwrap();
        assert_eq!(
            (
                symbol.version,
                symbol.width,
                symbol.height,
                symbol.setter,
                symbol.time
            ),
            (1, 8, 8, None, None)
        );
        assert_eq!(symbol.pixels[..8], [0, 0, 0, 0, 16, 41, 123, 255]);
        assert_eq!(
            packed.seed(16, 8, vec![0; 16 * 8 * 4]).unwrap_err(),
            "clan symbol is 16 × 8; clans.symbol.size is 8 × 8"
        );
        // The default profile: 32 × 32 RGBA, stored as given.
        let rgba = settings("");
        let pixels = [1, 2, 3, 4].repeat(32 * 32);
        assert_eq!(rgba.seed(32, 32, pixels.clone()).unwrap().pixels, pixels);
        assert!(rgba.seed(8, 8, vec![0; 8 * 8 * 4]).is_err());
    }
}

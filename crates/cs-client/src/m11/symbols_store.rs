//! CSC-081 and CSC-082: share pixels across users and track requests by clan and version.

use std::{collections::BTreeMap, path::Path};

use super::cache::{Cache, Pixels};

const RETRIES: u8 = 5;
const RETRY_SECONDS: f64 = 30.0;

#[derive(Debug, Default)]
pub(super) struct Store {
    cache: Option<Cache>,
    clans: BTreeMap<u32, Clan>,
    serial: u64,
    pub last_send: Option<f64>,
    previous_frame: Option<f64>,
}

#[derive(Debug, Default)]
struct Clan {
    advertised: u16,
    version: u16,
    none: bool,
    attempts: u8,
    sent: Option<f64>,
    pending: bool,
    loaded: Option<Resident>,
}

#[derive(Debug)]
struct Resident {
    id: String,
    generation: u64,
    pixels: Pixels,
    used: Option<f64>,
    loaded_at: f64,
}

impl Store {
    pub fn reset(&mut self) {
        let serial = self.serial;
        *self = Self {
            serial,
            ..Self::default()
        };
    }

    pub fn cleared(&self, clan: u32) -> bool {
        self.clans.get(&clan).is_some_and(|clan| clan.none)
    }

    pub fn set_cache(&mut self, realm: &Path, world: u16, max: usize) {
        self.cache = Some(Cache::new(realm, world, max));
    }

    /// Tags and own clan updates can reopen a clan cleared by an authoritative reply.
    pub fn advertise(&mut self, id: u32, version: u16, live: bool, size: [u8; 2]) {
        if id == 0 || version == 0 {
            return;
        }
        let clan = self.clans.entry(id).or_default();
        if clan.none && !live {
            return;
        }
        if !clan.none && (clan.advertised == version || clan.version == version) {
            return;
        }
        *clan = Clan {
            advertised: version,
            version,
            pending: self
                .cache
                .as_ref()
                .and_then(|cache| cache.load(id, version, size))
                .is_none(),
            ..Clan::default()
        };
    }

    pub fn batch(&self, now: f64, reserved: Option<u32>) -> Vec<u32> {
        self.clans
            .iter()
            .filter(|&(&id, clan)| {
                reserved != Some(id)
                    && clan.pending
                    && clan.attempts <= RETRIES
                    && clan.sent.is_none_or(|sent| now >= sent + RETRY_SECONDS)
            })
            .map(|(&id, _)| id)
            .take(32)
            .collect()
    }

    pub fn sent(&mut self, batch: &[u32], now: f64) {
        self.last_send = Some(now);
        for id in batch {
            if let Some(clan) = self.clans.get_mut(id) {
                clan.attempts += 1;
                clan.sent = Some(now);
            }
        }
    }

    pub fn receive(&mut self, id: u32, version: u16, pixels: Pixels, now: f64) {
        if id == 0 {
            return;
        }
        if let Some(cache) = &self.cache {
            if version == 0 {
                cache.remove_versions(id, None);
            } else if let Err(error) = cache.store(id, version, &pixels) {
                tracing::warn!(%error, clan = id, "could not cache clan symbol");
            }
        }
        let clan = self.clans.entry(id).or_default();
        let was_used = clan.loaded.as_ref().and_then(|image| image.used);
        clan.version = version;
        clan.none = version == 0;
        clan.attempts = 0;
        clan.sent = None;
        clan.pending = false;
        clan.loaded = (version > 0).then(|| {
            self.serial = self.serial.wrapping_add(1);
            Resident {
                id: crate::m11::symbols::texture_id(id),
                generation: self.serial,
                pixels,
                used: was_used,
                loaded_at: now,
            }
        });
    }

    pub fn texture(&mut self, id: u32, version: u16, size: [u8; 2], now: f64) -> Option<String> {
        if version == 0 {
            return None;
        }
        let clan = self.clans.get_mut(&id)?;
        if clan.none {
            return None;
        }
        if clan.loaded.is_none() && !clan.pending {
            if let Some(pixels) = self
                .cache
                .as_ref()
                .and_then(|cache| cache.load(id, clan.version, size))
            {
                self.serial = self.serial.wrapping_add(1);
                clan.loaded = Some(Resident {
                    id: crate::m11::symbols::texture_id(id),
                    generation: self.serial,
                    pixels,
                    used: None,
                    loaded_at: now,
                });
            } else {
                clan.pending = true;
            }
        }
        let image = clan.loaded.as_mut()?;
        image.used = Some(now);
        Some(image.id.clone())
    }

    pub fn expire(&mut self, now: f64, linger: f64) {
        let previous = self.previous_frame.replace(now).unwrap_or(now);
        for clan in self.clans.values_mut() {
            if clan.loaded.as_ref().is_some_and(|image| {
                image.used.is_none_or(|used| used < previous)
                    && now > image.used.unwrap_or(image.loaded_at) + linger
            }) {
                clan.loaded = None;
            }
        }
    }

    pub fn resident(&self) -> impl Iterator<Item = (&str, u64, &Pixels, bool)> {
        self.clans.values().filter_map(|clan| {
            let image = clan.loaded.as_ref()?;
            Some((
                image.id.as_str(),
                image.generation,
                &image.pixels,
                image.used.is_some(),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // T-CSC-07: all draw sites renew the same image until the last user leaves.
    #[test]
    fn t_csc_07_shared_residency_and_clear() {
        let [w, h] = [8, 8];
        let mut store = Store::default();
        store.advertise(7, 1, true, [w, h]);
        let image = |channel| Pixels {
            size: [w, h],
            rgba: [channel, 2, 3, 255].repeat(64),
        };
        store.receive(7, 1, image(10), 1.0);
        let first = store.texture(7, 1, [w, h], 1.0).unwrap();
        let second = store.texture(7, 1, [w, h], 2.0).unwrap();
        assert_eq!(first, second);
        assert_eq!(store.resident().count(), 1);
        store.expire(4.0, 3.0);
        assert_eq!(store.resident().count(), 1);
        store.expire(5.1, 3.0);
        assert_eq!(store.resident().count(), 0);
        store.receive(7, 2, image(20), 6.0);
        assert_eq!(store.texture(7, 1, [w, h], 6.0).unwrap(), first);
        assert_eq!(store.resident().next().unwrap().2.rgba[0], 20);
        store.receive(7, 0, image(0), 7.0);
        store.advertise(7, 1, false, [w, h]);
        assert!(store.batch(7.0, None).is_empty());
        assert!(store.texture(7, 1, [w, h], 7.0).is_none());
        store.advertise(7, 1, true, [w, h]);
        assert_eq!(store.batch(7.0, None), [7]);
    }
}

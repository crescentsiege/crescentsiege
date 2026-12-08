use std::collections::VecDeque;

use cs_formats::zone::Light;
use cs_profile::{
    Profile,
    engine::zone::{DEFAULT_LIGHT_RANGE, DEFAULT_LIGHT_SLOTS, LIGHT_RANGE, LIGHT_SLOTS},
};

#[derive(Debug)]
pub struct LightSlots<'a> {
    lights: &'a [Light],
    slots: Vec<Option<usize>>,
    waiting: VecDeque<usize>,
    range: f32,
}

impl<'a> LightSlots<'a> {
    pub fn new(lights: &'a [Light], count: u16, range: f32) -> Self {
        Self {
            lights,
            slots: vec![None; usize::from(count)],
            waiting: (0..lights.len()).collect(),
            range,
        }
    }

    pub fn from_profile(lights: &'a [Light], profile: &Profile) -> Self {
        let count = profile
            .int(LIGHT_SLOTS)
            .and_then(|v| u16::try_from(v).ok())
            .unwrap_or(DEFAULT_LIGHT_SLOTS);
        let range = profile
            .float(LIGHT_RANGE)
            .map_or(DEFAULT_LIGHT_RANGE, |v| v as f32);
        Self::new(lights, count, range)
    }

    /// Appends released lights in slot order, then fills vacancies from the waiting queue.
    pub fn update(&mut self, [cx, _, cz]: [f32; 3]) {
        let near = |light: &Light| {
            let [x, _, z] = light.position;
            (x - cx).abs() < self.range && (z - cz).abs() < self.range
        };
        for slot in &mut self.slots {
            if let Some(index) = *slot
                && self.lights.get(index).is_none_or(|light| !near(light))
            {
                *slot = None;
                self.waiting.push_back(index);
            }
        }
        let mut free = self.slots.iter_mut().filter(|slot| slot.is_none());
        let mut next = free.next();
        if next.is_some() {
            self.waiting.retain(|&index| {
                if self.lights.get(index).is_some_and(near)
                    && let Some(slot) = next.take()
                {
                    *slot = Some(index);
                    next = free.next();
                    false
                } else {
                    true
                }
            });
        }
    }

    pub fn indices(&self) -> &[Option<usize>] {
        &self.slots
    }

    pub fn lights(&self) -> impl ExactSizeIterator<Item = Option<&Light>> {
        self.slots
            .iter()
            .map(|slot| slot.and_then(|index| self.lights.get(index)))
    }
}

//! Q-2023 (REF-030): a developer diagnostic of what the world's loads did by each replay step.
//!
//! In a replay on its virtual clock with `CS_CAPTURE_LOG=replay_sync=debug`, the end of each world update logs one line
//! for each change it sees since the last: a look drawn for an entity (its look, model, clips, animation frame and
//! effect clocks), a clip or upper clip changing, as an idle variant does, an entity's effects starting or ending, its
//! size changing, the world's effect instances, the target marker's selection and placement, the texture and mesh
//! caches' counts, and each texture or mesh that failed. Each line starts with the replay's step and the front's time,
//! and holds nothing that changes run to run but the loads themselves (no addresses, no wall time), so two runs' logs
//! can be compared line by line for the first difference.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicU64, Ordering},
};

use cs_render::resources::CacheCounts;

/// The log target, the replay step log's own.
const TARGET: &str = "replay_sync";

/// The replay step the client is at, as the replay set it before the step (0 outside a replay).
static STEP: AtomicU64 = AtomicU64::new(0);

/// Sets the replay step the following lines are logged for.
pub(crate) fn set_step(step: u64) {
    STEP.store(step, Ordering::Relaxed);
}

/// The replay step the client is at (0 outside a replay), for other developer traces' lines.
pub(crate) fn step() -> u64 {
    STEP.load(Ordering::Relaxed)
}

/// Whether the diagnostic is wanted: nothing is gathered otherwise. Only a replay on its virtual clock asks, through
/// the console log's single filter: with per-layer filters, asking without logging leaves the thread's next event
/// skipped by the layers that declined.
pub(crate) fn enabled() -> bool {
    tracing::enabled!(target: TARGET, tracing::Level::DEBUG)
}

/// What an entity's look shows at the end of an update.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Drawn {
    /// No character is drawn for it.
    Nothing,
    /// The scene's placeholder character is drawn while its look loads.
    Placeholder,
    /// Its look is drawn.
    Look {
        clip: usize,
        upper: Option<usize>,
        /// The main clip's frame and completed loops.
        frame: (f32, u64),
        /// The clocks of the effects its attached effect plugs show.
        effect_clocks: Vec<f32>,
        /// Its live effect instances.
        effects: usize,
    },
}

impl Drawn {
    /// What a change is told by: the frame and effect clocks move every update, so only the rest is compared.
    /// Nothing, a placeholder or a look; and a look's clip, upper clip, effect plug count and live effects.
    fn key(&self) -> [Option<usize>; 5] {
        match self {
            Self::Nothing => [Some(0), None, None, None, None],
            Self::Placeholder => [Some(1), None, None, None, None],
            Self::Look {
                clip,
                upper,
                effect_clocks,
                effects,
                ..
            } => [
                Some(2),
                Some(*clip),
                *upper,
                Some(effect_clocks.len()),
                Some(*effects),
            ],
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Nothing => "nothing".into(),
            Self::Placeholder => "placeholder".into(),
            Self::Look {
                clip,
                upper,
                frame,
                effect_clocks,
                effects,
            } => {
                let clocks: Vec<_> = effect_clocks.iter().map(|clock| format!("{clock:.3}")).collect();
                format!(
                    "look clip {clip} upper {upper:?} frame {:.3} loops {} effects {effects} clocks [{}]",
                    frame.0,
                    frame.1,
                    clocks.join(", ")
                )
            }
        }
    }
}

/// One entity at the end of an update.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EntityView {
    pub id: u32,
    pub kind: String,
    pub template: u32,
    pub look: Option<u32>,
    pub model: Option<String>,
    /// Its radius and height, which the target marker is scaled by.
    pub size: (f32, f32),
    pub drawn: Drawn,
}

impl EntityView {
    fn header(&self) -> String {
        format!(
            "entity {} {} template {} look {:?} model {:?}",
            self.id, self.kind, self.template, self.look, self.model
        )
    }
}

/// The world at the end of an update, as the diagnostic sees it.
#[derive(Debug, Default)]
pub(crate) struct Snapshot {
    /// The front's time in seconds.
    pub now: f64,
    /// The texture cache's counts and the work it has pending.
    pub textures: (CacheCounts, usize),
    pub meshes: CacheCounts,
    /// The textures and meshes that failed.
    pub failed: Vec<String>,
    pub entities: Vec<EntityView>,
    /// The world's live effect instances and the requests its limit refused.
    pub effects: (usize, u64),
    /// The target marker's selection, start and placement, if it shows one.
    pub target: Option<String>,
}

/// The last update's view, against which the next is told.
#[derive(Debug, Default)]
pub(crate) struct LoadLog {
    /// Loading, ready, failed and pending.
    textures: Option<[usize; 4]>,
    /// Loading, ready and failed.
    meshes: Option<[usize; 3]>,
    failed: BTreeSet<String>,
    entities: BTreeMap<u32, EntityView>,
    effects: Option<(usize, u64)>,
    target: Option<String>,
}

impl LoadLog {
    /// Logs, at the replay's current step, what changed since the last update.
    pub(crate) fn log(&mut self, snapshot: Snapshot) {
        let step = STEP.load(Ordering::Relaxed);
        let at = snapshot.now * 1000.0;
        for line in self.observe(snapshot) {
            tracing::debug!(target: TARGET, "step {step} at {at:.0} ms load: {line}");
        }
    }

    /// The lines for what changed since the last update, in a fixed order: caches, failures, entities by ID, world
    /// effects, then the target marker.
    pub(crate) fn observe(&mut self, snapshot: Snapshot) -> Vec<String> {
        let mut lines = Vec::new();
        let (cached, pending) = &snapshot.textures;
        let textures = [cached.loading, cached.ready, cached.failed, *pending];
        if self.textures != Some(textures) {
            let [loading, ready, failed, pending] = textures;
            lines.push(format!(
                "textures loading {loading} ready {ready} failed {failed} pending {pending}"
            ));
            self.textures = Some(textures);
        }
        let meshes = &snapshot.meshes;
        let meshes = [meshes.loading, meshes.ready, meshes.failed];
        if self.meshes != Some(meshes) {
            let [loading, ready, failed] = meshes;
            lines.push(format!("meshes loading {loading} ready {ready} failed {failed}"));
            self.meshes = Some(meshes);
        }
        let failed: BTreeSet<_> = snapshot.failed.into_iter().collect();
        for id in failed.difference(&self.failed) {
            lines.push(format!("failed {id}"));
        }
        self.failed = failed;
        let mut entities = BTreeMap::new();
        for entity in snapshot.entities {
            match self.entities.get(&entity.id) {
                None => lines.push(format!(
                    "{} seen size {:.3}/{:.3} {}",
                    entity.header(),
                    entity.size.0,
                    entity.size.1,
                    entity.drawn.describe()
                )),
                Some(last) => {
                    if (last.look.as_ref(), last.model.as_ref())
                        != (entity.look.as_ref(), entity.model.as_ref())
                    {
                        lines.push(format!("{} look changed", entity.header()));
                    }
                    if last.size != entity.size {
                        lines.push(format!(
                            "entity {} size {:.3}/{:.3}",
                            entity.id, entity.size.0, entity.size.1
                        ));
                    }
                    if last.drawn.key() != entity.drawn.key() {
                        lines.push(format!("entity {} drawn {}", entity.id, entity.drawn.describe()));
                    }
                }
            }
            entities.insert(entity.id, entity);
        }
        for id in self.entities.keys().filter(|id| !entities.contains_key(id)) {
            lines.push(format!("entity {id} gone"));
        }
        self.entities = entities;
        if self.effects != Some(snapshot.effects) {
            lines.push(format!(
                "world effects live {} refused {}",
                snapshot.effects.0, snapshot.effects.1
            ));
            self.effects = Some(snapshot.effects);
        }
        if self.target != snapshot.target {
            lines.push(format!("target {}", snapshot.target.as_deref().unwrap_or("none")));
            self.target = snapshot.target;
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn npc(drawn: Drawn) -> EntityView {
        EntityView {
            id: 7,
            kind: "Npc".into(),
            template: 3,
            look: Some(1),
            model: None,
            size: (0.5, 1.8),
            drawn,
        }
    }

    fn look(clip: usize, frame: f32) -> Drawn {
        Drawn::Look {
            clip,
            upper: None,
            frame: (frame, 0),
            effect_clocks: vec![frame],
            effects: 1,
        }
    }

    fn snapshot(entities: Vec<EntityView>) -> Snapshot {
        Snapshot {
            now: 1.0,
            entities,
            ..Snapshot::default()
        }
    }

    /// Q-2023 (REF-030): the diagnostic tells a look's install, with its frame and effect clocks, and a clip change,
    /// as an idle variant makes, but not the frame and clocks moving on alone; and the same updates give the same
    /// lines, with nothing in them that changes run to run.
    #[test]
    fn ref_q2023_the_load_log_tells_installs_and_clip_changes_but_not_the_clocks_moving_on() {
        let run = || {
            let mut log = LoadLog::default();
            let mut lines = Vec::new();
            for (step, drawn) in [Drawn::Placeholder, look(0, 0.0), look(0, 0.25), look(2, 0.5)]
                .into_iter()
                .enumerate()
            {
                for line in log.observe(snapshot(vec![npc(drawn)])) {
                    lines.push(format!("{step}: {line}"));
                }
            }
            lines.extend(log.observe(snapshot(Vec::new())));
            lines
        };
        let lines = run();
        assert_eq!(
            lines,
            [
                "0: textures loading 0 ready 0 failed 0 pending 0",
                "0: meshes loading 0 ready 0 failed 0",
                "0: entity 7 Npc template 3 look Some(1) model None seen size 0.500/1.800 placeholder",
                "0: world effects live 0 refused 0",
                "1: entity 7 drawn look clip 0 upper None frame 0.000 loops 0 effects 1 clocks [0.000]",
                "3: entity 7 drawn look clip 2 upper None frame 0.500 loops 0 effects 1 clocks [0.500]",
                "entity 7 gone",
            ]
        );
        assert_eq!(run(), lines);
    }

    /// Q-2023 (REF-030): cache counts, a failure, a size change and the target marker are each told once, when they
    /// change.
    #[test]
    fn ref_q2023_the_load_log_tells_cache_failure_size_and_target_changes_once() {
        let mut log = LoadLog::default();
        let mut first = snapshot(vec![npc(Drawn::Nothing)]);
        first.textures.0.loading = 2;
        log.observe(first);
        let mut next = snapshot(vec![EntityView {
            size: (0.6, 1.8),
            ..npc(Drawn::Nothing)
        }]);
        next.textures.0.ready = 2;
        next.failed = vec!["textures/missing.ktx2".into()];
        next.target = Some("Entity(7)".into());
        let changed = |next: &Snapshot| Snapshot {
            now: next.now,
            textures: next.textures,
            meshes: next.meshes,
            failed: next.failed.clone(),
            entities: next.entities.clone(),
            effects: next.effects,
            target: next.target.clone(),
        };
        assert_eq!(
            log.observe(changed(&next)),
            [
                "textures loading 0 ready 2 failed 0 pending 0",
                "failed textures/missing.ktx2",
                "entity 7 size 0.600/1.800",
                "target Entity(7)",
            ]
        );
        assert!(log.observe(next).is_empty());
    }
}

//! Effect assets read and parsed on the host's worker pool (ENG-041, ENG-042, ENG-067).
//!
//! An effect row without `preload` loads on first use as a `high` task. A bundle's task reads and parses the bundle
//! and the shape files of its mesh parts and particle emitters; a character's effect plug or weapon glow is read
//! and parsed the same way, and the bundles it names load next. Each answers through a channel that the frame
//! thread polls; the frame thread then only requests the bundles' meshes and textures, which load and upload on
//! their own (REN-003).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, mpsc},
};

use cs_formats::{
    effect::{self, Effect, EffectPlug, Glow, PartKind},
    shape::ShapeAsset,
};
use cs_pack_core::{AssetKind, Resolver};
use cs_profile::{EffectiveTables, ProfileSource};
use cs_world::effects::table::{EffectAsset, PreloadedEffects, read_asset};

use crate::{
    assets::{Result, check_kind, read_kind},
    tasks::{Next, Owner, Stage, Task, TaskClass, TaskSender},
};

/// The owner of effect loads in the pool (ENG-043).
pub(super) const OWNER: Owner = Owner("world effects");

/// Where a load reads the bundle: the release, or in tests a reader that records each read.
pub(super) type Source = Arc<dyn ProfileSource + Send + Sync>;

/// The kinds of effect asset a load reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Bundle,
    /// A character's effect plug (`.cseffectplug`).
    Plug,
    /// A weapon glow (`.csglow`), named by an effect row.
    Glow,
}

/// What one load read and parsed.
#[derive(Debug)]
pub(super) enum Loaded {
    Bundle(LoadedBundle),
    Plug(Arc<EffectPlug>),
    Glow(Arc<Glow>),
}

/// A bundle, and the shapes of its parts that were not yet known when it was queued.
#[derive(Debug)]
pub(super) struct LoadedBundle {
    pub(super) effect: Arc<Effect>,
    pub(super) meshes: BTreeMap<String, ShapeAsset>,
    pub(super) emitters: BTreeMap<String, Arc<ShapeAsset>>,
}

/// The shapes a scene already holds, which a load need not read again.
#[derive(Debug, Default, Clone)]
pub(super) struct KnownShapes {
    pub(super) meshes: BTreeSet<String>,
    pub(super) emitters: BTreeSet<String>,
}

/// The effect loads of a hosted scene, by bundle asset ID.
pub(super) struct EffectTasks {
    tasks: TaskSender,
    source: Source,
    resolver: Arc<Resolver>,
    loads: BTreeMap<String, mpsc::Receiver<Result<Loaded>>>,
}

impl std::fmt::Debug for EffectTasks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EffectTasks")
            .field("tasks", &self.tasks)
            .field("loads", &self.loads.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl EffectTasks {
    pub(super) fn new(tasks: TaskSender, source: Source, resolver: Arc<Resolver>) -> Self {
        Self {
            tasks,
            source,
            resolver,
            loads: BTreeMap::new(),
        }
    }

    pub(super) fn is_loading(&self, asset: &str) -> bool {
        self.loads.contains_key(asset)
    }

    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(super) fn is_loading_any(&self) -> bool {
        !self.loads.is_empty()
    }

    /// Queues the load of `asset` as a `high` task (ENG-067), unless it is already loading. A refused submission
    /// (ENG-047) is the load's failure.
    pub(super) fn submit(&mut self, asset: &str, kind: Kind, known: KnownShapes) -> Result<()> {
        if self.loads.contains_key(asset) {
            return Ok(());
        }
        let (send, receive) = mpsc::sync_channel(1);
        let (source, resolver, id) = (
            Arc::clone(&self.source),
            Arc::clone(&self.resolver),
            asset.to_owned(),
        );
        let stage = Stage::new(move || {
            let loaded = match kind {
                Kind::Bundle => load(source.as_ref(), &resolver, &id, &known).map(Loaded::Bundle),
                Kind::Plug => load_plug(source.as_ref(), &resolver, &id).map(Loaded::Plug),
                Kind::Glow => match read_effect(source.as_ref(), &resolver, &id) {
                    Ok(EffectAsset::Glow(glow)) => Ok(Loaded::Glow(glow)),
                    Ok(EffectAsset::Bundle(_)) => Err(format!("{id} is an effect bundle, not a glow").into()),
                    Err(error) => Err(error),
                },
            };
            let _ = send.send(loaded);
            Next::done(())
        });
        self.tasks.submit(Task::new(
            OWNER,
            TaskClass::High,
            format!("effect {asset}"),
            stage,
        ))?;
        self.loads.insert(asset.to_owned(), receive);
        Ok(())
    }

    /// Takes the finished loads without waiting for running ones. A task that ended without an answer, because it
    /// panicked or the pool dropped it at quit, gives an `internal` error (ENG-049).
    pub(super) fn finished(&mut self) -> Vec<(String, Result<Loaded>)> {
        let mut done = Vec::new();
        self.loads.retain(|asset, task| {
            let result = match task.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return true,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err("internal: the effect load task ended without a result".into())
                }
            };
            done.push((asset.clone(), result));
            false
        });
        done
    }
}

/// The largest effect plug descriptor read.
const MAX_PLUG_BYTES: usize = effect::MAX_DESCRIPTOR_BYTES;

/// Reads and parses a character's effect plug, on a worker thread. Like the synchronous path's read
/// ([`crate::assets::Assets::read`]) it first checks that the release declares the plug an `effect` asset: one of
/// another kind fails (ENG-055 `kind`, ENG-056) without being read.
fn load_plug(source: &dyn ProfileSource, resolver: &Resolver, asset: &str) -> Result<Arc<EffectPlug>> {
    check_kind(resolver, &asset.parse()?, AssetKind::Effect)?;
    let bytes = source.read(asset, MAX_PLUG_BYTES)?;
    Ok(Arc::new(effect::plug::parse(asset, &bytes)?))
}

/// Reads and parses a bundle or glow after the same kind check as [`load_plug`].
fn read_effect(source: &dyn ProfileSource, resolver: &Resolver, asset: &str) -> Result<EffectAsset> {
    check_kind(resolver, &asset.parse()?, AssetKind::Effect)?;
    Ok(read_asset(source, asset)?)
}

/// Reads and parses a bundle and its parts' unknown shapes, on a worker thread.
fn load(
    source: &dyn ProfileSource,
    resolver: &Resolver,
    asset: &str,
    known: &KnownShapes,
) -> Result<LoadedBundle> {
    let EffectAsset::Bundle(effect) = read_effect(source, resolver, asset)? else {
        return Err(format!("{asset} is a glow, not an effect bundle").into());
    };
    let shape = |id: &str| -> Result<ShapeAsset> {
        Ok(ShapeAsset::from_slice(&read_kind(
            resolver,
            &id.parse()?,
            AssetKind::Mesh,
        )?)?)
    };
    let mut meshes = BTreeMap::new();
    let mut emitters = BTreeMap::new();
    for part in &effect.parts {
        match &part.kind {
            PartKind::Mesh(mesh)
                if !known.meshes.contains(&mesh.shape) && !meshes.contains_key(&mesh.shape) =>
            {
                meshes.insert(mesh.shape.clone(), shape(&mesh.shape)?);
            }
            PartKind::Particle(particle) => {
                if let Some(id) = &particle.emitter_shape
                    && !known.emitters.contains(id)
                    && !emitters.contains_key(id)
                {
                    emitters.insert(id.clone(), Arc::new(shape(id)?));
                }
            }
            _ => {}
        }
    }
    Ok(LoadedBundle {
        effect,
        meshes,
        emitters,
    })
}

/// FXR-100's preloaded effects with the shapes of their bundles' parts, read and parsed by one task.
#[derive(Debug)]
pub(super) struct PreloadedSet {
    pub(super) effects: PreloadedEffects,
    /// The shapes of the preloaded bundles' mesh parts.
    pub(super) meshes: BTreeMap<String, ShapeAsset>,
    /// The shapes of the preloaded bundles' particle emitters.
    pub(super) emitters: BTreeMap<String, Arc<ShapeAsset>>,
    /// Preloaded bundles one of whose shapes failed, with the error: they have no visual.
    pub(super) failed: BTreeMap<String, String>,
}

impl PreloadedSet {
    /// A preloaded bundle, with the shapes of its parts that `known` lacks.
    pub(super) fn bundle(&self, asset: &str, known: &KnownShapes) -> Option<LoadedBundle> {
        if self.failed.contains_key(asset) {
            return None;
        }
        let effect = match self.effects.assets().find(|(id, _)| *id == asset)? {
            (_, EffectAsset::Bundle(effect)) => Arc::clone(effect),
            (_, EffectAsset::Glow(_)) => return None,
        };
        let mut meshes = BTreeMap::new();
        let mut emitters = BTreeMap::new();
        for part in &effect.parts {
            match &part.kind {
                PartKind::Mesh(mesh) if !known.meshes.contains(&mesh.shape) => {
                    if let Some(shape) = self.meshes.get(&mesh.shape) {
                        meshes.insert(mesh.shape.clone(), shape.clone());
                    }
                }
                PartKind::Particle(particle) => {
                    if let Some(id) = &particle.emitter_shape
                        && !known.emitters.contains(id)
                        && let Some(shape) = self.emitters.get(id)
                    {
                        emitters.insert(id.clone(), Arc::clone(shape));
                    }
                }
                _ => {}
            }
        }
        Some(LoadedBundle {
            effect,
            meshes,
            emitters,
        })
    }
}

/// Queues the preload of FXR-100's `preload` rows as one `blocking` task (ENG-067, phase `effects`): the effect
/// table, each row's bundle or glow once, and the shapes of the bundles' parts. The table must open; an asset or
/// shape that fails is kept with its error.
pub(super) fn submit_preload(
    tasks: &TaskSender,
    tables: EffectiveTables,
    source: Source,
    resolver: Arc<Resolver>,
) -> Result<mpsc::Receiver<Result<PreloadedSet>>> {
    let (send, receive) = mpsc::sync_channel(1);
    let stage = Stage::new(move || {
        let _ = send.send(preload(&tables, source.as_ref(), &resolver));
        Next::done(())
    });
    tasks.submit(Task::new(OWNER, TaskClass::Blocking, "preloaded effects", stage))?;
    Ok(receive)
}

fn preload(
    tables: &EffectiveTables,
    source: &dyn ProfileSource,
    resolver: &Resolver,
) -> Result<PreloadedSet> {
    let effects = PreloadedEffects::load(tables, source)?;
    let shape = |id: &str| -> Result<ShapeAsset> {
        Ok(ShapeAsset::from_slice(&read_kind(
            resolver,
            &id.parse()?,
            AssetKind::Mesh,
        )?)?)
    };
    let mut meshes = BTreeMap::new();
    let mut emitters = BTreeMap::new();
    let mut failed = BTreeMap::new();
    let mut failed_shapes = BTreeMap::new();
    for (asset, loaded) in effects.assets() {
        let EffectAsset::Bundle(effect) = loaded else {
            continue;
        };
        for part in &effect.parts {
            let (id, emitter) = match &part.kind {
                PartKind::Mesh(mesh) => (&mesh.shape, false),
                PartKind::Particle(particle) => match &particle.emitter_shape {
                    Some(id) => (id, true),
                    None => continue,
                },
                _ => continue,
            };
            if meshes.contains_key(id) && !emitter || emitters.contains_key(id) && emitter {
                continue;
            }
            if let Some(error) = failed_shapes.get(id) {
                failed.insert(asset.to_owned(), format!("{id}: {error}"));
                continue;
            }
            match shape(id) {
                Ok(shape) if emitter => {
                    emitters.insert(id.clone(), Arc::new(shape));
                }
                Ok(shape) => {
                    meshes.insert(id.clone(), shape);
                }
                Err(error) => {
                    failed.insert(asset.to_owned(), format!("{id}: {error}"));
                    failed_shapes.insert(id.clone(), error.to_string());
                }
            }
        }
    }
    Ok(PreloadedSet {
        effects,
        meshes,
        emitters,
        failed,
    })
}

//! The compiled effect table and its world-lifetime asset cache (FXR-100, FXR-101).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cs_formats::effect::{self, BUNDLE_SUFFIX, Effect, GLOW_SUFFIX, Glow, MAX_DESCRIPTOR_BYTES};
use cs_formats::table::{BindError, Table};
use cs_profile::{EffectiveTables, ProfileSource, SourceError, TableOpenError, engine::looks};

pub const EFFECTS: &str = "effects";
const MAX_BUNDLE_BYTES: usize = 256 * 1024 * 1024; // Default package asset bound (PKG-073).

mod columns {
    use cs_formats::{
        table::{Elems, Nullable, Str},
        typed_table,
    };

    typed_table! {
        pub struct Rows => EffectRow {
            id: u32 = "id",
            label: Str = "label",
            effect: Nullable<Str> = "effect",
            sound: Nullable<u32> = "sound",
            line_length: f32 = "line_length",
            line_head: Elems<u8> = "line_head",
            line_tail: Elems<u8> = "line_tail",
            preload: bool = "preload",
        }
    }
}

pub use columns::EffectRow;

#[derive(Debug, thiserror::Error)]
pub enum EffectTableError {
    #[error(transparent)]
    Open(#[from] TableOpenError),
    #[error("effects: {0}")]
    Columns(#[from] BindError),
    #[error("{0}")]
    Rows(String),
    #[error("unknown effect ID {0}")]
    UnknownId(u32),
    #[error("effect ID {id} names glow {asset:?}")]
    RequestGlow { id: u32, asset: String },
    #[error("tables/effects.cstbl: row key {id}, column effect: expected a bundle or glow, found {asset:?}")]
    AssetKind { id: u32, asset: String },
    #[error(transparent)]
    Read(#[from] SourceError),
    #[error("effect bundle {asset:?}: {source}")]
    Bundle { asset: String, source: effect::Error },
    #[error(transparent)]
    Glow(#[from] effect::DescriptorError),
}

#[derive(Debug)]
pub struct EffectTable(columns::Rows);

impl EffectTable {
    pub fn open(tables: &EffectiveTables, bytes: &[u8]) -> Result<Self, EffectTableError> {
        Self::bind(tables.open(EFFECTS, bytes)?)
    }

    pub fn open_from(tables: &EffectiveTables, source: &dyn ProfileSource) -> Result<Self, EffectTableError> {
        Self::bind(tables.open_from(source, EFFECTS)?)
    }

    fn bind(table: Table) -> Result<Self, EffectTableError> {
        looks::validate_table(EFFECTS, &table).map_err(EffectTableError::Rows)?;
        let rows = columns::Rows::bind(table)?;
        for row in rows.iter() {
            if let Some(asset) = row.effect
                && !asset.ends_with(BUNDLE_SUFFIX)
                && !asset.ends_with(GLOW_SUFFIX)
            {
                return Err(EffectTableError::AssetKind {
                    id: row.id,
                    asset: asset.to_owned(),
                });
            }
        }
        Ok(Self(rows))
    }

    pub fn get(&self, id: u32) -> Option<EffectRow<'_>> {
        self.0.get(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = EffectRow<'_>> + '_ {
        self.0.iter()
    }
}

#[derive(Debug, Clone)]
pub enum EffectAsset {
    Bundle(Arc<Effect>),
    Glow(Arc<Glow>),
}

/// Opens the table and preloads marked assets at world start. Bundle and glow rows that
/// share an asset ID share the parsed asset. Other rows load their assets on first use.
///
/// A library made by [`Self::load_owned`] owns its source, so a scene can keep it for the life of its content
/// and parse the table once (FXR-100: each asset once).
pub struct EffectLibrary<'a> {
    table: Arc<EffectTable>,
    source: LibrarySource<'a>,
    assets: HashMap<String, EffectAsset>,
    /// Assets that failed to load elsewhere ([`Self::insert_failed`]): their rows have no visual (ENG-056).
    failed: HashSet<String>,
    refused_glows: HashSet<u32>,
}

impl std::fmt::Debug for EffectLibrary<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EffectLibrary")
            .field("rows", &self.table.0.len())
            .field("cached_assets", &self.assets.len())
            .finish_non_exhaustive()
    }
}

/// Where a library reads its assets: a borrowed source, or one it owns.
enum LibrarySource<'a> {
    Borrowed(&'a dyn ProfileSource),
    Owned(Box<dyn ProfileSource + 'a>),
}

impl LibrarySource<'_> {
    fn get(&self) -> &dyn ProfileSource {
        match self {
            Self::Borrowed(source) => *source,
            Self::Owned(source) => source.as_ref(),
        }
    }
}

impl<'a> EffectLibrary<'a> {
    pub fn load(tables: &EffectiveTables, source: &'a dyn ProfileSource) -> Result<Self, EffectTableError> {
        Self::load_from(tables, LibrarySource::Borrowed(source))
    }

    /// As [`Self::load`], keeping `source` for the assets loaded on first use.
    pub fn load_owned(
        tables: &EffectiveTables,
        source: impl ProfileSource + 'a,
    ) -> Result<Self, EffectTableError> {
        Self::load_from(tables, LibrarySource::Owned(Box::new(source)))
    }

    fn load_from(tables: &EffectiveTables, source: LibrarySource<'a>) -> Result<Self, EffectTableError> {
        let table = EffectTable::open_from(tables, source.get())?;
        let mut assets = HashMap::new();
        for asset in table
            .iter()
            .filter(|row| row.preload)
            .filter_map(|row| row.effect)
        {
            load_asset(source.get(), &mut assets, asset)?;
        }
        Ok(Self {
            table: Arc::new(table),
            source,
            assets,
            failed: HashSet::new(),
            refused_glows: HashSet::new(),
        })
    }

    /// A library whose table and `preload` assets were read and parsed beforehand ([`PreloadedEffects::load`]),
    /// keeping `source` for the assets loaded on first use. Preloaded assets that failed have no visual.
    pub fn from_preloaded(preloaded: &PreloadedEffects, source: impl ProfileSource + 'a) -> Self {
        Self {
            table: Arc::clone(&preloaded.table),
            source: LibrarySource::Owned(Box::new(source)),
            assets: preloaded.assets.clone(),
            failed: preloaded.failed.keys().cloned().collect(),
            refused_glows: HashSet::new(),
        }
    }

    pub fn table(&self) -> &EffectTable {
        &self.table
    }

    /// The asset with this ID when it is loaded, without reading it.
    pub fn cached_asset(&self, asset: &str) -> Option<&EffectAsset> {
        self.assets.get(asset)
    }

    /// Whether the asset is known to have failed ([`Self::insert_failed`]).
    pub fn is_failed(&self, asset: &str) -> bool {
        self.failed.contains(asset)
    }

    /// Adds an asset that was read and parsed elsewhere, for example on a worker thread with [`read_asset`]
    /// (ENG-042), so that later starts of its rows read nothing.
    pub fn insert_asset(&mut self, asset: &str, value: EffectAsset) {
        self.failed.remove(asset);
        self.assets.insert(asset.to_owned(), value);
    }

    /// Records an asset that failed to load elsewhere: its rows start without a visual, as a row with no asset
    /// does (ENG-056's stand-in), and their sounds still play.
    pub fn insert_failed(&mut self, asset: &str) {
        if !self.assets.contains_key(asset) {
            self.failed.insert(asset.to_owned());
        }
    }

    pub fn row_asset(&mut self, id: u32) -> Result<Option<EffectAsset>, EffectTableError> {
        let row = self.table.get(id).ok_or(EffectTableError::UnknownId(id))?;
        row.effect
            .filter(|asset| !self.failed.contains(*asset))
            .map(|asset| load_asset(self.source.get(), &mut self.assets, asset))
            .transpose()
    }

    pub(super) fn request_bundle(&mut self, id: u32) -> Result<Option<Arc<Effect>>, EffectTableError> {
        let row = self.table.get(id).ok_or(EffectTableError::UnknownId(id))?;
        let Some(asset) = row.effect.filter(|asset| !self.failed.contains(*asset)) else {
            return Ok(None);
        };
        // A glow may be used by equipment, but cannot be started as a request.
        if asset.ends_with(GLOW_SUFFIX) {
            if self.refused_glows.insert(id) {
                tracing::warn!(effect_id = id, asset, "glow refused as an effect request");
            }
            return Err(EffectTableError::RequestGlow {
                id,
                asset: asset.to_owned(),
            });
        }
        match load_asset(self.source.get(), &mut self.assets, asset)? {
            EffectAsset::Bundle(bundle) => Ok(Some(bundle)),
            EffectAsset::Glow(_) => Err(EffectTableError::RequestGlow {
                id,
                asset: asset.to_owned(),
            }),
        }
    }
}

fn load_asset(
    source: &dyn ProfileSource,
    assets: &mut HashMap<String, EffectAsset>,
    id: &str,
) -> Result<EffectAsset, EffectTableError> {
    if let Some(asset) = assets.get(id) {
        return Ok(asset.clone());
    }
    let asset = read_asset(source, id)?;
    assets.insert(id.to_owned(), asset.clone());
    Ok(asset)
}

/// The effect table and the assets of its `preload` rows (FXR-100), read and parsed together, each asset once,
/// before the world starts: a loading screen does it on a worker thread (ENG-067). An asset that fails does not
/// fail the others; it is kept with its error, and its rows have no visual (ENG-056).
#[derive(Debug, Clone)]
pub struct PreloadedEffects {
    table: Arc<EffectTable>,
    assets: HashMap<String, EffectAsset>,
    failed: HashMap<String, String>,
}

impl PreloadedEffects {
    /// Opens the table, which must succeed, and reads its `preload` rows' assets.
    pub fn load(tables: &EffectiveTables, source: &dyn ProfileSource) -> Result<Self, EffectTableError> {
        let table = EffectTable::open_from(tables, source)?;
        let mut assets = HashMap::new();
        let mut failed = HashMap::new();
        for asset in table
            .iter()
            .filter(|row| row.preload)
            .filter_map(|row| row.effect)
        {
            if assets.contains_key(asset) || failed.contains_key(asset) {
                continue;
            }
            match read_asset(source, asset) {
                Ok(loaded) => {
                    assets.insert(asset.to_owned(), loaded);
                }
                Err(error) => {
                    failed.insert(asset.to_owned(), error.to_string());
                }
            }
        }
        Ok(Self {
            table: Arc::new(table),
            assets,
            failed,
        })
    }

    pub fn table(&self) -> &EffectTable {
        &self.table
    }

    /// The preloaded assets, by asset ID.
    pub fn assets(&self) -> impl Iterator<Item = (&str, &EffectAsset)> {
        self.assets.iter().map(|(id, asset)| (id.as_str(), asset))
    }

    /// The `preload` assets that failed, with their errors.
    pub fn failed(&self) -> impl Iterator<Item = (&str, &str)> {
        self.failed
            .iter()
            .map(|(id, error)| (id.as_str(), error.as_str()))
    }
}

/// Reads and parses one effect table asset, a bundle or a glow by its suffix, on any thread.
pub fn read_asset(source: &dyn ProfileSource, id: &str) -> Result<EffectAsset, EffectTableError> {
    Ok(if id.ends_with(GLOW_SUFFIX) {
        let bytes = source.read(id, MAX_DESCRIPTOR_BYTES)?;
        EffectAsset::Glow(Arc::new(effect::glow::parse(id, &bytes)?))
    } else {
        let bytes = source.read(id, MAX_BUNDLE_BYTES)?;
        let bundle = effect::read(&bytes).map_err(|source| EffectTableError::Bundle {
            asset: id.to_owned(),
            source,
        })?;
        EffectAsset::Bundle(Arc::new(bundle))
    })
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap};

    use cs_formats::table::{
        KeyRef, Lookup,
        source::{self, SourceFormat, SourceOptions},
    };
    use cs_profile::{MemorySource, engine};
    use glam::Vec3;

    use super::*;
    use crate::effects::{
        Primitive, TrailVertex,
        hit::ProjectileSettings,
        instance::EffectRuntime,
        motion::{Motion, MotionSettings},
        request::{Destination, EffectRequest, EffectSound, StartError, tests},
    };

    const PRELOAD: &str = "effects/preload.cseffect";
    const LAZY: &str = "effects/lazy.cseffect";
    const GLOW: &str = "effects/weapon.csglow";
    const TABLE_ID: &str = "tables/effects.cstbl";

    fn tables() -> EffectiveTables {
        EffectiveTables::engine_only(&engine::engine_tables().unwrap())
    }

    fn compile(
        tables: &EffectiveTables,
        rows: &str,
    ) -> Result<source::CompiledSource, Vec<source::SourceError>> {
        source::compile_format(
            tables.schema(EFFECTS).unwrap(),
            "tables/effects.toml",
            rows.as_bytes(),
            SourceFormat::Toml,
            &|name: &str, key: KeyRef<'_>| {
                assert_eq!(name, "sound");
                if key == KeyRef::U32(7) || key == KeyRef::U32(0) {
                    Lookup::Found
                } else {
                    Lookup::Missing
                }
            },
            &SourceOptions::default(),
        )
    }

    #[test]
    fn t_fxr_11_effect_table_compiles_defaults_and_refuses_bad_rows() {
        let tables = tables();
        let bytes = compile(&tables, "[[row]]\nid = 42").unwrap().bytes;
        let opened = EffectTable::open(&tables, &bytes).unwrap();
        let row = opened.get(42).unwrap();
        assert_eq!(
            (row.label, row.effect, row.sound, row.line_length),
            ("", None, None, 0.0)
        );
        assert!(row.preload);
        assert_eq!(row.line_head.iter().collect::<Vec<_>>(), [255; 4]);
        assert_eq!(row.line_tail.iter().collect::<Vec<_>>(), [255; 4]);

        for (fields, column) in [
            ("label = true", "label"),
            ("bogus = 1", "bogus"),
            ("line_length = 100.01", "line_length"),
            ("line_head = [1, 2, 3]", "line_head"),
            ("line_tail = [0, 1, 2, 256]", "line_tail"),
            ("sound = 9", "sound"),
            ("[[row]]\nid = 42", "id"),
        ] {
            let bad = format!("[[row]]\nid = 42\n{fields}");
            let errors = compile(&tables, &bad).unwrap_err();
            assert!(
                errors.iter().any(|err| {
                    err.file == "tables/effects.toml"
                        && err.location.is_some()
                        && err.column_name.as_deref() == Some(column)
                }),
                "{bad}: {errors:?}"
            );
        }
        let invalid = compile(&tables, "[[row]]\nid = 1\neffect = 'effects/plug.csfxplug'")
            .unwrap()
            .bytes;
        assert!(matches!(
            EffectTable::open(&tables, &invalid),
            Err(EffectTableError::AssetKind { id: 1, .. })
        ));
        assert!(EffectTable::open(&tables, &bytes[..8]).is_err());
    }

    #[derive(Default)]
    struct CountingSource {
        memory: MemorySource,
        reads: RefCell<BTreeMap<String, usize>>,
    }

    impl ProfileSource for CountingSource {
        fn list(&self, prefix: &str) -> Result<Vec<String>, SourceError> {
            self.memory.list(prefix)
        }

        fn read(&self, id: &str, max_bytes: usize) -> Result<Vec<u8>, SourceError> {
            *self.reads.borrow_mut().entry(id.to_owned()).or_default() += 1;
            self.memory.read(id, max_bytes)
        }
    }

    #[test]
    fn t_fxr_11_preload_lazy_loading_sound_and_trail() {
        let tables = tables();
        let rows = format!(
            r#"
[[row]]
id = 1
effect = "{PRELOAD}"
sound = 7
line_length = 1.25
line_head = [1, 2, 3, 4]
line_tail = [5, 6, 7, 8]

[[row]]
id = 2
effect = "{PRELOAD}"

[[row]]
id = 3
effect = "{LAZY}"
preload = false

[[row]]
id = 4
effect = "{LAZY}"
preload = false

[[row]]
id = 5
sound = 7

[[row]]
id = 6
effect = "{GLOW}"
sound = 7
preload = false

[[row]]
id = 7
sound = 0
"#
        );
        let table = compile(&tables, &rows).unwrap().bytes;
        let bundle = effect::write(&tests::bundle()).unwrap();
        let source = CountingSource {
            memory: MemorySource::new()
                .with(TABLE_ID, table)
                .with(PRELOAD, bundle.clone())
                .with(LAZY, bundle)
                .with(GLOW, format!("effect = '{PRELOAD}'").into_bytes()),
            ..CountingSource::default()
        };
        let mut library = EffectLibrary::load(&tables, &source).unwrap();
        assert_eq!(source.reads.borrow().get(PRELOAD), Some(&1));
        assert!(!source.reads.borrow().contains_key(LAZY));
        let EffectAsset::Bundle(a) = library.row_asset(3).unwrap().unwrap() else {
            panic!("expected a bundle")
        };
        let EffectAsset::Bundle(b) = library.row_asset(4).unwrap().unwrap() else {
            panic!("expected a bundle")
        };
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(source.reads.borrow().get(LAZY), Some(&1));

        let mut runtime = EffectRuntime::new(13);
        let camera = tests::camera();
        let world = tests::World {
            entities: vec![tests::character(1, Vec3::ZERO)],
            local: None,
        };
        let settings = MotionSettings::default();
        let request = |effect_id, motion| EffectRequest {
            effect_id,
            source: None,
            destination: Destination::Point(Vec3::Y),
            ..tests::request(motion)
        };
        let started = runtime
            .start_effect(
                &mut library,
                EffectRequest {
                    source: tests::request(Motion::Straight).source,
                    destination: Destination::Point(Vec3::new(0.0, 1.0, -6.25)),
                    ..request(1, Motion::Straight)
                },
                &world,
                &camera,
                settings,
            )
            .unwrap();
        let sound = Some(EffectSound {
            sound_id: 7,
            position: Vec3::Y,
        });
        assert_eq!(started.sound, sound);
        let sound_only = runtime
            .start_effect(&mut library, request(5, Motion::Fixed), &world, &camera, settings)
            .unwrap();
        assert_eq!((sound_only.handle, sound_only.sound), (None, sound));
        assert!(
            runtime
                .start_effect(&mut library, request(7, Motion::Fixed), &world, &camera, settings)
                .unwrap()
                .sound
                .is_none()
        );
        for _ in 0..2 {
            let rejected =
                runtime.start_effect(&mut library, request(6, Motion::Fixed), &world, &camera, settings);
            assert!(matches!(
                rejected,
                Err(StartError::Table(EffectTableError::RequestGlow { id: 6, .. }))
            ));
        }
        assert_eq!(library.refused_glows.len(), 1);
        assert!(!source.reads.borrow().contains_key(GLOW));
        assert!(matches!(
            library.row_asset(6).unwrap(),
            Some(EffectAsset::Glow(_))
        ));
        assert_eq!(source.reads.borrow().get(GLOW), Some(&1));
        assert_eq!(runtime.requests().len(), 1);

        let frame = tests::frame(&camera);
        for (dt, head_z, tail_z) in [(0.25, -0.5, 0.0), (1.0, -2.5, -1.5625)] {
            runtime.update_effects(
                dt,
                frame,
                &world,
                settings,
                ProjectileSettings::default(),
                |_| unreachable!(),
            );
            let mut drawn = Vec::new();
            runtime.draw_effects(frame, &mut drawn);
            assert!(matches!(drawn.first(), Some(Primitive::GroundFan { .. })));
            assert_eq!(
                drawn.last(),
                Some(&Primitive::LineTrail {
                    vertices: [
                        TrailVertex {
                            position: Vec3::new(0.0, 1.0, head_z),
                            colour: [1, 2, 3, 4]
                        },
                        TrailVertex {
                            position: Vec3::new(0.0, 1.0, tail_z),
                            colour: [5, 6, 7, 8]
                        },
                    ],
                })
            );
        }
        assert!(runtime.stop_effect(started.handle.unwrap()));
        let mut trails = Vec::new();
        runtime.draw_request_trails(&mut trails);
        assert!(trails.is_empty());
    }
}

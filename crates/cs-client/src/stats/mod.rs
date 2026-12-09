//! The client's statistics snapshot (ENG-120, ENG-121) and the statistics overlay (SET-070, SET-071).
//!
//! The front runtime publishes a [`StatsSnapshot`] at F10 of every frame from cheap counters and timers. The core's
//! frame group comes from [`cs_engine::stats::FrameStats`]; the other groups are filled from the sources the
//! client has today. A figure whose source does not exist yet stays `None` and shows as `n/a`; nothing is
//! estimated in its place.

pub mod file;
pub mod overlay;

pub use cs_engine::assets::manager::{AssetStats, Budget, Charge};
pub use cs_engine::tasks::TaskStats;
use cs_engine::{
    clock::FrameTime,
    stats::{FrameFigures, FrameStats, LoopMeasure, Rolling, SHORT_WINDOW, WorldStepTimes},
};
pub use cs_platform::log::LogCounts;
use cs_render::timing::{GPU_PASSES, GpuPassTimes};

use crate::net::NetStats;

/// The kinds the client loads through the asset manager so far (ENG-050): sounds, short (UI sounds, the sounds loaded
/// layouts name, and world sounds) and streamed (ambience, weather loops and the splash sound), music (the world's and
/// the front end's), textures (the UI's and the hosted scenes', whose texture caches report to the manager), meshes
/// (the hosted scenes': zone meshes, outfits' and effects' meshes, whose mesh caches report to the manager) and parts
/// (the hosted scenes' characters' parts, Q-1657). The other kinds still load through their own caches, so their
/// entries and charges have no source yet and show `n/a`.
pub const MANAGED_KINDS: [cs_pack_core::AssetKind; 5] = [
    cs_pack_core::AssetKind::Sound,
    cs_pack_core::AssetKind::Music,
    cs_pack_core::AssetKind::Texture,
    cs_pack_core::AssetKind::Mesh,
    cs_pack_core::AssetKind::Part,
];

/// The budgets the managed entries count against (ENG-060): `sound` for short sounds' decoded samples, `stream` for
/// the streams' encoded bytes, `texture` for the textures' GPU bytes, `mesh` for the meshes' and parts' GPU buffers
/// and the CPU data they keep (Q-1657).
pub const MANAGED_BUDGETS: [Budget; 4] = [Budget::Sound, Budget::Stream, Budget::Texture, Budget::Mesh];

/// The render group's per-frame counts (ENG-121; cs-render's `FrameStats`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderFigures {
    pub draw_calls: usize,
    pub triangles: usize,
    pub characters_by_lod: [usize; 4],
    /// Sorted-pass primitives dropped (FXR-073).
    pub sorted_dropped: usize,
}

impl RenderFigures {
    pub fn characters(&self) -> usize {
        self.characters_by_lod.iter().sum()
    }
}

/// Texture cache entries by state (ENG-121 assets group).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EntryCounts {
    pub loading: usize,
    pub ready: usize,
    pub failed: usize,
}

/// Values a window host samples a few times a second rather than every frame, because reading them walks a cache
/// or asks the device ([`ClientStats::gauges_due`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Gauges {
    /// Texture cache entries by state.
    pub textures: Option<EntryCounts>,
    /// Bytes waiting to upload, one total across the UI texture cache and the world's texture and mesh caches
    /// (ENG-121, Q-1653).
    pub upload_pending: Option<u64>,
    /// GPU memory allocated, as the device reports it.
    pub gpu_memory: Option<u64>,
}

/// How long sampled gauges stay current: the overlay's reformat interval (SET-071).
pub const GAUGE_INTERVAL: f64 = 0.25;

/// The connection the network group describes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Connection {
    #[default]
    Offline,
    Login,
    World,
}

impl Connection {
    pub fn name(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Login => "login",
            Self::World => "world",
        }
    }
}

/// The network group (ENG-121).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetworkFigures {
    /// The world connection when it is open, else the login connection, else offline.
    pub connection: Connection,
    /// The transport's figures for that connection, when the session port has a transport (ENG-093).
    pub transport: Option<NetStats>,
    /// Messages received and handed to the transport over the last second.
    pub messages_in: u64,
    pub messages_out: u64,
    /// The outbox size: the messages this frame's F8 handed over as one batch (ENG-094).
    pub outbox: usize,
}

/// The entities group (ENG-121, ENT-011, ENT-012).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EntityFigures {
    pub store: usize,
    /// Messages ignored for unknown ids (ENT-012).
    pub unknown: u64,
    /// Spawns refused by a full store (ENT-011).
    pub refused: u64,
}

/// The effects group (ENG-121, FXR-122).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EffectFigures {
    /// Live effect instances in the world scene.
    pub live: usize,
    /// Requests refused at the instance limit since the scene began.
    pub refused: u64,
}

/// ENG-121's snapshot, published at F10 (ENG-120). `None` is a figure the client has no source for yet, or one
/// not measured this session (no scene drawn, no transport).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatsSnapshot {
    pub frame: FrameFigures,
    pub render: Option<RenderFigures>,
    /// Bytes uploaded to the GPU this frame, textures and meshes: one total across F3, the UI texture cache and the
    /// world's caches (ENG-048, ENG-121, REN-003, Q-1653); 0 for a frame that uploads nothing, `None` in a headless
    /// client, which has no GPU.
    pub upload_frame: Option<u64>,
    /// GPU milliseconds per pass, the mean over the 1 s window, in `cs_render::timing::GPU_PASS_NAMES` order
    /// (REN-051). `None` where the device has no timestamp queries; a pass not timed in the window is `None`.
    pub gpu_passes: Option<GpuPassTimes>,
    pub gauges: Gauges,
    pub network: NetworkFigures,
    pub entities: Option<EntityFigures>,
    /// Playing voices and voices stolen since start (AUD-013).
    pub voices: Option<(usize, u64)>,
    /// Sounds dropped since start because their clips were not ready within `engine.sound_late_max` (ENG-068).
    pub late_sounds: Option<u64>,
    /// The worker pool's figures (ENG-042 to ENG-047), as last read without waiting for its lock.
    pub tasks: Option<TaskStats>,
    /// The asset manager's entries per kind and state, failures by reason with the last 32 failed IDs, and charges
    /// per budget (ENG-121's assets and memory groups); only [`MANAGED_KINDS`] and [`MANAGED_BUDGETS`] have a source.
    pub assets: Option<AssetStats>,
    /// The world scene's effects, sampled with the gauges ([`ClientStats::gauges_due`]); absent outside the world.
    pub effects: Option<EffectFigures>,
    /// Warnings and errors logged and log lines dropped since start (ENG-041).
    pub log: Option<LogCounts>,
}

/// The counters and timers behind the snapshot (ENG-120). Each update is a few additions, so they run in every
/// build whether or not anything shows them.
#[derive(Debug, Clone)]
pub struct ClientStats {
    frame: FrameStats,
    now: f64,
    render: Option<RenderFigures>,
    upload_frame: Option<u64>,
    /// One 1 s window per pass, once the device times its passes (REN-051).
    gpu_passes: Option<Box<[Rolling; GPU_PASSES]>>,
    /// Frames read back since the last publish.
    gpu_frames: Vec<GpuPassTimes>,
    gauges: Gauges,
    gauges_at: Option<f64>,
    received: u64,
    sent: u64,
    messages_in: Rolling,
    messages_out: Rolling,
    tasks: Option<TaskStats>,
    assets: Option<AssetStats>,
    effects: Option<EffectFigures>,
    snapshot: StatsSnapshot,
}

impl Default for ClientStats {
    fn default() -> Self {
        Self {
            frame: FrameStats::default(),
            now: 0.0,
            render: None,
            upload_frame: None,
            gpu_passes: None,
            gpu_frames: Vec::new(),
            gauges: Gauges::default(),
            gauges_at: None,
            received: 0,
            sent: 0,
            messages_in: Rolling::new(SHORT_WINDOW),
            messages_out: Rolling::new(SHORT_WINDOW),
            tasks: None,
            assets: None,
            effects: None,
            snapshot: StatsSnapshot::default(),
        }
    }
}

/// The sources the front runtime reads at F10.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sources {
    pub network: NetworkFigures,
    pub entities: Option<EntityFigures>,
    pub voices: Option<(usize, u64)>,
    pub late_sounds: Option<u64>,
    pub log: Option<LogCounts>,
}

impl ClientStats {
    /// A message taken from the session port this frame.
    pub fn received(&mut self) {
        self.received = self.received.saturating_add(1);
    }

    /// A message handed to the session port this frame.
    pub fn sent(&mut self) {
        self.sent = self.sent.saturating_add(1);
    }

    /// What the frame loop measured about the last frame (ENG-111); hosts that own the loop call it after each run.
    pub fn record_loop(&mut self, measure: &LoopMeasure) {
        self.frame.record_loop(measure);
        self.snapshot.frame = self.frame.figures();
    }

    /// The world tick's time per sub-step at this frame's F6 (ENG-011, ENG-111); published at F10.
    pub fn record_world(&mut self, times: &WorldStepTimes) {
        self.frame.record_world(times);
    }

    /// The scene's counts for the frame drawn at F9.
    pub fn record_render(&mut self, render: RenderFigures) {
        self.render = Some(render);
    }

    /// The host uploads to a GPU (ENG-121): from now on the snapshot carries the frame's upload bytes, 0 until a
    /// frame records more. A headless client never calls it, so its figure stays absent (Q-1653).
    pub fn count_uploads(&mut self) {
        self.upload_frame.get_or_insert(0);
    }

    /// Bytes the frame uploaded, recorded at F10 (ENG-121); ignored until [`Self::count_uploads`].
    pub fn record_upload(&mut self, bytes: u64) {
        if let Some(frame) = &mut self.upload_frame {
            *frame = bytes;
        }
    }

    /// The device times its passes (REN-051): the snapshot carries per-pass GPU times from now on.
    pub fn gpu_passes_timed(&mut self) {
        self.gpu_passes
            .get_or_insert_with(|| Box::new(std::array::from_fn(|_| Rolling::new(SHORT_WINDOW))));
    }

    /// One frame's GPU time per pass, read back since the last frame; it joins the window at the next publish.
    pub fn record_gpu_passes(&mut self, times: GpuPassTimes) {
        self.gpu_passes_timed();
        self.gpu_frames.push(times);
    }

    /// Whether the gauges are older than [`GAUGE_INTERVAL`] on the frame clock.
    pub fn gauges_due(&self) -> bool {
        self.gauges_at
            .is_none_or(|at| self.now - at >= GAUGE_INTERVAL || self.now < at)
    }

    /// The worker pool's figures, read without waiting; they stay as they were on a frame they could not be read.
    pub fn record_tasks(&mut self, tasks: TaskStats) {
        self.tasks = Some(tasks);
    }

    /// The asset manager's figures, read at F10.
    pub fn record_assets(&mut self, assets: AssetStats) {
        self.assets = Some(assets);
    }

    /// The world scene's effects, sampled when the gauges are due; `None` once there is no world scene.
    pub fn record_effects(&mut self, effects: Option<EffectFigures>) {
        self.effects = effects;
    }

    pub fn record_gauges(&mut self, gauges: Gauges) {
        self.gauges = gauges;
        self.gauges_at = Some(self.now);
    }

    /// F10: publishes the snapshot of the frame stamped `time`.
    pub fn publish(&mut self, time: FrameTime, sources: Sources) {
        self.frame.record(time);
        self.now = time.now;
        let (received, sent) = (std::mem::take(&mut self.received), std::mem::take(&mut self.sent));
        self.messages_in.push(time.now, received as f64);
        self.messages_out.push(time.now, sent as f64);
        let gpu_passes = self.gpu_passes.as_deref_mut().map(|windows| {
            for (index, window) in windows.iter_mut().enumerate() {
                window.advance(time.now);
                for times in &self.gpu_frames {
                    if let Some(Some(ms)) = times.get(index) {
                        window.push(time.now, *ms);
                    }
                }
            }
            windows.each_ref().map(Rolling::mean)
        });
        self.gpu_frames.clear();
        self.snapshot = StatsSnapshot {
            frame: self.frame.figures(),
            render: self.render,
            upload_frame: self.upload_frame,
            gpu_passes,
            gauges: self.gauges,
            network: NetworkFigures {
                messages_in: self.messages_in.sum() as u64,
                messages_out: self.messages_out.sum() as u64,
                ..sources.network
            },
            entities: sources.entities,
            voices: sources.voices,
            late_sounds: sources.late_sounds,
            tasks: self.tasks,
            assets: self.assets.clone(),
            effects: self.effects,
            log: sources.log,
        };
    }

    pub fn snapshot(&self) -> &StatsSnapshot {
        &self.snapshot
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The figures of an asset manager whose sound budget is 8 bytes: a referenced 10-byte sound alone exceeds it,
    /// so its over-budget flag is set, and an unreferenced 1-byte sound was evicted (ENG-064, ENG-065).
    pub(super) fn over_budget_assets() -> AssetStats {
        use std::sync::Arc;

        use cs_engine::{
            assets::manager::{
                AssetConfig, AssetManager, AssetSource, AssetState, Failure, Prepared, Reader, Reason,
                Request, Resolved,
            },
            tasks::{CompletionSource, PoolConfig, TaskClass, TaskPool},
        };
        use cs_pack_core::{AssetId, AssetKind};

        /// Two synthetic sounds of 10 bytes and 1 byte.
        struct Sounds;
        impl AssetSource for Sounds {
            fn resolve(&self, id: &AssetId) -> Result<Resolved, Failure> {
                let size = match id.as_str() {
                    "sound/large.flac" => 10,
                    "sound/small.flac" => 1,
                    _ => return Err(Failure::new(Reason::Missing, id.as_str())),
                };
                Ok(Resolved {
                    kind: Some(AssetKind::Sound),
                    size: Some(size),
                })
            }
            fn read_asset(&self, id: &AssetId, _: u64) -> Result<Vec<u8>, Failure> {
                let size = self.resolve(id)?.size.unwrap_or_default();
                Ok(vec![0; usize::try_from(size).unwrap()])
            }
        }

        let pool = TaskPool::start(&PoolConfig::new(1, 1_024, 64).unwrap()).unwrap();
        let config = AssetConfig::default()
            .with_keep(std::time::Duration::from_secs(600))
            .with_budget(Budget::Sound, 8);
        let assets = AssetManager::with_config(pool.sender(), config);
        assets.set_source(Arc::new(Sounds));
        let bytes = Reader::new(|_, bytes: Vec<u8>| {
            let charge = bytes.len() as u64;
            Ok(Prepared { value: bytes, charge })
        });
        let request = |asset: &str| Request::new(asset.parse().unwrap(), AssetKind::Sound, TaskClass::High);
        drop(assets.request(request("sound/small.flac"), &bytes));
        let large = assets.request(request("sound/large.flac"), &bytes);
        let start = std::time::Instant::now();
        while large.state() != AssetState::Ready || assets.stats().evictions() == 0 {
            assert!(start.elapsed().as_secs() < 30, "the sounds never loaded");
            std::thread::yield_now();
            while let Some(completion) = pool.try_next() {
                assert!(assets.accept(completion).is_none());
            }
            assets.apply(std::time::Duration::ZERO, std::time::Duration::from_secs(1));
        }
        assets.stats()
    }

    /// ENG-060, ENG-061, ENG-121: the `stream` budget is a managed budget. A music stream's streamed entry, its
    /// encoded 1.5 MiB held by a play, shows as the `stream` budget's charge and referenced charge, with its 32 MiB
    /// size, on the overlay's memory page and in the stats file's memory group; its entry is counted under `music` on
    /// the assets page and in the assets group.
    #[test]
    fn eng_121_the_stream_budget_shows_on_the_memory_page_and_in_the_stats_file() {
        use std::sync::Arc;

        use cs_engine::{
            assets::manager::{
                AssetManager, AssetSource, AssetState, Failure, Prepared, Reader, Reason, Request, Resolved,
            },
            tasks::{CompletionSource, PoolConfig, TaskClass, TaskPool},
        };
        use cs_pack_core::{AssetId, AssetKind};

        const SIZE: usize = 3 << 19;
        /// One synthetic 1.5 MiB music asset.
        struct Music;
        impl AssetSource for Music {
            fn resolve(&self, id: &AssetId) -> Result<Resolved, Failure> {
                (id.as_str() == "music/theme.flac")
                    .then_some(Resolved {
                        kind: Some(AssetKind::Music),
                        size: Some(SIZE as u64),
                    })
                    .ok_or_else(|| Failure::new(Reason::Missing, id.as_str()))
            }
            fn read_asset(&self, _: &AssetId, _: u64) -> Result<Vec<u8>, Failure> {
                Ok(vec![0; SIZE])
            }
        }
        // Charged the bytes it keeps, as the streams' reader is (cs-engine sounds.rs stream_reader).
        let encoded = Reader::new(|_, bytes: Vec<u8>| {
            let charge = bytes.len() as u64;
            Ok(Prepared { value: bytes, charge })
        });

        let pool = TaskPool::start(&PoolConfig::new(1, 1_024, 64).unwrap()).unwrap();
        let assets = AssetManager::new(pool.sender());
        assets.set_source(Arc::new(Music));
        let request = Request::new(
            "music/theme.flac".parse().unwrap(),
            AssetKind::Music,
            TaskClass::High,
        )
        .streamed();
        let held = assets.request(request, &encoded);
        let start = std::time::Instant::now();
        while held.state() != AssetState::Ready {
            assert!(
                start.elapsed().as_secs() < 30,
                "the stream never loaded: {held:?}"
            );
            std::thread::yield_now();
            while let Some(completion) = pool.try_next() {
                assert!(assets.accept(completion).is_none());
            }
            assets.apply(std::time::Duration::ZERO, std::time::Duration::from_secs(1));
        }
        let snapshot = StatsSnapshot {
            assets: Some(assets.stats()),
            ..StatsSnapshot::default()
        };

        let memory = overlay::format(overlay::Level::Full, 2, &snapshot, &[]);
        assert_eq!(
            memory[3..5],
            [
                "stream       1.5 ref      1.5 MiB",
                "  budget     32.0 MiB over  no"
            ]
        );
        let blank = overlay::format(overlay::Level::Full, 2, &StatsSnapshot::default(), &[]);
        assert_eq!(
            blank[3..5],
            [
                "stream       n/a ref      n/a MiB",
                "  budget      n/a MiB over n/a"
            ]
        );
        let page = overlay::format(overlay::Level::Full, 3, &snapshot, &[]);
        assert_eq!(
            page[3],
            "music    queued     0 loading     0 ready     1 failed     0"
        );

        let line = file::line(1, &snapshot);
        let cells: Vec<&str> = line.split(',').collect();
        let cell = |name: &str| {
            let index = file::COLUMNS.iter().position(|column| *column == name).unwrap();
            cells[index]
        };
        assert_eq!(cell("memory_stream_charge_bytes"), SIZE.to_string());
        assert_eq!(cell("memory_stream_referenced_bytes"), SIZE.to_string());
        assert_eq!(cell("memory_stream_budget_bytes"), (32_u64 << 20).to_string());
        assert_eq!(cell("memory_stream_over_budget"), "0");
        assert_eq!(
            cell("memory_sound_charge_bytes"),
            "0",
            "nothing charged to `sound`"
        );
        assert_eq!(cell("assets_music_ready"), "1");
        drop(held);
    }

    /// ENG-060, ENG-061, ENG-121: `texture` is a managed kind and budget. A texture entry its cache reported resident
    /// with 3 MiB of GPU memory, held by a handle, shows as the `texture` budget's charge and referenced charge, with
    /// its 1,536 MiB size, on the overlay's memory page and in the stats file's memory group; the entry is counted
    /// under `texture` on the assets page and as `assets_texture_entries_*` in the assets group, apart from the UI
    /// texture cache's own counts (`assets_texture_*`).
    #[test]
    fn eng_121_the_texture_budget_and_entries_show_on_the_overlay_and_in_the_stats_file() {
        use cs_engine::{
            assets::manager::{AssetManager, Request},
            tasks::{PoolConfig, TaskClass, TaskPool},
        };
        use cs_pack_core::AssetKind;

        const SIZE: u64 = 3 << 20;
        let pool = TaskPool::start(&PoolConfig::new(1, 1_024, 64).unwrap()).unwrap();
        let assets = AssetManager::new(pool.sender());
        let id: cs_pack_core::AssetId = "textures/a.ktx2".parse().unwrap();
        let request = Request::new(id.clone(), AssetKind::Texture, TaskClass::Normal);
        let (held, new) = assets.request_external(request, Box::new(()));
        assert!(new);
        assets.finish_external(&id, AssetKind::Texture, Ok(SIZE));
        assets.apply(std::time::Duration::ZERO, std::time::Duration::from_secs(1));
        let snapshot = StatsSnapshot {
            assets: Some(assets.stats()),
            gauges: Gauges {
                textures: Some(EntryCounts {
                    loading: 0,
                    ready: 7,
                    failed: 0,
                }),
                ..Gauges::default()
            },
            ..StatsSnapshot::default()
        };

        let memory = overlay::format(overlay::Level::Full, 2, &snapshot, &[]);
        assert_eq!(
            memory[5..7],
            [
                "texture      3.0 ref      3.0 MiB",
                "  budget   1536.0 MiB over  no"
            ]
        );
        let blank = overlay::format(overlay::Level::Full, 2, &StatsSnapshot::default(), &[]);
        assert_eq!(
            blank[5..7],
            [
                "texture      n/a ref      n/a MiB",
                "  budget      n/a MiB over n/a"
            ]
        );
        let page = overlay::format(overlay::Level::Full, 3, &snapshot, &[]);
        assert_eq!(
            page[4],
            "texture  queued     0 loading     0 ready     1 failed     0"
        );

        let line = file::line(1, &snapshot);
        let cells: Vec<&str> = line.split(',').collect();
        let cell = |name: &str| {
            let index = file::COLUMNS.iter().position(|column| *column == name).unwrap();
            cells[index]
        };
        assert_eq!(cell("memory_texture_charge_bytes"), SIZE.to_string());
        assert_eq!(cell("memory_texture_referenced_bytes"), SIZE.to_string());
        assert_eq!(cell("memory_texture_budget_bytes"), (1_536_u64 << 20).to_string());
        assert_eq!(cell("memory_texture_over_budget"), "0");
        assert_eq!(cell("assets_texture_entries_ready"), "1");
        assert_eq!(cell("assets_texture_entries_queued"), "0");
        assert_eq!(cell("assets_texture_ready"), "7", "the UI cache's own count");
        drop(held);
    }

    /// ENG-060, ENG-061, ENG-121: `mesh` is a managed kind and budget. A mesh entry its cache reported resident with
    /// 2 MiB of GPU buffers, held by a handle, shows as the `mesh` budget's charge and referenced charge, with its
    /// 512 MiB size, on the overlay's memory page and in the stats file's memory group, after the `texture` budget;
    /// the entry is counted under `mesh` on the assets page and as `assets_mesh_*` in the assets group, after the
    /// texture entries.
    #[test]
    fn eng_121_the_mesh_budget_and_entries_show_on_the_overlay_and_in_the_stats_file() {
        use cs_engine::{
            assets::manager::{AssetManager, Request},
            tasks::{PoolConfig, TaskClass, TaskPool},
        };
        use cs_pack_core::AssetKind;

        const SIZE: u64 = 2 << 20;
        let pool = TaskPool::start(&PoolConfig::new(1, 1_024, 64).unwrap()).unwrap();
        let assets = AssetManager::new(pool.sender());
        let id: cs_pack_core::AssetId = "meshes/a.glb".parse().unwrap();
        let request = Request::new(id.clone(), AssetKind::Mesh, TaskClass::Blocking);
        let (held, new) = assets.request_external(request, Box::new(()));
        assert!(new);
        assets.finish_external(&id, AssetKind::Mesh, Ok(SIZE));
        assets.apply(std::time::Duration::ZERO, std::time::Duration::from_secs(1));
        let snapshot = StatsSnapshot {
            assets: Some(assets.stats()),
            ..StatsSnapshot::default()
        };

        let memory = overlay::format(overlay::Level::Full, 2, &snapshot, &[]);
        assert_eq!(
            memory[7..9],
            [
                "mesh         2.0 ref      2.0 MiB",
                "  budget    512.0 MiB over  no"
            ]
        );
        let blank = overlay::format(overlay::Level::Full, 2, &StatsSnapshot::default(), &[]);
        assert_eq!(
            blank[7..9],
            [
                "mesh         n/a ref      n/a MiB",
                "  budget      n/a MiB over n/a"
            ]
        );
        let page = overlay::format(overlay::Level::Full, 3, &snapshot, &[]);
        assert_eq!(
            page[5],
            "mesh     queued     0 loading     0 ready     1 failed     0"
        );

        let line = file::line(1, &snapshot);
        let cells: Vec<&str> = line.split(',').collect();
        let cell = |name: &str| {
            let index = file::COLUMNS.iter().position(|column| *column == name).unwrap();
            cells[index]
        };
        assert_eq!(cell("memory_mesh_charge_bytes"), SIZE.to_string());
        assert_eq!(cell("memory_mesh_referenced_bytes"), SIZE.to_string());
        assert_eq!(cell("memory_mesh_budget_bytes"), (512_u64 << 20).to_string());
        assert_eq!(cell("memory_mesh_over_budget"), "0");
        assert_eq!(cell("assets_mesh_ready"), "1");
        assert_eq!(cell("assets_mesh_queued"), "0");
        assert_eq!(cell("memory_texture_charge_bytes"), "0");
        drop(held);
    }

    fn time(number: u64, now: f64) -> FrameTime {
        FrameTime {
            number,
            now,
            dt: 0.125,
            clamped: false,
            fixed: true,
        }
    }

    #[test]
    fn eng_120_snapshot_counts_messages_over_the_last_second() {
        let mut stats = ClientStats::default();
        for number in 0..16 {
            stats.received();
            stats.received();
            if number % 2 == 0 {
                stats.sent();
            }
            stats.publish(time(number, number as f64 * 0.125), Sources::default());
        }
        let network = stats.snapshot().network;
        // 8 frames per second: 16 in and 4 out in the last second.
        assert_eq!((network.messages_in, network.messages_out), (16, 4));
        assert_eq!(stats.snapshot().frame.short.fps, 8.0);
        stats.publish(time(16, 4.0), Sources::default());
        assert_eq!(stats.snapshot().network.messages_in, 0);
    }

    #[test]
    fn eng_120_snapshot_carries_the_sources_and_gauges_refresh_four_times_a_second() {
        let mut stats = ClientStats::default();
        assert!(stats.gauges_due());
        let gauges = Gauges {
            gpu_memory: Some(64 << 20),
            ..Gauges::default()
        };
        stats.publish(time(0, 1.0), Sources::default());
        stats.record_gauges(gauges);
        stats.count_uploads();
        stats.record_upload(4096);
        stats.record_render(RenderFigures {
            draw_calls: 12,
            characters_by_lod: [1, 2, 0, 0],
            ..RenderFigures::default()
        });
        assert!(!stats.gauges_due());
        let sources = Sources {
            network: NetworkFigures {
                connection: Connection::World,
                ..NetworkFigures::default()
            },
            entities: Some(EntityFigures {
                store: 5,
                unknown: 1,
                refused: 0,
            }),
            voices: Some((3, 1)),
            ..Sources::default()
        };
        stats.publish(time(1, 1.125), sources);
        assert!(!stats.gauges_due());
        let snapshot = stats.snapshot();
        assert_eq!(snapshot.gauges, gauges);
        assert_eq!(snapshot.upload_frame, Some(4096));
        assert_eq!(snapshot.render.map(|render| render.characters()), Some(3));
        assert_eq!(snapshot.network.connection, Connection::World);
        assert_eq!(snapshot.entities.map(|entities| entities.store), Some(5));
        assert_eq!(snapshot.voices, Some((3, 1)));
        stats.publish(time(2, 1.25), sources);
        assert!(stats.gauges_due());
    }

    #[test]
    fn eng_121_gpu_time_per_pass_is_absent_without_timestamps_and_a_1_s_mean_with_them() {
        let mut stats = ClientStats::default();
        stats.publish(time(0, 1.0), Sources::default());
        // No timer: the figure is absent, not zero.
        assert_eq!(stats.snapshot().gpu_passes, None);
        stats.gpu_passes_timed();
        stats.publish(time(1, 1.125), Sources::default());
        assert_eq!(stats.snapshot().gpu_passes, Some([None; GPU_PASSES]));
        let mut frame = [None; GPU_PASSES];
        frame[0] = Some(1.0);
        frame[10] = Some(0.25);
        stats.record_gpu_passes(frame);
        frame[0] = Some(3.0);
        stats.record_gpu_passes(frame);
        stats.publish(time(2, 1.25), Sources::default());
        let passes = stats.snapshot().gpu_passes.unwrap();
        assert_eq!((passes[0], passes[1], passes[10]), (Some(2.0), None, Some(0.25)));
        // Frames read back after it leave the 1 s window one second later.
        stats.publish(time(3, 2.25), Sources::default());
        assert_eq!(stats.snapshot().gpu_passes, Some([None; GPU_PASSES]));
    }
}

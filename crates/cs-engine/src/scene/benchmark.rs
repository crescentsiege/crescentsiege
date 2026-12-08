//! CPU spans and frame timing inputs for scene benchmarks.

use std::cell::Cell;
use std::time::{Duration, Instant};

use cs_render::character::CharacterBatch;
use cs_render::timing::{FrameTimer, PassTime};

use super::character::BenchmarkPose;

/// Optional timing and shared-palette inputs for a prepared world frame.
#[derive(Debug)]
pub struct BenchFrame<'a> {
    pub timer: &'a mut FrameTimer,
    pub cpu: &'a CpuTimings,
    pub pose: Option<BenchmarkPose<'a>>,
}

pub(super) struct BenchCharacter<'a, 'drawer> {
    pub timer: &'a mut FrameTimer,
    pub cpu: &'a CpuTimings,
    pub pose: Option<BenchmarkPose<'a>>,
    pub batch: &'a mut CharacterBatch<'drawer>,
}

#[derive(Debug, Clone, Copy)]
pub enum CpuStage {
    CameraCrowd,
    WorldPrepare,
    CharacterLod,
    Animation,
    CloakUpdate,
    SkinPrepare,
    SkinSubmit,
    AttachmentPrep,
    PlugPrep,
    TrailSample,
    CloakGeometry,
    DrawSubmit,
    ScenePrepare,
    FrameSubmit,
}

impl CpuStage {
    const ALL: [Self; 14] = [
        Self::CameraCrowd,
        Self::WorldPrepare,
        Self::CharacterLod,
        Self::Animation,
        Self::CloakUpdate,
        Self::SkinPrepare,
        Self::SkinSubmit,
        Self::AttachmentPrep,
        Self::PlugPrep,
        Self::TrailSample,
        Self::CloakGeometry,
        Self::DrawSubmit,
        Self::ScenePrepare,
        Self::FrameSubmit,
    ];

    pub fn start(self, cpu: Option<&CpuTimings>) -> Option<CpuSpan<'_>> {
        let cpu = cpu?;
        let start = Instant::now();
        if matches!(self, Self::CloakUpdate)
            && let Some(animation) = cpu.animation_started.take()
        {
            let elapsed = cpu.elapsed.get(Self::Animation as usize)?;
            elapsed.set(elapsed.get() + start.duration_since(animation));
        }
        Some(CpuSpan {
            elapsed: cpu.elapsed.get(self as usize)?,
            start,
            // Independent sampling in character preparation sits between the LOD and cloak spans.
            start_animation: (cpu.independent_animation && matches!(self, Self::CharacterLod))
                .then_some(&cpu.animation_started),
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::CameraCrowd => "CameraCrowd",
            Self::WorldPrepare => "WorldPrepare",
            Self::CharacterLod => "CharacterLod",
            Self::Animation => "Animation",
            Self::CloakUpdate => "CloakUpdate",
            Self::SkinPrepare => "SkinPrepare",
            Self::SkinSubmit => "SkinSubmit",
            Self::AttachmentPrep => "AttachmentPrep",
            Self::PlugPrep => "PlugPrep",
            Self::TrailSample => "TrailSample",
            Self::CloakGeometry => "CloakGeometry",
            Self::DrawSubmit => "DrawSubmit",
            Self::ScenePrepare => "ScenePrepare",
            Self::FrameSubmit => "FrameSubmit",
        }
    }
}

#[derive(Debug, Default)]
pub struct CpuTimings {
    elapsed: [Cell<Duration>; CpuStage::ALL.len()],
    skinned: Cell<u32>,
    independent_animation: bool,
    animation_started: Cell<Option<Instant>>,
}

impl CpuTimings {
    pub fn new(independent_animation: bool) -> Self {
        Self {
            independent_animation,
            ..Self::default()
        }
    }

    pub fn count_skinned(&self) {
        self.skinned.set(self.skinned.get() + 1);
    }

    pub fn skinned(&self) -> u32 {
        self.skinned.get()
    }

    pub fn passes(&self) -> impl Iterator<Item = PassTime> {
        CpuStage::ALL
            .into_iter()
            .zip(&self.elapsed)
            .map(|(stage, elapsed)| PassTime {
                name: stage.name(),
                cpu_ms: elapsed.get().as_secs_f64() * 1000.0,
                gpu_ms: None,
            })
    }
}

#[derive(Debug)]
pub struct CpuSpan<'a> {
    elapsed: &'a Cell<Duration>,
    start: Instant,
    start_animation: Option<&'a Cell<Option<Instant>>>,
}

impl Drop for CpuSpan<'_> {
    fn drop(&mut self) {
        let end = Instant::now();
        self.elapsed
            .set(self.elapsed.get() + end.duration_since(self.start));
        if let Some(start) = self.start_animation {
            start.set(Some(end));
        }
    }
}

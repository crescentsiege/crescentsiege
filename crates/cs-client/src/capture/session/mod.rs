//! REF-030–034 live play session recording, replay, and comparison.

mod arrive;
mod bots;
mod clear_spawns;
pub(super) mod cloud;
mod constants;
mod facing;
pub(super) mod fit;
mod held;
pub(super) mod input;
pub(super) mod live;
mod model;
mod object_effect;
pub(super) mod pose;
pub(super) mod preview_phase;
mod rankings;
mod report;
pub(super) mod sequence;
mod server;
mod setup;
pub(super) mod smoke;
mod start;
mod symbol_files;
mod tax;
mod traffic;
mod walk;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use cs_engine::{assets::Result, capture::images};
use cs_render::GpuDevice;

use super::Content;

/// `--world-rate` (Q-2673): the most world steps a second a replay may run, a step being at least 1 ms (ENG-024).
pub(super) const MAX_WORLD_RATE: f64 = 1000.0;

#[derive(Clone)]
pub(super) struct Endpoint {
    host: String,
    port: u16,
    realm: Option<String>,
    password: Option<String>,
    pin: Option<[u8; 32]>,
}

#[derive(Clone, Copy)]
enum Target<'a> {
    External(&'a Endpoint),
    Embedded(&'a server::Embedded),
}

impl<'a> Target<'a> {
    fn endpoint(self) -> &'a Endpoint {
        match self {
            Self::External(endpoint) => endpoint,
            Self::Embedded(server) => &server.endpoint,
        }
    }
}

impl Endpoint {
    pub fn parse(value: &str, realm: Option<String>) -> std::result::Result<Self, String> {
        let (host, port) = value.rsplit_once(':').ok_or("--server needs host:port")?;
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|&port| port != 0)
            .ok_or("invalid --server port")?;
        let host = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host);
        if host.is_empty()
            || host.chars().any(|c| c.is_whitespace() || c.is_control())
            || (host.contains(':') && host.parse::<std::net::Ipv6Addr>().is_err())
            || realm
                .as_ref()
                .is_some_and(|realm| realm.is_empty() || realm.chars().any(char::is_whitespace))
        {
            return Err("invalid session host or realm".into());
        }
        Ok(Self {
            host: host.into(),
            port,
            realm,
            password: None,
            pin: None,
        })
    }
}

/// REF-034: a replay whose session report failed, with the report's text-edge regions (#67 19825): how many of its
/// failing regions are marked as text edges, and, when they are its only failures, their names.
#[derive(Clone, Debug, Default, PartialEq, Eq, thiserror::Error)]
#[error("checkpoint exceeded tolerance; see session summary")]
pub(super) struct Exceeded {
    pub text_edge_regions: usize,
    pub only_text_edges: Vec<String>,
}

pub(super) fn validate(folder: &Path) -> Result<()> {
    model::Recording::read(folder, false)?;
    Ok(())
}

pub(super) fn is_session(file: &Path) -> Result<bool> {
    use std::io::Read as _;
    let limit = cs_engine::capture::model::MAX_CAPTURE_BYTES as u64;
    let mut bytes = Vec::new();
    File::open(file)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("capture manifest exceeds 1 MiB".into());
    }
    let manifest: toml::Table = toml::from_slice(&bytes)?;
    Ok(manifest.get("kind").and_then(toml::Value::as_str) == Some("session"))
}

#[allow(
    clippy::too_many_arguments,
    reason = "a reference replay's inputs from the capture runner"
)]
pub(super) fn execute_reference(
    file: &Path,
    sidecars: Option<(
        cs_engine::capture::model::Capture,
        String,
        Option<String>,
        Vec<String>,
    )>,
    root: &Path,
    release: &Path,
    source: Arc<Content>,
    out: &Path,
    gpu: &mut Option<GpuDevice>,
    warnings: &mut Vec<String>,
    fit: Option<&fit::Request>,
    world_rate: Option<f64>,
) -> Result<()> {
    use super::timeline::CURRENT_MILESTONE;
    let folder = file.parent().ok_or("capture manifest has no parent directory")?;
    let recording = match sidecars {
        Some((capture, id, image, warnings)) => {
            model::Recording::read_sidecars(folder, capture, id, image, warnings)?
        }
        None => model::Recording::read(folder, false)?,
    };
    // Q-1996: the files' `NO_ARRIVE` warnings of a capture without `setup = "shared"`.
    warnings.extend(recording.arrivals.iter().map(|(_, warning)| warning.clone()));
    if let Some(milestone) = recording
        .manifest
        .milestone
        .filter(|&milestone| milestone > CURRENT_MILESTONE)
    {
        return Err(super::runner::LaterMilestone(milestone).into());
    }
    let local = server::Embedded::start(&recording, &source, release, root)?;
    // Q-1967: a replaced constants table that is the client's too reaches it as the same copy of the release.
    let source = match &local.client_release {
        Some(copy) => Content::open(copy)?,
        None => source,
    };
    let run = execute_recording(
        recording,
        source,
        Target::Embedded(&local),
        (root, out),
        gpu,
        false,
        warnings,
        fit,
        world_rate,
    );
    let stopped = local.shutdown();
    if run? {
        stopped?;
        Ok(())
    } else {
        Err("checkpoint exceeded tolerance; see session summary".into())
    }
}

/// Replays the session at `folder` against `server`; a failing report is an [`Exceeded`] error.
pub(super) fn execute(
    folder: &Path,
    source: Arc<Content>,
    server: &Endpoint,
    out: &Path,
    gpu: &mut Option<GpuDevice>,
    record: bool,
    warnings: &mut Vec<String>,
) -> Result<bool> {
    let recording = model::Recording::read(folder, record)?;
    warnings.extend(recording.arrivals.iter().map(|(_, warning)| warning.clone()));
    execute_recording(
        recording,
        source,
        Target::External(server),
        (folder, out),
        gpu,
        record,
        warnings,
        None,
        None,
    )
}

/// Replays `recording`; the run's own `NO_ARRIVE` warnings (Q-1996) go to `warnings`, whether it passes or not. A
/// failing report is an [`Exceeded`] error, after any error of the run itself.
#[allow(
    clippy::too_many_arguments,
    reason = "a replay's recording, target and outputs, its warnings, the developer facing fit and the world rate"
)]
fn execute_recording(
    recording: model::Recording,
    source: Arc<Content>,
    target: Target<'_>,
    (font_root, out): (&Path, &Path),
    gpu: &mut Option<GpuDevice>,
    record: bool,
    warnings: &mut Vec<String>,
    fit: Option<&fit::Request>,
    world_rate: Option<f64>,
) -> Result<bool> {
    let output = out.join(recording.manifest.name());
    let gpu = match gpu {
        Some(gpu) => gpu,
        None => gpu.insert(GpuDevice::headless()?),
    };
    let mut live = live::Live::open_at(&recording, source, target, font_root, gpu, record, world_rate)?;
    live.notes.extend(recording.warnings.iter().cloned());
    live.notes
        .extend(recording.arrivals.iter().map(|(_, warning)| warning.clone()));
    if record {
        let output = out.join("session").join(recording.manifest.name());
        let mut writer = Recorder::new(&recording, output)?;
        let run = live.drive(&recording, None, Some(&mut writer));
        warnings.append(&mut live.warnings);
        run?;
        writer.finish(live.link.borrow().rows(), &live.notes)?;
        return Ok(true);
    }
    // REF-017 (Q-2098): a capture larger than 1024 × 768 replays its steps at its own viewport and, as a front-end
    // capture there, compares no frame.
    // Q-2100: it reports `replayed` once its steps ran with every window its `windows` lists open at each mark.
    if fit.is_none() && super::runner::placement_viewport(recording.manifest.viewport()) {
        live.listed = Some(live::ListedWindows::new(&recording));
        let run = live.drive(&recording, None, None);
        warnings.append(&mut live.warnings);
        run?;
        live.listed.take().map_or(Ok(()), |listed| listed.finish())?;
        return Err(super::runner::Replayed.into());
    }
    if let Some(request) = fit {
        live.fit = Some(fit::Fit::new(request, &recording, &output)?);
    }
    // Q-2044: a window region's override names a window the registry has.
    report::check_window_tolerances(&recording, |name| {
        live.front.content.profile.front_data().windows.contains_key(name)
    })?;
    let mut report = report::Report::new(&recording, &output)?;
    let run = live.drive(&recording, Some(&mut report), None);
    warnings.append(&mut live.warnings);
    // REF-035 (Q-1993): a replay with the developer facing fit ends with the fit, and writes no report.
    if let Some(fit) = live.fit.take() {
        run?;
        return fit.finish();
    }
    let interruption = run.as_ref().err().map(ToString::to_string);
    let outcome = report.finish(&live.notes, interruption.as_deref())?;
    run?;
    if outcome.passed {
        Ok(true)
    } else {
        Err(Exceeded {
            text_edge_regions: outcome.text_edge_regions,
            only_text_edges: outcome.only_text_edges,
        }
        .into())
    }
}

struct Recorder<'a> {
    recording: &'a model::Recording,
    out: PathBuf,
    frames: BufWriter<File>,
    previous: Option<cs_render::RgbaImage>,
    last: Option<f64>,
    windows: BTreeMap<String, Vec<report::Window>>,
    stills: BTreeSet<u64>,
}

impl<'a> Recorder<'a> {
    fn new(recording: &'a model::Recording, out: PathBuf) -> Result<Self> {
        fs::create_dir_all(out.parent().ok_or("session directory has no parent")?)?;
        fs::create_dir(&out)?;
        for file in ["capture.toml", &recording.manifest.session.steps] {
            fs::copy(recording.folder.join(file), out.join(file))?;
        }
        let rate = recording.manifest.session.rate;
        // REF-030 (Q-1847): a still is the frame at its row's `t`; its `settle` adds no delay.
        let stills = recording
            .checkpoints
            .iter()
            .filter(|checkpoint| checkpoint.kind == model::Kind::Still)
            .filter_map(|checkpoint| model::tick(checkpoint.t, rate))
            .collect();
        let mut frames = Self::csv(&out, recording.manifest.session.frame_times())?;
        writeln!(frames, "file,t")?;
        Ok(Self {
            out,
            frames,
            stills,
            recording,
            previous: None,
            last: None,
            windows: BTreeMap::new(),
        })
    }

    fn csv(out: &Path, path: &str) -> Result<BufWriter<File>> {
        let path = out.join(path);
        fs::create_dir_all(path.parent().ok_or("recording CSV has no parent directory")?)?;
        Ok(BufWriter::new(File::create_new(path)?))
    }

    fn wants(&self, tick: u64) -> bool {
        let t = tick as f64 / self.recording.manifest.session.rate;
        self.stills.contains(&tick)
            || self.last.is_none_or(|last| t - last >= 1.0 - 1e-8)
            || self.recording.checkpoints.iter().any(|checkpoint| {
                checkpoint.kind == model::Kind::Motion
                    && (checkpoint.t - 1e-6..=checkpoint.t + checkpoint.settle + 1e-6).contains(&t)
            })
    }

    fn frame(&mut self, tick: u64, image: cs_render::RgbaImage, windows: &[report::Window]) -> Result<()> {
        let t = tick as f64 / self.recording.manifest.session.rate;
        self.last = Some(t);
        if self
            .previous
            .as_ref()
            .is_some_and(|previous| previous.rgba == image.rgba)
        {
            return Ok(());
        }
        let file = model::frame_file(tick);
        images::write_png(&self.out.join(&file), &image)?;
        writeln!(self.frames, "{file},{t:.9}")?;
        self.windows.insert(file, windows.to_vec());
        self.previous = Some(image);
        Ok(())
    }

    fn finish(mut self, traffic: &[model::Traffic], notes: &[String]) -> Result<()> {
        self.frames.flush()?;
        let rate = self.recording.manifest.session.rate;
        let mut checkpoints = Self::csv(&self.out, self.recording.manifest.session.checkpoints())?;
        writeln!(checkpoints, "name,t,frame,kind,settle,draw_rate")?;
        for row in &self.recording.checkpoints {
            let frame = model::tick(row.t, rate).ok_or("checkpoint outside the session")?;
            writeln!(
                checkpoints,
                "{},{},{},{},{},{}",
                row.name,
                row.t,
                frame,
                row.kind.name(),
                row.settle,
                rate
            )?;
        }
        checkpoints.flush()?;
        let mut file = Self::csv(&self.out, self.recording.manifest.session.traffic())?;
        writeln!(file, "t,direction,message,fields,bundled")?;
        for row in traffic {
            writeln!(
                file,
                "{:.9},{},{},{},{}",
                row.t,
                row.direction.name(),
                row.message,
                model::csv_field(&row.fields),
                u8::from(row.bundled)
            )?;
        }
        file.flush()?;
        report::json(
            &self.out.join("recording.json"),
            &serde_json::json!({"setup_notes": notes, "windows": self.windows}),
        )?;
        // Verify that the recording can be consumed as a reference before claiming success.
        model::Recording::read(&self.out, false)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    #[test]
    fn t_ref_03_skips_when_the_reference_root_has_no_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("reference");
        let content = dir.path().join("content");
        let report = dir.path().join("report");
        for path in [&root, &content] {
            std::fs::create_dir(path).unwrap();
        }
        let args = [
            OsString::from("--dev"),
            OsString::from("--run-captures"),
            root.into_os_string(),
            OsString::from("--content"),
            content.into_os_string(),
            OsString::from("--report"),
            report.clone().into_os_string(),
        ];
        assert!(
            super::super::runner::Command::parse(&args)
                .unwrap()
                .execute()
                .unwrap()
        );
        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(report.join("report.json")).unwrap()).unwrap();
        assert_eq!(
            report["session_skip_reason"],
            "reference session/ folder is missing"
        );
        assert_eq!(report["failed"], 0);
    }

    /// REF-030 (Q-1847): a recording keeps each still's frame at its row's `t`; its `settle` adds no delay.
    #[test]
    fn q1847_recording_keeps_a_stills_frame_at_its_t() {
        let dir = tempfile::tempdir().unwrap();
        let template = dir.path().join("template");
        std::fs::create_dir(&template).unwrap();
        std::fs::write(
            template.join("capture.toml"),
            "id = \"synthetic\"\nkind = \"session\"\n[session]\nrate = 20\nsteps = \"steps.toml\"\n\
             video = \"frames/frame-%05d.png\"\n[session.start]\n\
             character = { race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }\n",
        )
        .unwrap();
        std::fs::write(
            template.join("steps.toml"),
            "[[step]]\nt = 0.5\naction = 'mark'\nname = 'rest'\nkind = 'still'\nsettle = 1.0\n",
        )
        .unwrap();
        std::fs::write(
            template.join("checkpoints.csv"),
            "name,t,frame,kind,settle,draw_rate\nrest,0.5,10,still,1.0,20\n",
        )
        .unwrap();
        let recording = super::model::Recording::read(&template, true).unwrap();
        let recorder = super::Recorder::new(&recording, dir.path().join("out")).unwrap();
        assert_eq!(recorder.stills.iter().copied().collect::<Vec<_>>(), [10]);
    }
}

//! REF-030–034 live play session recording, replay, and comparison.

mod arrive;
mod bots;
pub(super) mod input;
mod live;
mod model;
mod rankings;
mod report;
mod server;
mod setup;
pub(super) mod smoke;
mod start;
mod traffic;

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
) -> Result<()> {
    use super::timeline::CURRENT_MILESTONE;
    let folder = file.parent().ok_or("capture manifest has no parent directory")?;
    let recording = match sidecars {
        Some((capture, id, image, warnings)) => {
            model::Recording::read_sidecars(folder, capture, id, image, warnings)?
        }
        None => model::Recording::read(folder, false)?,
    };
    if let Some(milestone) = recording
        .manifest
        .milestone
        .filter(|&milestone| milestone > CURRENT_MILESTONE)
    {
        return Err(super::runner::LaterMilestone(milestone).into());
    }
    let local = server::Embedded::start(&recording, &source, release)?;
    let run = execute_recording(recording, source, Target::Embedded(&local), root, out, gpu, false);
    let stopped = local.shutdown();
    if run? {
        stopped?;
        Ok(())
    } else {
        Err("checkpoint exceeded tolerance; see session summary".into())
    }
}

pub(super) fn execute(
    folder: &Path,
    source: Arc<Content>,
    server: &Endpoint,
    out: &Path,
    gpu: &mut Option<GpuDevice>,
    record: bool,
) -> Result<bool> {
    let recording = model::Recording::read(folder, record)?;
    execute_recording(
        recording,
        source,
        Target::External(server),
        folder,
        out,
        gpu,
        record,
    )
}

fn execute_recording(
    recording: model::Recording,
    source: Arc<Content>,
    target: Target<'_>,
    font_root: &Path,
    out: &Path,
    gpu: &mut Option<GpuDevice>,
    record: bool,
) -> Result<bool> {
    let output = out.join(recording.manifest.name());
    let gpu = match gpu {
        Some(gpu) => gpu,
        None => gpu.insert(GpuDevice::headless()?),
    };
    let mut live = live::Live::open(&recording, source, target, font_root, gpu, record)?;
    live.notes.extend(recording.warnings.iter().cloned());
    if let Some(vary) = &recording.manifest.vary {
        live.notes.push(format!(
            "session variation uses authored masks; no derived variation mask ({})",
            vary.why
        ));
    }
    if record {
        let output = out.join("session").join(recording.manifest.name());
        let mut writer = Recorder::new(&recording, output)?;
        live.drive(&recording, None, Some(&mut writer))?;
        writer.finish(live.link.borrow().rows(), &live.notes)?;
        return Ok(true);
    }
    let mut report = report::Report::new(&recording, &output)?;
    let run = live.drive(&recording, Some(&mut report), None);
    let interruption = run.as_ref().err().map(ToString::to_string);
    let passed = report.finish(&live.notes, interruption.as_deref())?;
    run.map(|()| passed)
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
        let stills = recording
            .checkpoints
            .iter()
            .filter(|checkpoint| checkpoint.kind == model::Kind::Still)
            .filter_map(|checkpoint| model::tick(checkpoint.t + checkpoint.settle, rate))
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
}

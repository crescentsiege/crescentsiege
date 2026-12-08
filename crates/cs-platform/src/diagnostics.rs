//! System, GPU, and application diagnostics report and `--diagnostics` CLI helper
//! (PLAT-062, ARCH-123).
//!
//! Collects OS, CPU, memory (via `sysinfo`), and GPU adapters and their features
//! (via `wgpu::Instance::enumerate_adapters`, without creating a window), plus
//! caller-supplied sections for display modes, audio devices, and the effective
//! configuration. Omits hostnames, usernames, and environment variables.

use std::fmt::{self, Write as _};
use std::io;
use std::process::ExitCode;

use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};

/// Extra named section appended to a [`DiagnosticsReport`] (PLAT-062).
///
/// Other modules supply display modes, audio devices, and effective configuration
/// (with secrets omitted per ARCH-123) through this type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticSection {
    /// Section heading printed in the diagnostics report.
    pub title: String,
    /// Pre-formatted UTF-8 body lines for this section.
    pub body: String,
}

impl DiagnosticSection {
    /// Creates a named section from free-form UTF-8 text.
    #[must_use]
    pub fn text(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
        }
    }

    /// Creates a named section from key-value entries.
    #[must_use]
    pub fn key_values<I, K, V>(title: impl Into<String>, entries: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut body = String::new();
        for (k, v) in entries {
            let _ = writeln!(body, "{}: {}", k.as_ref(), v.as_ref());
        }
        Self {
            title: title.into(),
            body: body.trim_end().to_owned(),
        }
    }
}

/// Configuration for building a [`DiagnosticsReport`].
#[derive(Debug, Clone)]
pub struct DiagnosticsConfig {
    /// Optional program name displayed in the report header.
    pub program_name: Option<String>,
    /// Optional program version displayed in the report header.
    pub program_version: Option<String>,
    /// Additional caller-provided sections (display modes, audio devices, effective config).
    pub extra_sections: Vec<DiagnosticSection>,
    /// Whether to probe GPU adapters via `wgpu` (defaults to `true`).
    pub enumerate_gpu: bool,
}

impl Default for DiagnosticsConfig {
    fn default() -> Self {
        Self {
            program_name: None,
            program_version: None,
            extra_sections: Vec::new(),
            enumerate_gpu: true,
        }
    }
}

impl DiagnosticsConfig {
    /// Creates a configuration with `program_name` and `program_version`.
    #[must_use]
    pub fn for_program(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            program_name: Some(name.into()),
            program_version: Some(version.into()),
            extra_sections: Vec::new(),
            enumerate_gpu: true,
        }
    }

    /// Appends an extra named section to the report.
    #[must_use]
    pub fn with_section(mut self, section: DiagnosticSection) -> Self {
        self.extra_sections.push(section);
        self
    }

    /// Appends multiple extra named sections to the report.
    #[must_use]
    pub fn with_sections(mut self, sections: impl IntoIterator<Item = DiagnosticSection>) -> Self {
        self.extra_sections.extend(sections);
        self
    }
}

/// Summary of host OS, CPU, and memory collected via `sysinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemSummary {
    /// Operating system name and version.
    pub os: String,
    /// Kernel version, if reported by the OS.
    pub kernel: Option<String>,
    /// CPU target architecture (`std::env::consts::ARCH`).
    pub arch: String,
    /// CPU brand/model string.
    pub cpu_brand: String,
    /// Physical CPU core count, if available.
    pub physical_cores: Option<usize>,
    /// Logical CPU core (hardware thread) count.
    pub logical_cores: usize,
    /// Total physical RAM in bytes.
    pub total_memory_bytes: u64,
    /// Available physical RAM in bytes.
    pub available_memory_bytes: u64,
}

/// Summary of one GPU adapter reported by `wgpu`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuAdapterSummary {
    /// Adapter name reported by the driver.
    pub name: String,
    /// PCI vendor ID.
    pub vendor: u32,
    /// PCI device ID.
    pub device: u32,
    /// Device class (`DiscreteGpu`, `IntegratedGpu`, `Cpu`, etc.).
    pub device_type: String,
    /// Graphics backend (`Vulkan`, `Metal`, `Dx12`, `Gl`, etc.).
    pub backend: String,
    /// Driver name.
    pub driver: String,
    /// Additional driver version/info string.
    pub driver_info: String,
    /// Formatted set of supported `wgpu::Features`.
    pub features: String,
    /// Key `wgpu::Limits` summary.
    pub limits_summary: String,
}

/// Complete diagnostics report ready to format as plain UTF-8 text (PLAT-062).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticsReport {
    /// Optional program name.
    pub program_name: Option<String>,
    /// Optional program version.
    pub program_version: Option<String>,
    /// Host OS, CPU, and memory information.
    pub system: SystemSummary,
    /// Enumerated GPU adapters (empty when no GPU/driver is available).
    pub gpu_adapters: Vec<GpuAdapterSummary>,
    /// Note recorded when GPU enumeration was skipped or failed.
    pub gpu_note: Option<String>,
    /// Caller-supplied extra sections (display modes, audio devices, effective config).
    pub extra_sections: Vec<DiagnosticSection>,
}

impl DiagnosticsReport {
    /// Collects a diagnostics report according to `config`.
    ///
    /// Does not require a window or display server; if no GPU adapters are available,
    /// the report cleanly records that none were found.
    #[must_use]
    pub fn collect(config: &DiagnosticsConfig) -> Self {
        let system = collect_system_summary();
        let (gpu_adapters, gpu_note) = if config.enumerate_gpu {
            collect_gpu_adapters()
        } else {
            (Vec::new(), Some("GPU enumeration disabled.".to_owned()))
        };

        Self {
            program_name: config.program_name.clone(),
            program_version: config.program_version.clone(),
            system,
            gpu_adapters,
            gpu_note,
            extra_sections: config.extra_sections.clone(),
        }
    }

    /// Formats the diagnostics report as plain UTF-8 text.
    #[must_use]
    pub fn format_text(&self) -> String {
        let mut out = String::with_capacity(2048);
        let _ = writeln!(out, "=== Crescent Siege Diagnostics Report ===");
        if let Some(ref name) = self.program_name {
            match &self.program_version {
                Some(ver) => {
                    let _ = writeln!(out, "Program: {name} {ver}");
                }
                None => {
                    let _ = writeln!(out, "Program: {name}");
                }
            }
        }
        let _ = writeln!(out);

        let _ = writeln!(out, "[OS]");
        let _ = writeln!(out, "OS: {}", self.system.os);
        if let Some(ref kernel) = self.system.kernel {
            let _ = writeln!(out, "Kernel: {kernel}");
        }
        let _ = writeln!(out, "Architecture: {}", self.system.arch);
        let _ = writeln!(out);

        let _ = writeln!(out, "[CPU]");
        let _ = writeln!(out, "Model: {}", self.system.cpu_brand);
        match self.system.physical_cores {
            Some(phys) => {
                let _ = writeln!(
                    out,
                    "Cores: {phys} physical, {} logical",
                    self.system.logical_cores
                );
            }
            None => {
                let _ = writeln!(out, "Cores: {} logical", self.system.logical_cores);
            }
        }
        let _ = writeln!(out);

        let _ = writeln!(out, "[Memory]");
        let _ = writeln!(
            out,
            "Total: {} ({} bytes)",
            format_mib(self.system.total_memory_bytes),
            self.system.total_memory_bytes
        );
        let _ = writeln!(
            out,
            "Available: {} ({} bytes)",
            format_mib(self.system.available_memory_bytes),
            self.system.available_memory_bytes
        );
        let _ = writeln!(out);

        let _ = writeln!(out, "[GPU Adapters]");
        if let Some(ref note) = self.gpu_note {
            let _ = writeln!(out, "{note}");
        } else if self.gpu_adapters.is_empty() {
            let _ = writeln!(out, "No GPU adapters available.");
        } else {
            for (idx, adapter) in self.gpu_adapters.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "Adapter {idx}: {} ({}, {})",
                    adapter.name, adapter.device_type, adapter.backend
                );
                let _ = writeln!(
                    out,
                    "  PCI ID: vendor=0x{:04x} device=0x{:04x}",
                    adapter.vendor, adapter.device
                );
                let driver_line = format!("{} {}", adapter.driver.trim(), adapter.driver_info.trim());
                let driver_trimmed = driver_line.trim();
                if !driver_trimmed.is_empty() {
                    let _ = writeln!(out, "  Driver: {driver_trimmed}");
                }
                let _ = writeln!(out, "  Features: {}", adapter.features);
                let _ = writeln!(out, "  Limits: {}", adapter.limits_summary);
            }
        }

        for section in &self.extra_sections {
            let _ = writeln!(out);
            let _ = writeln!(out, "[{}]", section.title);
            if section.body.trim().is_empty() {
                let _ = writeln!(out, "(none)");
            } else {
                let _ = writeln!(out, "{}", section.body.trim_end());
            }
        }

        out
    }
}

impl fmt::Display for DiagnosticsReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_text())
    }
}

fn format_mib(bytes: u64) -> String {
    let mib = bytes / (1024 * 1024);
    format!("{mib} MiB")
}

fn collect_system_summary() -> SystemSummary {
    let refresh = RefreshKind::nothing()
        .with_memory(MemoryRefreshKind::everything())
        .with_cpu(CpuRefreshKind::everything());
    let sys = System::new_with_specifics(refresh).ok();

    let os = System::long_os_version().unwrap_or_else(|_| {
        let name = System::name().unwrap_or_else(|_| std::env::consts::OS.to_owned());
        match System::os_version() {
            Ok(ver) if !ver.is_empty() => format!("{name} {ver}"),
            _ => name,
        }
    });
    let kernel = System::kernel_version().ok().filter(|s| !s.is_empty());

    let (cpu_brand, logical_cores, total_memory_bytes, available_memory_bytes) = match sys {
        Some(ref s) => {
            let cpus = s.cpus();
            let brand = cpus
                .first()
                .map(|cpu| cpu.brand().trim().to_owned())
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| "unknown".to_owned());
            (brand, cpus.len(), s.total_memory(), s.available_memory())
        }
        None => {
            let cores = std::thread::available_parallelism()
                .map(std::num::NonZeroUsize::get)
                .unwrap_or(0);
            ("unknown".to_owned(), cores, 0, 0)
        }
    };

    let physical_cores = System::physical_core_count().ok();

    SystemSummary {
        os,
        kernel,
        arch: std::env::consts::ARCH.to_owned(),
        cpu_brand,
        physical_cores,
        logical_cores,
        total_memory_bytes,
        available_memory_bytes,
    }
}

#[cfg(feature = "gpu-diagnostics")]
fn collect_gpu_adapters() -> (Vec<GpuAdapterSummary>, Option<String>) {
    // A driver that panics while listing adapters is reported as no adapters, not a crash (ENG-049).
    let result = crate::crash::catch_panic(|| {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
        adapters
            .into_iter()
            .map(|adapter| {
                let info = adapter.get_info();
                let features = adapter.features();
                let limits = adapter.limits();
                GpuAdapterSummary {
                    name: info.name,
                    vendor: info.vendor,
                    device: info.device,
                    device_type: format!("{:?}", info.device_type),
                    backend: format!("{:?}", info.backend),
                    driver: info.driver,
                    driver_info: info.driver_info,
                    features: format!("{features:?}"),
                    limits_summary: format!(
                        "max_texture_2d={}, max_bind_groups={}, max_buffer_size={}",
                        limits.max_texture_dimension_2d, limits.max_bind_groups, limits.max_buffer_size,
                    ),
                }
            })
            .collect::<Vec<_>>()
    });

    match result {
        Ok(adapters) => (adapters, None),
        Err(_) => (
            Vec::new(),
            Some("No GPU adapters available (adapter enumeration failed).".to_owned()),
        ),
    }
}

#[cfg(not(feature = "gpu-diagnostics"))]
fn collect_gpu_adapters() -> (Vec<GpuAdapterSummary>, Option<String>) {
    (
        Vec::new(),
        Some("No GPU adapters available (not built with GPU diagnostics).".to_owned()),
    )
}

/// Returns `true` if `args` contains the `--diagnostics` flag (before any `--` separator).
pub fn has_diagnostics_flag<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    for arg in args {
        let s = arg.as_ref();
        if s == "--" {
            return false;
        }
        if s == "--diagnostics" {
            return true;
        }
    }
    false
}

/// Checks `args` for `--diagnostics`; if present, builds the report, writes it to `out`,
/// and returns `Some(ExitCode::SUCCESS)` (PLAT-062).
///
/// Returns `None` when `--diagnostics` is not present so the program can continue startup.
pub fn handle_diagnostics_flag_to<I, S, F, W>(args: I, out: &mut W, build_config: F) -> Option<ExitCode>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
    F: FnOnce() -> DiagnosticsConfig,
    W: io::Write,
{
    if !has_diagnostics_flag(args) {
        return None;
    }

    let config = build_config();
    let report = DiagnosticsReport::collect(&config);
    let _ = out.write_all(report.format_text().as_bytes());
    let _ = out.flush();
    Some(ExitCode::SUCCESS)
}

/// Checks `args` for `--diagnostics`; if present, prints the report to stdout and
/// returns `Some(ExitCode::SUCCESS)` (PLAT-062).
pub fn handle_diagnostics_flag<I, S, F>(args: I, build_config: F) -> Option<ExitCode>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
    F: FnOnce() -> DiagnosticsConfig,
{
    let mut stdout = io::stdout().lock();
    handle_diagnostics_flag_to(args, &mut stdout, build_config)
}

/// Convenience helper for a program's `main`: checks `std::env::args().skip(1)` for
/// `--diagnostics`, prints the diagnostics report to stdout, and returns
/// `Some(ExitCode::SUCCESS)` so `main` can exit immediately with code 0 (PLAT-062).
pub fn maybe_run_diagnostics<F>(build_config: F) -> Option<ExitCode>
where
    F: FnOnce() -> DiagnosticsConfig,
{
    handle_diagnostics_flag(std::env::args().skip(1), build_config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] // PLAT-062: OS, CPU, memory, GPU adapters with features, and the caller's sections.
    fn plat_062_report_lists_every_section_and_the_flag_exits() {
        let report = DiagnosticsReport {
            program_name: Some("cs-client".into()),
            program_version: Some("1.2.3".into()),
            system: SystemSummary {
                os: "Test OS 1".into(),
                kernel: Some("9.9".into()),
                arch: "x86_64".into(),
                cpu_brand: "Test CPU".into(),
                physical_cores: Some(4),
                logical_cores: 8,
                total_memory_bytes: 8 << 30,
                available_memory_bytes: 2 << 30,
            },
            gpu_adapters: vec![GpuAdapterSummary {
                name: "Test GPU".into(),
                vendor: 0x1234,
                device: 0xabcd,
                device_type: "DiscreteGpu".into(),
                backend: "Vulkan".into(),
                driver: "driver".into(),
                driver_info: "7".into(),
                features: "TEXTURE_COMPRESSION_BC".into(),
                limits_summary: "max_texture_dimension_2d=8192".into(),
            }],
            gpu_note: None,
            extra_sections: vec![
                DiagnosticSection::key_values("Display Modes", [("Monitor 0", "1920x1080 @ 60 Hz")]),
                DiagnosticSection::text("Audio Devices", ""),
                DiagnosticSection::key_values("Configuration", [("log.level", "info [default]")]),
            ],
        };
        let text = report.format_text();
        for expected in [
            "Program: cs-client 1.2.3",
            "[OS]\nOS: Test OS 1\nKernel: 9.9\nArchitecture: x86_64",
            "[CPU]\nModel: Test CPU\nCores: 4 physical, 8 logical",
            "[Memory]\nTotal: 8192 MiB (8589934592 bytes)\nAvailable: 2048 MiB",
            "Adapter 0: Test GPU (DiscreteGpu, Vulkan)",
            "  PCI ID: vendor=0x1234 device=0xabcd",
            "  Driver: driver 7",
            "  Features: TEXTURE_COMPRESSION_BC",
            "[Display Modes]\nMonitor 0: 1920x1080 @ 60 Hz",
            "[Audio Devices]\n(none)",
            "[Configuration]\nlog.level: info [default]",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in\n{text}");
        }

        assert!(!has_diagnostics_flag(["--", "--diagnostics"]));
        let mut out = Vec::new();
        assert_eq!(
            handle_diagnostics_flag_to(["--headless"], &mut out, || unreachable!()),
            None
        );
        assert!(out.is_empty());
        let config = || {
            DiagnosticsConfig {
                enumerate_gpu: false,
                ..DiagnosticsConfig::for_program("cs-client", "1.2.3")
            }
            .with_section(DiagnosticSection::text("Configuration", "log.level = info"))
        };
        assert_eq!(
            handle_diagnostics_flag_to(["--diagnostics"], &mut out, config),
            Some(ExitCode::SUCCESS)
        );
        let printed = String::from_utf8(out).unwrap();
        assert!(
            printed.contains("[OS]") && printed.contains("[Memory]"),
            "{printed}"
        );
        assert!(printed.contains("GPU enumeration disabled."), "{printed}");
        assert!(printed.contains("[Configuration]\nlog.level = info"), "{printed}");
    }
}

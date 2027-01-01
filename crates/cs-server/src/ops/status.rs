//! The status numbers of SRV-030, logged every `[server] status_interval` and printed by
//! `cs-server status` (SRV-031).

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cs_storage::StorageHandle;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::time::{MissedTickBehavior, interval_at};
use tracing::info;

use super::registry::{Connections, by_state, state_name};
use crate::net::HostedWorld;

/// Connections in one protocol state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateCount {
    pub state: String,
    pub count: usize,
}

/// One hosted zone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ZoneReport {
    pub id: u16,
    /// The event room (ROM-043), 0 for the ordinary zone; a report without it reads as 0.
    #[serde(default)]
    pub room: u16,
    pub available: bool,
    pub characters: Option<u32>,
    pub tick_mean_ms: Option<f64>,
    pub tick_worst_ms: Option<f64>,
    pub queue_depth: Option<usize>,
    /// Cumulative inputs discarded by the per-tick cap.
    pub dropped_inputs: Option<u64>,
    /// Cumulative inputs that waited for room in their session queue (none is refused).
    pub input_overflow: Option<u64>,
}

/// One hosted world.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldReport {
    pub id: u16,
    pub name: String,
    pub characters: u32,
    pub capacity: u32,
    pub zones: Vec<ZoneReport>,
}

/// Tick time over every zone that measures it: the mean of the zones' means and the worst tick.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TickReport {
    pub mean_ms: Option<f64>,
    pub worst_ms: Option<f64>,
}

/// Queue depths: connections' outbound queues and the zones' command queues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueReport {
    pub outbound_total: usize,
    pub outbound_max: usize,
    pub zone_commands: Option<usize>,
}

/// The storage task's bounded queue (ARCH-081).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageReport {
    pub queued: usize,
    pub capacity: usize,
    pub retries: usize,
}

/// The numbers of SRV-030, as logged and as answered on the status socket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusReport {
    pub uptime_secs: u64,
    pub shutting_down: bool,
    pub connections: usize,
    pub by_state: Vec<StateCount>,
    pub worlds: Vec<WorldReport>,
    pub tick: TickReport,
    pub queues: QueueReport,
    pub storage: StorageReport,
    /// Log lines dropped since start because the log queue was full (SRV-010, ARCH-120).
    #[serde(default)]
    pub log_dropped_lines: u64,
}

struct Opt<T>(Option<T>);

impl<T: fmt::Display> fmt::Display for Opt<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(value) => value.fmt(f),
            None => f.write_str("-"),
        }
    }
}

/// ROM-043: an event room after its zone (`/3`), nothing for the ordinary zone.
struct Room(u16);

impl fmt::Display for Room {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == 0 {
            Ok(())
        } else {
            write!(f, "/{}", self.0)
        }
    }
}

struct Ms(Option<f64>);

impl fmt::Display for Ms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(ms) if ms > 0.0 && ms < 0.01 => write!(f, "{ms:.6}ms"),
            Some(ms) => write!(f, "{ms:.2}ms"),
            None => f.write_str("-"),
        }
    }
}

impl fmt::Display for StatusReport {
    /// One line: the status line of SRV-030 and the output of `cs-server status`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "uptime {}s; connections {} (",
            self.uptime_secs, self.connections
        )?;
        for (index, state) in self.by_state.iter().enumerate() {
            let separator = if index == 0 { "" } else { ", " };
            write!(f, "{separator}{} {}", state.state, state.count)?;
        }
        f.write_str(")")?;
        for world in &self.worlds {
            write!(
                f,
                "; world {} {:?} characters {}/{} (",
                world.id, world.name, world.characters, world.capacity
            )?;
            for (index, zone) in world.zones.iter().enumerate() {
                let separator = if index == 0 { "" } else { ", " };
                write!(
                    f,
                    "{separator}zone {}{} characters {} tick {}/{} queue {} dropped inputs {} (overflow {}){}",
                    zone.id,
                    Room(zone.room),
                    Opt(zone.characters),
                    Ms(zone.tick_mean_ms),
                    Ms(zone.tick_worst_ms),
                    Opt(zone.queue_depth),
                    Opt(zone.dropped_inputs),
                    Opt(zone.input_overflow),
                    if zone.available { "" } else { " down" }
                )?;
            }
            f.write_str(")")?;
        }
        write!(
            f,
            "; tick mean {} worst {}; queues outbound {} (max {}) zone {}; storage queue {}/{} retries {}; \
             log lines dropped {}",
            Ms(self.tick.mean_ms),
            Ms(self.tick.worst_ms),
            self.queues.outbound_total,
            self.queues.outbound_max,
            Opt(self.queues.zone_commands),
            self.storage.queued,
            self.storage.capacity,
            self.storage.retries,
            self.log_dropped_lines,
        )?;
        if self.shutting_down {
            f.write_str("; shutting down")?;
        }
        Ok(())
    }
}

/// Where the status numbers come from.
pub(crate) struct StatusSource {
    pub(crate) started: Instant,
    pub(crate) connections: Arc<Connections>,
    pub(crate) worlds: Vec<Arc<HostedWorld>>,
    pub(crate) storage: StorageHandle,
    pub(crate) shutting_down: Arc<AtomicBool>,
}

fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

impl StatusSource {
    pub(crate) fn report(&self) -> StatusReport {
        self.build_report(false)
    }

    fn build_report(&self, reset_tick_window: bool) -> StatusReport {
        // One snapshot for the total, the per-state counts and the queue depths.
        let outputs = self.connections.outputs();
        let queued: Vec<usize> = outputs.iter().map(|output| output.outbound_queued()).collect();
        let by_state = by_state(&outputs)
            .into_iter()
            .map(|(state, count)| StateCount {
                state: state_name(state).to_owned(),
                count,
            })
            .collect();

        let mut means = Vec::new();
        let mut worst: Option<Duration> = None;
        let mut zone_commands: Option<usize> = None;
        let worlds = self
            .worlds
            .iter()
            .map(|world| WorldReport {
                id: world.config.id,
                name: world.config.name.clone(),
                characters: world.characters(),
                capacity: world.config.capacity,
                zones: world
                    .running_zones()
                    .into_iter()
                    .map(|(key, zone)| {
                        let sample = zone.status_snapshot(reset_tick_window);
                        if let Some((mean, peak)) = sample.tick_times {
                            means.push(mean);
                            worst = Some(worst.map_or(peak, |seen| seen.max(peak)));
                        }
                        if let Some(depth) = sample.queue_depth {
                            zone_commands = Some(zone_commands.unwrap_or(0).saturating_add(depth));
                        }
                        ZoneReport {
                            id: key.zone,
                            room: key.room,
                            available: sample.available,
                            characters: sample.characters,
                            tick_mean_ms: sample.tick_times.map(|(mean, _)| millis(mean)),
                            tick_worst_ms: sample.tick_times.map(|(_, worst)| millis(worst)),
                            queue_depth: sample.queue_depth,
                            dropped_inputs: Some(sample.dropped_inputs),
                            input_overflow: Some(sample.input_overflow),
                        }
                    })
                    .collect(),
            })
            .collect();
        let mean_ms = (!means.is_empty())
            .then(|| means.iter().map(|mean| millis(*mean)).sum::<f64>() / means.len() as f64);

        StatusReport {
            uptime_secs: self.started.elapsed().as_secs(),
            shutting_down: self.shutting_down.load(Ordering::Relaxed),
            connections: outputs.len(),
            by_state,
            worlds,
            tick: TickReport {
                mean_ms,
                worst_ms: worst.map(millis),
            },
            queues: QueueReport {
                outbound_total: queued.iter().sum(),
                outbound_max: queued.iter().copied().max().unwrap_or(0),
                zone_commands,
            },
            storage: StorageReport {
                queued: self.storage.queue_len(),
                capacity: self.storage.queue_capacity(),
                retries: self.storage.pending_retries_len(),
            },
            // One atomic load: the count the process's log keeps (0 without one).
            log_dropped_lines: crate::logging::dropped_log_lines(),
        }
    }
}

/// Logs the status line every `interval` until `stop` turns true (SRV-030).
pub(crate) async fn log_every(
    source: Arc<StatusSource>,
    interval: Duration,
    mut stop: watch::Receiver<bool>,
) {
    let mut ticks = interval_at(tokio::time::Instant::now() + interval, interval);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            () = async { let _ = stop.wait_for(|stopping| *stopping).await; } => break,
            _ = ticks.tick() => {
                let report = source.build_report(true);
                info!(event = "status", "{report}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_line_prints_every_number_and_dashes_for_unmeasured_ones() {
        let report = StatusReport {
            uptime_secs: 61,
            shutting_down: true,
            connections: 3,
            by_state: vec![
                StateCount {
                    state: "login".into(),
                    count: 1,
                },
                StateCount {
                    state: "in_world".into(),
                    count: 2,
                },
            ],
            worlds: vec![WorldReport {
                id: 1,
                name: "Alpha".into(),
                characters: 2,
                capacity: 1000,
                zones: vec![
                    ZoneReport {
                        id: 1,
                        room: 0,
                        available: true,
                        characters: Some(2),
                        tick_mean_ms: Some(1.5),
                        tick_worst_ms: Some(4.25),
                        queue_depth: Some(3),
                        dropped_inputs: Some(8),
                        input_overflow: Some(1),
                    },
                    ZoneReport {
                        id: 2,
                        room: 0,
                        available: false,
                        characters: None,
                        tick_mean_ms: None,
                        tick_worst_ms: None,
                        queue_depth: None,
                        dropped_inputs: None,
                        input_overflow: None,
                    },
                    ZoneReport {
                        id: 2,
                        room: 3,
                        available: true,
                        characters: Some(4),
                        tick_mean_ms: Some(0.5),
                        tick_worst_ms: Some(0.75),
                        queue_depth: Some(0),
                        dropped_inputs: Some(0),
                        input_overflow: Some(0),
                    },
                ],
            }],
            tick: TickReport {
                mean_ms: Some(1.5),
                worst_ms: Some(4.25),
            },
            queues: QueueReport {
                outbound_total: 5,
                outbound_max: 4,
                zone_commands: Some(3),
            },
            storage: StorageReport {
                queued: 7,
                capacity: 1024,
                retries: 1,
            },
            log_dropped_lines: 12,
        };
        assert_eq!(
            report.to_string(),
            "uptime 61s; connections 3 (login 1, in_world 2); world 1 \"Alpha\" characters 2/1000 \
             (zone 1 characters 2 tick 1.50ms/4.25ms queue 3 dropped inputs 8 (overflow 1), \
             zone 2 characters - tick -/- queue - dropped inputs - (overflow -) down, \
             zone 2/3 characters 4 tick 0.50ms/0.75ms queue 0 dropped inputs 0 (overflow 0)); \
             tick mean 1.50ms worst 4.25ms; queues outbound 5 (max 4) zone 3; storage queue 7/1024 retries 1; \
             log lines dropped 12; shutting down"
        );
        let json = serde_json::to_string(&report).unwrap();
        assert_eq!(serde_json::from_str::<StatusReport>(&json).unwrap(), report);
        // A report from a server that does not count dropped log lines reads as none dropped.
        let older = json.replace(",\"log_dropped_lines\":12", "");
        assert_ne!(older, json);
        let older = serde_json::from_str::<StatusReport>(&older).unwrap();
        assert_eq!(older.log_dropped_lines, 0);
        // ROM-043: a report from a server without rooms reads as every zone's room 0.
        let older = json.replace(",\"room\":0", "").replace(",\"room\":3", "");
        let older = serde_json::from_str::<StatusReport>(&older).unwrap();
        assert!(older.worlds[0].zones.iter().all(|zone| zone.room == 0));
    }
}

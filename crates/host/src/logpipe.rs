//! What a guest writes to the server log, through the host's log and its standard output and
//! error: lines under the guest's name, cleaned, and only so many over time.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use bytes::Bytes;
use soulshale_abi::{log_level, status};
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
use wasmtime_wasi::p2::{OutputStream, Pollable, StreamError};

use crate::rt::Fail;

/// The most lines at once, and the bytes that go with each line a second.
const BURST_LINES: f64 = 1000.0;
const BYTES_PER_LINE: f64 = 1024.0;
/// The longest line kept.
const MAX_LINE: usize = 4096;
/// The most bytes counted for a line shown on the console: more than the server writes of its two
/// texts.
const MAX_SHOWN: usize = 128 * 1024;

/// How much a guest may log now: a second gives back `rate` lines and their bytes.
#[derive(Debug)]
struct Budget {
    rate: f64,
    lines: f64,
    bytes: f64,
    last: Option<Instant>,
    dropped: u64,
}

impl Budget {
    /// Whether a line of `bytes` goes out at `now`; with the lines dropped before it.
    fn take(&mut self, bytes: usize, now: Instant) -> Option<u64> {
        let burst = BURST_LINES.max(self.rate);
        let passed = self
            .last
            .map_or(f64::MAX, |l| now.duration_since(l).as_secs_f64());
        self.last = Some(now);
        self.lines = (self.lines + passed * self.rate).min(burst);
        self.bytes = (self.bytes + passed * self.rate * BYTES_PER_LINE).min(burst * BYTES_PER_LINE);
        // Once it logged too much it is quiet until a second's worth is there again.
        let needed = if self.dropped > 0 { self.rate } else { 1.0 };
        #[allow(clippy::cast_precision_loss, reason = "at most MAX_LINE")]
        let bytes = bytes as f64;
        if self.lines < needed || self.bytes < bytes.max(needed) {
            self.dropped += 1;
            return None;
        }
        self.lines -= 1.0;
        self.bytes -= bytes;
        Some(std::mem::take(&mut self.dropped))
    }
}

/// The way of a guest into the server log.
#[derive(Debug)]
pub struct GuestLog {
    id: String,
    /// The guest's child id (set once it has one).
    plugin: Arc<AtomicU32>,
    budget: Mutex<Budget>,
}

impl GuestLog {
    /// The log of the guest `id` with the child id in `plugin`: `rate` lines a second.
    pub fn new(id: &str, plugin: Arc<AtomicU32>, rate: u32) -> GuestLog {
        GuestLog {
            id: id.to_owned(),
            plugin,
            budget: Mutex::new(Budget {
                rate: f64::from(rate),
                lines: 0.0,
                bytes: 0.0,
                last: None,
                dropped: 0,
            }),
        }
    }

    /// Logs a message, line by line.
    pub fn write(&self, level: u32, message: &str) {
        if message.is_empty() {
            self.line(level, message);
        }
        for line in message.lines() {
            self.line(level, line);
        }
    }

    fn line(&self, level: u32, line: &str) {
        let line = crate::clean::cut(line, MAX_LINE);
        if self.take(level, line.len()) {
            self.log(level, &crate::clean::line(line));
        }
    }

    /// Counts a line of `bytes` the guest shows on the console (`server.show-on-console`) like one
    /// it logs. The server cuts it and escapes its control characters.
    ///
    /// # Errors
    /// `LIMIT`: the guest logs too much now.
    pub fn room(&self, bytes: usize) -> Result<(), Fail> {
        if self.take(log_level::INFO, bytes.min(MAX_SHOWN)) {
            return Ok(());
        }
        Err(Fail::new(
            status::LIMIT,
            "the plugin logs too much, try again later",
        ))
    }

    /// Whether a line of `bytes` goes out now; tells at `level` of the lines dropped before it.
    fn take(&self, level: u32, bytes: usize) -> bool {
        let now = Instant::now();
        let mut budget = self.budget.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(dropped) = budget.take(bytes, now) else {
            if budget.dropped == 1 {
                crate::native::warn(&format!(
                    "{} logs more than {} lines a second; the next lines are dropped \
                     (`log-lines` in permissions.toml allows more)",
                    self.id, budget.rate
                ));
            }
            return false;
        };
        drop(budget);
        if dropped > 0 {
            self.log(level, &format!("({dropped} lines of output dropped)"));
        }
        true
    }

    fn log(&self, level: u32, line: &str) {
        if let Some(l) = crate::layer() {
            let plugin = self.plugin.load(Ordering::Acquire);
            if plugin == 0 {
                crate::native::log(l.root, l.id, level, &format!("{}: {line}", self.id));
            } else {
                crate::native::log(l.root, plugin, level, line);
            }
        }
    }
}

/// Standard output or error: lines to the log at one level.
#[derive(Clone, Debug)]
pub struct LogPipe {
    log: Arc<GuestLog>,
    level: u32,
    line: Arc<Mutex<Vec<u8>>>,
}

impl LogPipe {
    /// A pipe into `log` at `level`.
    pub fn new(log: Arc<GuestLog>, level: u32) -> LogPipe {
        LogPipe {
            log,
            level,
            line: Arc::default(),
        }
    }

    fn write_bytes(&self, data: &[u8]) {
        let mut line = self.line.lock().unwrap_or_else(PoisonError::into_inner);
        for part in data.split_inclusive(|b| *b == b'\n') {
            let text = part.strip_suffix(b"\n").unwrap_or(part);
            let room = MAX_LINE.saturating_sub(line.len()).min(text.len());
            line.extend_from_slice(&text[..room]);
            if text.len() < part.len() {
                self.log.line(self.level, &String::from_utf8_lossy(&line));
                line.clear();
            }
        }
    }
}

impl IsTerminal for LogPipe {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for LogPipe {
    fn p2_stream(&self) -> Box<dyn OutputStream> {
        Box::new(self.clone())
    }

    fn async_stream(&self) -> Box<dyn tokio::io::AsyncWrite + Send + Sync> {
        Box::new(tokio::io::empty())
    }
}

impl OutputStream for LogPipe {
    fn write(&mut self, bytes: Bytes) -> Result<(), StreamError> {
        self.write_bytes(&bytes);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), StreamError> {
        Ok(())
    }

    fn check_write(&mut self) -> Result<usize, StreamError> {
        Ok(64 * 1024)
    }
}

#[async_trait::async_trait]
impl Pollable for LogPipe {
    async fn ready(&mut self) {}
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_burst_goes_out_and_a_flood_does_not() {
        let mut budget = Budget {
            rate: 50.0,
            lines: 0.0,
            bytes: 0.0,
            last: None,
            dropped: 0,
        };
        let start = Instant::now();
        let out = (0..5000).filter(|_| budget.take(100, start).is_some());
        assert_eq!(out.count(), 1000);
        // Quiet until a second's worth is back, then with the number of dropped lines.
        assert_eq!(budget.take(100, start + Duration::from_millis(900)), None);
        let later = start + Duration::from_millis(1100);
        assert_eq!(budget.take(100, later), Some(4001));
        // Large lines count by their bytes.
        let later = start + Duration::from_secs(3600);
        let out = (0..1000).filter(|_| budget.take(MAX_LINE, later).is_some());
        assert_eq!(out.count(), 250);
    }
}

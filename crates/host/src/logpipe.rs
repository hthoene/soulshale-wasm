//! A guest's standard output and error: lines go to the server log under the guest's name,
//! at most [`LINES_PER_SECOND`] a second.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use bytes::Bytes;
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
use wasmtime_wasi::p2::{OutputStream, Pollable, StreamError};

/// The most lines a guest logs per second through standard output and error.
const LINES_PER_SECOND: u32 = 50;
/// The longest line kept.
const MAX_LINE: usize = 4096;

#[derive(Debug)]
struct Inner {
    line: Vec<u8>,
    second: Option<Instant>,
    lines: u32,
    dropped: u32,
}

/// Lines to the log at one level.
#[derive(Clone, Debug)]
pub struct LogPipe {
    /// The guest's child id (set once it has one).
    plugin: Arc<AtomicU32>,
    level: u32,
    inner: Arc<Mutex<Inner>>,
}

impl LogPipe {
    /// A pipe logging under the child id in `plugin` at `level`.
    pub fn new(plugin: Arc<AtomicU32>, level: u32) -> LogPipe {
        LogPipe {
            plugin,
            level,
            inner: Arc::new(Mutex::new(Inner {
                line: Vec::new(),
                second: None,
                lines: 0,
                dropped: 0,
            })),
        }
    }

    fn emit(&self, inner: &mut Inner) {
        let line = String::from_utf8_lossy(&inner.line).into_owned();
        inner.line.clear();
        let now = Instant::now();
        if inner
            .second
            .is_none_or(|s| now.duration_since(s).as_secs() >= 1)
        {
            if inner.dropped > 0 {
                self.log(&format!("({} lines of output dropped)", inner.dropped));
            }
            inner.second = Some(now);
            inner.lines = 0;
            inner.dropped = 0;
        }
        if inner.lines >= LINES_PER_SECOND {
            inner.dropped += 1;
            return;
        }
        inner.lines += 1;
        self.log(&line);
    }

    fn log(&self, line: &str) {
        if let Some(l) = crate::layer() {
            let plugin = self.plugin.load(Ordering::Acquire);
            crate::native::log(
                l.root,
                if plugin == 0 { l.id } else { plugin },
                self.level,
                line,
            );
        }
    }

    fn write_bytes(&self, data: &[u8]) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        for &b in data {
            if b == b'\n' {
                self.emit(&mut inner);
            } else if inner.line.len() < MAX_LINE {
                inner.line.push(b);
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

//! The log panel's source: a `tracing-subscriber` layer that keeps the last events in a bounded
//! ring buffer shared with the panel (DECISIONS.md #10).

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

/// A log level (the five of `tracing`, ordered from the most to the least verbose).
///
/// ```
/// use pragma_editor_core::LogLevel;
/// assert!(LogLevel::Error > LogLevel::Info);
/// assert_eq!(LogLevel::Warn.name(), "WARN");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum LogLevel {
    /// TRACE.
    Trace,
    /// DEBUG.
    Debug,
    /// INFO.
    Info,
    /// WARN.
    Warn,
    /// ERROR.
    Error,
}

impl LogLevel {
    /// The five levels, the least severe first.
    pub const ALL: [Self; 5] = [
        Self::Trace,
        Self::Debug,
        Self::Info,
        Self::Warn,
        Self::Error,
    ];

    /// The upper-case name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Trace => "TRACE",
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }

    const fn bit(self) -> u8 {
        match self {
            Self::Trace => 1,
            Self::Debug => 2,
            Self::Info => 4,
            Self::Warn => 8,
            Self::Error => 16,
        }
    }

    fn from_tracing(level: Level) -> Self {
        match level {
            Level::TRACE => Self::Trace,
            Level::DEBUG => Self::Debug,
            Level::INFO => Self::Info,
            Level::WARN => Self::Warn,
            _ => Self::Error,
        }
    }
}

/// One collected event.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LogRecord {
    /// Its sequence number, from 0, over the buffer's lifetime.
    pub seq: u64,
    /// The level.
    pub level: LogLevel,
    /// The target (normally the module path).
    pub target: String,
    /// The message, then the other fields as `name=value`.
    pub message: String,
}

#[derive(Debug, Default)]
struct Ring {
    records: VecDeque<LogRecord>,
    next_seq: u64,
    dropped: u64,
    counts: [u64; 5],
}

/// The bounded buffer of [`LogRecord`]s: cloned into the [`LogLayer`] (the writer) and the log
/// panel (the reader). When full, the oldest record is dropped and counted.
///
/// ```
/// use pragma_editor_core::{LogBuffer, LogFilter, LogLevel};
/// use tracing_subscriber::layer::SubscriberExt;
///
/// let buffer = LogBuffer::new(100);
/// let subscriber = tracing_subscriber::registry().with(buffer.layer());
/// tracing::subscriber::with_default(subscriber, || {
///     tracing::info!(entity = 3, "selected");
///     tracing::warn!("slow frame");
/// });
/// let records = buffer.snapshot(&LogFilter::all());
/// assert_eq!(records.len(), 2);
/// assert_eq!(records[0].message, "selected entity=3");
/// assert_eq!(buffer.count(LogLevel::Warn), 1);
/// ```
#[derive(Debug, Clone)]
pub struct LogBuffer {
    inner: Arc<Mutex<Ring>>,
    capacity: usize,
}

impl LogBuffer {
    /// A buffer of at most `capacity` records (at least one).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Ring::default())),
            capacity: capacity.max(1),
        }
    }

    /// The capacity.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// A layer writing into this buffer.
    #[must_use]
    pub fn layer(&self) -> LogLayer {
        LogLayer {
            buffer: self.clone(),
        }
    }

    // A panic while the lock was held (in this file nothing panics under it) leaves the ring in
    // a valid state: every mutation is a single push or pop.
    fn lock(&self) -> MutexGuard<'_, Ring> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds a record (the layer does this for every event).
    pub fn push(&self, level: LogLevel, target: &str, message: String) {
        let mut ring = self.lock();
        let seq = ring.next_seq;
        ring.next_seq = seq.wrapping_add(1);
        if let Some(c) = ring.counts.get_mut(level.bit().trailing_zeros() as usize) {
            *c = c.saturating_add(1);
        }
        if ring.records.len() >= self.capacity {
            ring.records.pop_front();
            ring.dropped = ring.dropped.saturating_add(1);
        }
        ring.records.push_back(LogRecord {
            seq,
            level,
            target: target.to_owned(),
            message,
        });
    }

    /// The records kept.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().records.len()
    }

    /// Whether nothing is kept.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lock().records.is_empty()
    }

    /// Records dropped because the buffer was full.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.lock().dropped
    }

    /// Events of a level seen over the buffer's lifetime (dropped ones included).
    #[must_use]
    pub fn count(&self, level: LogLevel) -> u64 {
        self.lock()
            .counts
            .get(level.bit().trailing_zeros() as usize)
            .copied()
            .unwrap_or(0)
    }

    /// The sequence number the next record will get: a cheap "anything new?" check.
    #[must_use]
    pub fn next_seq(&self) -> u64 {
        self.lock().next_seq
    }

    /// The kept records that pass `filter`, oldest first.
    #[must_use]
    pub fn snapshot(&self, filter: &LogFilter) -> Vec<LogRecord> {
        self.lock()
            .records
            .iter()
            .filter(|r| filter.accepts(r))
            .cloned()
            .collect()
    }

    /// The last `n` kept records that pass `filter`, oldest first.
    #[must_use]
    pub fn tail(&self, filter: &LogFilter, n: usize) -> Vec<LogRecord> {
        let ring = self.lock();
        let mut out: Vec<LogRecord> = ring
            .records
            .iter()
            .rev()
            .filter(|r| filter.accepts(r))
            .take(n)
            .cloned()
            .collect();
        out.reverse();
        out
    }

    /// Forgets the kept records (counts stay).
    pub fn clear(&self) {
        self.lock().records.clear();
    }
}

/// Which records the panel shows: a set of levels and a text to find.
///
/// ```
/// use pragma_editor_core::{LogFilter, LogLevel};
/// let mut f = LogFilter::all();
/// f.set_level(LogLevel::Trace, false);
/// assert!(!f.shows(LogLevel::Trace) && f.shows(LogLevel::Info));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFilter {
    levels: u8,
    /// Shown only when the target or the message contains it (case-sensitive); empty: all.
    pub text: String,
}

impl Default for LogFilter {
    fn default() -> Self {
        Self::all()
    }
}

impl LogFilter {
    /// Every level, no text.
    #[must_use]
    pub fn all() -> Self {
        Self {
            levels: 0b1_1111,
            text: String::new(),
        }
    }

    /// Levels at or above `min`.
    #[must_use]
    pub fn at_least(min: LogLevel) -> Self {
        let mut f = Self::all();
        for l in LogLevel::ALL {
            f.set_level(l, l >= min);
        }
        f
    }

    /// Shows or hides a level.
    pub fn set_level(&mut self, level: LogLevel, on: bool) {
        if on {
            self.levels |= level.bit();
        } else {
            self.levels &= !level.bit();
        }
    }

    /// Whether a level is shown.
    #[must_use]
    pub fn shows(&self, level: LogLevel) -> bool {
        self.levels & level.bit() != 0
    }

    /// Whether a record passes.
    #[must_use]
    pub fn accepts(&self, record: &LogRecord) -> bool {
        self.shows(record.level)
            && (self.text.is_empty()
                || record.message.contains(&self.text)
                || record.target.contains(&self.text))
    }
}

/// The `tracing-subscriber` layer of a [`LogBuffer`].
#[derive(Debug, Clone)]
pub struct LogLayer {
    buffer: LogBuffer,
}

#[derive(Default)]
struct Fields {
    message: String,
    rest: String,
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            let _ = write!(self.rest, " {}={value}", field.name());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn core::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            let _ = write!(self.rest, " {}={value:?}", field.name());
        }
    }
}

impl<S: Subscriber> Layer<S> for LogLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let mut fields = Fields::default();
        event.record(&mut fields);
        let mut message = fields.message;
        message.push_str(&fields.rest);
        self.buffer.push(
            LogLevel::from_tracing(*meta.level()),
            meta.target(),
            message.trim_start().to_owned(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    #[test]
    fn ring_drops_oldest() {
        let b = LogBuffer::new(3);
        for i in 0..5 {
            b.push(LogLevel::Info, "t", format!("m{i}"));
        }
        let all = b.snapshot(&LogFilter::all());
        let msgs: Vec<_> = all.iter().map(|r| r.message.as_str()).collect();
        assert_eq!(msgs, ["m2", "m3", "m4"]);
        assert_eq!(b.dropped(), 2);
        assert_eq!(b.count(LogLevel::Info), 5);
        assert_eq!(all[0].seq, 2);
    }

    #[test]
    fn filter_levels_and_text() {
        let b = LogBuffer::new(10);
        b.push(LogLevel::Debug, "editor::gizmo", "drag".into());
        b.push(LogLevel::Warn, "runtime", "slow".into());
        b.push(LogLevel::Error, "editor::command", "undo failed".into());
        assert_eq!(b.snapshot(&LogFilter::at_least(LogLevel::Warn)).len(), 2);
        let mut f = LogFilter::all();
        f.text = "editor".into();
        assert_eq!(b.snapshot(&f).len(), 2);
        let tail = b.tail(&LogFilter::all(), 2);
        assert_eq!(tail[0].message, "slow");
    }

    #[test]
    fn layer_collects_levels_and_fields() {
        let b = LogBuffer::new(10);
        let sub = tracing_subscriber::registry().with(b.layer());
        tracing::subscriber::with_default(sub, || {
            tracing::trace!("t");
            tracing::debug!(x = 1.5, "d");
            tracing::error!(target: "custom", name = "crate", "e");
        });
        let r = b.snapshot(&LogFilter::all());
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].level, LogLevel::Trace);
        assert_eq!(r[1].message, "d x=1.5");
        assert_eq!(r[2].target, "custom");
        assert_eq!(r[2].message, "e name=crate");
    }
}

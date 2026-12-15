//! The stats panel's source: frame and phase times from the runtime's `RuntimeReport`, entity
//! counts, and a short history of frame times.

use std::collections::VecDeque;
use std::time::Duration;

use pragma_runtime::prelude::{Phase, RuntimeReport};

/// One frame's numbers.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct FrameStats {
    /// The wall time of the frame.
    pub frame_time: Duration,
    /// Each phase's wall time, in phase order, with the phase's name.
    pub phases: Vec<(&'static str, Duration)>,
    /// The render stage.
    pub render_stage: Duration,
    /// Fixed steps run.
    pub fixed_steps: u32,
    /// Faults in the frame.
    pub faults: usize,
    /// Entities in the world.
    pub entities: usize,
}

impl FrameStats {
    /// A frame with only its frame time.
    #[must_use]
    pub fn from_frame_time(frame_time: Duration) -> Self {
        Self {
            frame_time,
            ..Self::default()
        }
    }

    /// The numbers of a runtime report and an entity count.
    #[must_use]
    pub fn from_report(report: &RuntimeReport, entities: usize) -> Self {
        Self {
            frame_time: report.frame_time,
            phases: Phase::ALL
                .iter()
                .map(|p| (p.name(), *report.phases.get(*p)))
                .collect(),
            render_stage: report.render_stage,
            fixed_steps: report.fixed_steps,
            faults: report.faults.len(),
            entities,
        }
    }
}

/// The last frames' stats: the panel's numbers and its frame-time graph.
///
/// ```
/// use std::time::Duration;
/// use pragma_editor_core::{FrameStats, StatsHistory};
///
/// let mut h = StatsHistory::new(4);
/// for ms in [10, 20, 30, 40, 50] {
///     h.push(FrameStats::from_frame_time(Duration::from_millis(ms)));
/// }
/// assert_eq!(h.len(), 4);
/// assert_eq!(h.average_frame_time(), Duration::from_millis(35));
/// assert_eq!(h.max_frame_time(), Duration::from_millis(50));
/// ```
#[derive(Debug, Clone)]
pub struct StatsHistory {
    frames: VecDeque<FrameStats>,
    capacity: usize,
}

impl StatsHistory {
    /// A history of at most `capacity` frames (at least one).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            frames: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    /// Adds a frame, dropping the oldest when full.
    pub fn push(&mut self, stats: FrameStats) {
        if self.frames.len() >= self.capacity {
            self.frames.pop_front();
        }
        self.frames.push_back(stats);
    }

    /// The frames kept.
    #[must_use]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Whether no frame is kept.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// The last frame.
    #[must_use]
    pub fn last(&self) -> Option<&FrameStats> {
        self.frames.back()
    }

    /// The frame times, oldest first.
    pub fn frame_times(&self) -> impl Iterator<Item = Duration> + '_ {
        self.frames.iter().map(|f| f.frame_time)
    }

    /// The mean frame time (zero when empty).
    #[must_use]
    pub fn average_frame_time(&self) -> Duration {
        let n = u32::try_from(self.frames.len()).unwrap_or(u32::MAX);
        if n == 0 {
            return Duration::ZERO;
        }
        let total: Duration = self.frame_times().sum();
        total.checked_div(n).unwrap_or(Duration::ZERO)
    }

    /// The longest frame time kept.
    #[must_use]
    pub fn max_frame_time(&self) -> Duration {
        self.frame_times().max().unwrap_or(Duration::ZERO)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_history() {
        let h = StatsHistory::new(0);
        assert!(h.is_empty());
        assert_eq!(h.average_frame_time(), Duration::ZERO);
        assert!(h.last().is_none());
    }
}

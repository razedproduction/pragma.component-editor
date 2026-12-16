//! Play, pause, single step and time scale, as the runtime's [`ControlEvent`]s.
//!
//! The editor never drives the clocks itself: it queues control events that the runner hands to
//! the app with the next frame's `FrameInput` (runtime DECISIONS #28).

use pragma_runtime::prelude::ControlEvent;

/// Whether the simulation runs.
///
/// ```
/// use pragma_editor_core::PlayState;
/// assert_eq!(PlayState::default(), PlayState::Editing);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum PlayState {
    /// The world is edited; the simulation's virtual clock is paused.
    #[default]
    Editing,
    /// The simulation runs.
    Playing,
    /// Playing, paused (single steps allowed).
    Paused,
}

/// The play controls: a state machine that emits [`ControlEvent`]s.
///
/// ```
/// use pragma_editor_core::{PlayControl, PlayState};
/// use pragma_runtime::prelude::ControlEvent;
///
/// let mut play = PlayControl::new();
/// play.play();
/// play.pause();
/// play.step(1);
/// assert_eq!(play.state(), PlayState::Paused);
/// let events = play.take_events();
/// assert!(matches!(events.as_slice(), [
///     ControlEvent::SetPaused(true), // entering the editor
///     ControlEvent::SetPaused(false),
///     ControlEvent::SetPaused(true),
///     ControlEvent::Step(1),
/// ]));
/// ```
#[derive(Debug)]
pub struct PlayControl {
    state: PlayState,
    time_scale: f64,
    events: Vec<ControlEvent>,
}

impl Default for PlayControl {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayControl {
    /// Editing: the first frame pauses the simulation's clock.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: PlayState::Editing,
            time_scale: 1.0,
            events: vec![ControlEvent::SetPaused(true)],
        }
    }

    /// The state.
    #[must_use]
    pub fn state(&self) -> PlayState {
        self.state
    }

    /// The time scale last set.
    #[must_use]
    pub fn time_scale(&self) -> f64 {
        self.time_scale
    }

    /// Runs the simulation (from editing or paused).
    pub fn play(&mut self) {
        if self.state != PlayState::Playing {
            self.state = PlayState::Playing;
            self.events.push(ControlEvent::SetPaused(false));
        }
    }

    /// Pauses a running simulation.
    pub fn pause(&mut self) {
        if self.state == PlayState::Playing {
            self.state = PlayState::Paused;
            self.events.push(ControlEvent::SetPaused(true));
        }
    }

    /// Pauses the simulation's clock without changing the state: a replay that reached its target
    /// leaves the app paused (a recorded session may end running).
    pub fn hold_clock(&mut self) {
        self.events.push(ControlEvent::SetPaused(true));
    }

    /// Back to editing (the clock pauses). Restoring the world from the play snapshot is M2.
    pub fn stop(&mut self) {
        if self.state != PlayState::Editing {
            if self.state == PlayState::Playing {
                self.events.push(ControlEvent::SetPaused(true));
            }
            self.state = PlayState::Editing;
        }
    }

    /// Runs `steps` fixed steps while paused or editing (playing pauses first).
    pub fn step(&mut self, steps: u32) {
        if steps == 0 {
            return;
        }
        if self.state == PlayState::Playing {
            self.state = PlayState::Paused;
            self.events.push(ControlEvent::SetPaused(true));
        }
        self.events.push(ControlEvent::Step(steps));
    }

    /// Sets the time scale (non-finite or negative values are ignored).
    pub fn set_time_scale(&mut self, scale: f64) {
        if scale.is_finite() && scale >= 0.0 && scale != self.time_scale {
            self.time_scale = scale;
            self.events.push(ControlEvent::SetTimeScale(scale));
        }
    }

    /// The events for the next frame's input.
    pub fn take_events(&mut self) -> Vec<ControlEvent> {
        std::mem::take(&mut self.events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idempotent_transitions() {
        let mut p = PlayControl::new();
        let _ = p.take_events();
        p.pause(); // not playing: nothing
        p.play();
        p.play();
        p.stop();
        p.stop();
        let e = p.take_events();
        assert!(matches!(
            e.as_slice(),
            [
                ControlEvent::SetPaused(false),
                ControlEvent::SetPaused(true)
            ]
        ));
        assert_eq!(p.state(), PlayState::Editing);
    }

    #[test]
    fn time_scale_filters_bad_values() {
        let mut p = PlayControl::new();
        let _ = p.take_events();
        p.set_time_scale(f64::NAN);
        p.set_time_scale(-1.0);
        p.set_time_scale(1.0);
        p.set_time_scale(0.5);
        p.step(0);
        assert!(matches!(
            p.take_events().as_slice(),
            [ControlEvent::SetTimeScale(s)] if *s == 0.5
        ));
    }
}

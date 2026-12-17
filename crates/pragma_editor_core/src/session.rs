//! Play mode with restore, and the replay timeline (DECISIONS.md #17, #18).
//!
//! [`PlaySession::begin`] takes a runtime [`Snapshot`] of the world before the simulation runs
//! and starts a [`Recorder`]; the runner hands every `FrameInput` it gives the app to
//! [`record`](PlaySession::record). [`end`](PlaySession::end) restores the snapshot and returns a
//! [`Replay`]: the recording and a snapshot of the restored world, to scrub through by restoring
//! and feeding the recorded frames to the app again.

use pragma_ecs::World;
use pragma_runtime::prelude::FrameInput;
use pragma_runtime::reflect::TypeRegistry;
use pragma_runtime::scene::{Recorder, Recording, RestoreReport, Snapshot, assign_scene_ids};

use crate::EditorError;

fn scene_error(e: impl std::fmt::Display) -> EditorError {
    EditorError::Scene(e.to_string())
}

/// A running (or paused) simulation: the world's state before it started and the frames fed to
/// the app since.
///
/// ```
/// use std::time::Duration;
/// use pragma_editor_core::PlaySession;
/// use pragma_editor_core::pragma_ecs::World;
/// use pragma_editor_core::pragma_runtime::prelude::{FrameInput, Name, TypeRegistry};
///
/// let mut world = World::new();
/// TypeRegistry::update(&mut world, |r| r.register_component::<Name>())?;
/// let hero = world.spawn_bundle((Name::new("Hero"),))?;
/// let mut play = PlaySession::begin(&mut world, 100)?;
/// world.insert(hero, Name::new("Hurt"))?;
/// play.record(&FrameInput::at(Duration::from_millis(16)))?;
/// let (report, replay) = play.end(&mut world)?;
/// assert_eq!(world.get::<Name>(hero).map(|n| n.as_str()), Some("Hero"));
/// assert!(report.respawned.is_empty());
/// assert_eq!(replay.len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct PlaySession {
    snapshot: Snapshot,
    recorder: Recorder,
}

impl PlaySession {
    /// Takes the snapshot and starts recording at most `capacity` frames (the last ones are kept).
    ///
    /// Gives every entity a scene id first, so the ids in the snapshot are the ones a saved
    /// scene would use.
    ///
    /// # Errors
    ///
    /// [`EditorError::Scene`] when the world cannot be captured.
    pub fn begin(world: &mut World, capacity: usize) -> Result<Self, EditorError> {
        assign_scene_ids(world).map_err(scene_error)?;
        let types = TypeRegistry::from_world(world);
        let snapshot = Snapshot::capture(world, &types).map_err(scene_error)?;
        Ok(Self {
            snapshot,
            recorder: Recorder::new(capacity),
        })
    }

    /// Records the frame the runner is about to give the app (call it after the runner filled
    /// `input`, with the editor's control events in it).
    ///
    /// # Errors
    ///
    /// [`EditorError::Scene`] for a frame the recording cannot hold.
    pub fn record(&mut self, input: &FrameInput) -> Result<(), EditorError> {
        self.recorder.record(input, Vec::new()).map_err(scene_error)
    }

    /// The frames recorded so far.
    #[must_use]
    pub fn recorded(&self) -> u64 {
        self.recorder.recorded()
    }

    /// Restores the world to the snapshot and returns what changed (map ids the editor holds
    /// through [`RestoreReport::current`]) with the [`Replay`] of the session.
    ///
    /// # Errors
    ///
    /// [`EditorError::Scene`] when the restore fails (the world is left as far as it got).
    pub fn end(self, world: &mut World) -> Result<(RestoreReport, Replay), EditorError> {
        let types = TypeRegistry::from_world(world);
        let report = self.snapshot.restore(world, &types).map_err(scene_error)?;
        // Entities that came back have new ECS handles: the replay starts from the world as it is now.
        let start = Snapshot::capture(world, &types).map_err(scene_error)?;
        Ok((report, Replay::new(start, self.recorder.recording())))
    }
}

/// A recorded session to scrub through: the world at its start and the frames.
///
/// The cursor is the number of frames replayed since the start; the target is where it is
/// going. The runner calls [`next_input`](Self::next_input) once per app frame while there is a
/// frame to replay.
///
/// ```
/// use std::time::Duration;
/// use pragma_editor_core::PlaySession;
/// use pragma_editor_core::pragma_ecs::World;
/// use pragma_editor_core::pragma_runtime::prelude::FrameInput;
///
/// let mut world = World::new();
/// let mut play = PlaySession::begin(&mut world, 100)?;
/// for ms in [16, 32, 48] {
///     play.record(&FrameInput::at(Duration::from_millis(ms)))?;
/// }
/// let (_, mut replay) = play.end(&mut world)?;
/// replay.seek(2, &mut world)?;
/// let mut input = FrameInput::new();
/// assert!(replay.next_input(&mut input));
/// assert!(replay.next_input(&mut input));
/// assert!(!replay.next_input(&mut input)); // at the target
/// assert_eq!((replay.cursor(), input.now), (2, Duration::from_millis(32)));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Replay {
    snapshot: Snapshot,
    recording: Recording,
    cursor: usize,
    target: usize,
    resets: u64,
}

impl Replay {
    fn new(snapshot: Snapshot, recording: Recording) -> Self {
        Self {
            snapshot,
            recording,
            cursor: 0,
            target: 0,
            resets: 0,
        }
    }

    /// The number of recorded frames.
    #[must_use]
    pub fn len(&self) -> usize {
        self.recording.frames.len()
    }

    /// Whether nothing was recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.recording.frames.is_empty()
    }

    /// The frames replayed since the start.
    #[must_use]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The frame the replay is going to.
    #[must_use]
    pub fn target(&self) -> usize {
        self.target
    }

    /// Whether the world is at the start (nothing replayed): editing is allowed again.
    #[must_use]
    pub fn at_start(&self) -> bool {
        self.cursor == 0
    }

    /// Whether frames are still to be replayed.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.cursor < self.target
    }

    /// How many times the world went back to the start (the runner resets its clocks then).
    #[must_use]
    pub fn resets(&self) -> u64 {
        self.resets
    }

    /// The recording (to save with [`Recording::to_text`]).
    #[must_use]
    pub fn recording(&self) -> &Recording {
        &self.recording
    }

    /// Goes to `frame` (clamped to the recording): forward by replaying frames, backward by
    /// restoring the start first. Returns the restore's report when the world was restored.
    ///
    /// # Errors
    ///
    /// [`EditorError::Scene`] when the restore fails.
    pub fn seek(
        &mut self,
        frame: usize,
        world: &mut World,
    ) -> Result<Option<RestoreReport>, EditorError> {
        let frame = frame.min(self.len());
        let mut report = None;
        if frame < self.cursor {
            report = Some(self.rewind(world)?);
        }
        self.target = frame;
        Ok(report)
    }

    /// Goes `n` frames forward from where the replay is going.
    ///
    /// # Errors
    ///
    /// As [`seek`](Self::seek).
    pub fn step(
        &mut self,
        n: usize,
        world: &mut World,
    ) -> Result<Option<RestoreReport>, EditorError> {
        self.seek(self.target.saturating_add(n), world)
    }

    /// Stops where the replay is.
    pub fn pause(&mut self) {
        self.target = self.cursor;
    }

    /// Restores the start and puts the cursor at 0.
    ///
    /// # Errors
    ///
    /// [`EditorError::Scene`] when the restore fails.
    pub fn rewind(&mut self, world: &mut World) -> Result<RestoreReport, EditorError> {
        let types = TypeRegistry::from_world(world);
        let report = self.snapshot.restore(world, &types).map_err(scene_error)?;
        self.cursor = 0;
        self.target = 0;
        self.resets = self.resets.saturating_add(1);
        Ok(report)
    }

    /// Fills `input` with the next recorded frame while the cursor is behind the target.
    pub fn next_input(&mut self, input: &mut FrameInput) -> bool {
        if self.cursor >= self.target {
            return false;
        }
        let Some(frame) = self.recording.frames.get(self.cursor) else {
            self.target = self.cursor;
            return false;
        };
        frame.fill(input);
        self.cursor = self.cursor.saturating_add(1);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pragma_runtime::prelude::Name;
    use std::time::Duration;

    fn world() -> World {
        let mut w = World::new();
        TypeRegistry::update(&mut w, |r| r.register_component::<Name>()).unwrap();
        w
    }

    #[test]
    fn deleted_entities_come_back_and_the_replay_restarts_from_the_restored_world() {
        let mut w = world();
        let a = w.spawn_bundle((Name::new("A"),)).unwrap();
        let b = w.spawn_bundle((Name::new("B"),)).unwrap();
        let mut play = PlaySession::begin(&mut w, 10).unwrap();
        w.despawn(a).unwrap();
        let extra = w.spawn_bundle((Name::new("X"),)).unwrap();
        for i in 1..=3 {
            play.record(&FrameInput::at(Duration::from_millis(i * 16)))
                .unwrap();
        }
        let (report, mut replay) = play.end(&mut w).unwrap();
        assert!(!w.contains(extra));
        assert_eq!(report.despawned, 1);
        let a2 = report.current(a);
        assert_ne!(a2, a);
        assert_eq!(w.get::<Name>(a2).map(|n| n.as_str()), Some("A"));
        assert_eq!(report.current(b), b);
        // Scrub: forward, then back to the start.
        replay.seek(3, &mut w).unwrap();
        let mut input = FrameInput::new();
        while replay.next_input(&mut input) {}
        w.despawn(b).unwrap();
        assert_eq!(replay.cursor(), 3);
        let r = replay.seek(1, &mut w).unwrap();
        assert!(r.is_some());
        assert_eq!(
            (replay.cursor(), replay.target(), replay.resets()),
            (0, 1, 1)
        );
        assert!(replay.next_input(&mut input));
        assert!(!replay.next_input(&mut input));
        assert!(!replay.at_start());
    }
}

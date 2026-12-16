//! Scene files: the whole world saved and loaded through the runtime's scene text encoding
//! (DECISIONS.md #15).

use std::path::{Path, PathBuf};

use pragma_ecs::World;
use pragma_runtime::reflect::TypeRegistry;
use pragma_runtime::scene::{
    Capture, LoadMode, Loaded, SceneData, SceneWarning, instantiate, load_from_file, save_to_file,
};

use crate::EditorError;

fn scene_error(e: impl std::fmt::Display) -> EditorError {
    EditorError::Scene(e.to_string())
}

/// The scene the editor has open: its file, if it has one yet.
///
/// ```
/// use pragma_editor_core::SceneDocument;
/// let mut doc = SceneDocument::default();
/// assert_eq!(doc.title(), "Untitled");
/// doc.set_path("levels/forest.scene".into());
/// assert_eq!(doc.title(), "forest.scene");
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SceneDocument {
    path: Option<PathBuf>,
}

impl SceneDocument {
    /// The file, if the scene was saved or opened.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Sets the file (after a save as or an open).
    pub fn set_path(&mut self, path: PathBuf) {
        self.path = Some(path);
    }

    /// Forgets the file (a new scene).
    pub fn clear_path(&mut self) {
        self.path = None;
    }

    /// The file name, or `Untitled`.
    #[must_use]
    pub fn title(&self) -> String {
        self.path.as_deref().and_then(Path::file_name).map_or_else(
            || "Untitled".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        )
    }
}

/// Saves every entity of `world` to `path` (written next to it and renamed over it).
///
/// # Errors
///
/// [`EditorError::Scene`] with the runtime's message (capture, I/O).
pub fn save_scene(world: &World, path: &Path) -> Result<Vec<SceneWarning>, EditorError> {
    let types = TypeRegistry::from_world(world);
    save_to_file(world, &types, Capture::World, path).map_err(scene_error)
}

/// Replaces the world's entities with the scene in `path`. The file is parsed and built before
/// anything is despawned, so a bad file leaves the world as it was.
///
/// # Errors
///
/// [`EditorError::Scene`] with the runtime's message (I/O, a parse error with line and column).
pub fn open_scene(world: &mut World, path: &Path) -> Result<Loaded, EditorError> {
    let types = TypeRegistry::from_world(world);
    load_from_file(world, &types, path, LoadMode::Replace).map_err(scene_error)
}

/// Removes every entity of `world` (a new, empty scene).
///
/// # Errors
///
/// [`EditorError::Scene`] when the world cannot be cleared.
pub fn new_scene(world: &mut World) -> Result<(), EditorError> {
    let types = TypeRegistry::from_world(world);
    instantiate(world, &types, &SceneData::new(), LoadMode::Replace)
        .map(|_| ())
        .map_err(scene_error)
}

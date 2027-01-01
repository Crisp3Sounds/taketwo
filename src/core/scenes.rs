use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Which kind of content a scene source provides. Positions/sizes live on [`SceneSource`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum SourceKind {
    /// Solid colour layer, colour is RGBA.
    Color { color: [u8; 4] },
    /// Image file (PNG, JPEG, BMP, GIF) drawn with aspect-fit inside the source box.
    Image { path: String },
    /// Text drawn with the bundled Hanken Grotesk fonts.
    Text {
        text: String,
        size: f32,
        #[serde(default = "default_weight")]
        weight: u16,
        #[serde(default = "default_text_color")]
        color: [u8; 4],
        #[serde(default = "default_center")]
        center: bool,
    },
    /// A top-level window, matched by title/app at capture time.
    Window {
        title: String,
        #[serde(default)]
        app: String,
    },
    /// A monitor by its 1-based number (as shown in the main window).
    Monitor {
        #[serde(default = "default_monitor")]
        number: usize,
    },
    /// A fixed rectangle in screen pixels.
    Area {
        left: i32,
        top: i32,
        width: u32,
        height: u32,
    },
}

fn default_weight() -> u16 {
    600
}

fn default_text_color() -> [u8; 4] {
    [255, 255, 255, 255]
}

fn default_center() -> bool {
    true
}

fn default_monitor() -> usize {
    1
}

fn default_opacity() -> f32 {
    1.0
}

fn default_visible() -> bool {
    true
}

/// One layer inside a scene. Coordinates are in scene pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneSource {
    pub name: String,
    #[serde(default = "default_visible")]
    pub visible: bool,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    /// Higher values draw on top of lower values.
    #[serde(default)]
    pub z: i32,
    #[serde(flatten)]
    pub kind: SourceKind,
}

impl SceneSource {
    pub fn sanitize(&mut self) {
        self.opacity = self.opacity.clamp(0.0, 1.0);
        if self.width < 1.0 {
            self.width = 1.0;
        }
        if self.height < 1.0 {
            self.height = 1.0;
        }
        if let SourceKind::Text { size, weight, .. } = &mut self.kind {
            *size = size.clamp(6.0, 400.0);
            *weight = match *weight {
                0..=499 => 400,
                500..=599 => 600,
                _ => 700,
            };
        }
    }
}

/// A scene: an ordered stack of sources rendered onto a canvas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Scene {
    pub name: String,
    /// Output canvas size; 0 means use the primary monitor's resolution.
    pub width: u32,
    pub height: u32,
    /// Background shown before any source is drawn (RGBA).
    pub background: [u8; 4],
    pub sources: Vec<SceneSource>,
}

impl Scene {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            width: 0,
            height: 0,
            background: [0, 0, 0, 255],
            sources: Vec::new(),
        }
    }

    /// Sources in paint order (lowest z first), keeping insertion order for ties.
    pub fn paint_order(&self) -> Vec<&SceneSource> {
        let mut list: Vec<&SceneSource> = self.sources.iter().filter(|s| s.visible).collect();
        list.sort_by_key(|s| s.z);
        list
    }

    pub fn sanitize(&mut self) {
        self.name = self.name.trim().to_string();
        if self.width > 0 {
            self.width &= !1;
        }
        if self.height > 0 {
            self.height &= !1;
        }
        for src in &mut self.sources {
            src.name = src.name.trim().to_string();
            if src.name.is_empty() {
                src.name = "Source".to_string();
            }
            src.sanitize();
        }
    }

    /// Adds a source above the existing ones.
    pub fn add_source(&mut self, mut source: SceneSource) {
        source.sanitize();
        let top = self.sources.iter().map(|s| s.z).max().unwrap_or(0);
        source.z = top + 1;
        self.sources.push(source);
    }
}

/// All scenes saved on disk plus the currently active scene name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SceneStore {
    pub active: Option<String>,
    pub scenes: Vec<Scene>,
}

impl SceneStore {
    /// Loads `scenes.json`, creating a sensible default scene when the file is missing.
    pub fn load(path: &Path) -> Self {
        let mut store: Self = fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        if store.scenes.is_empty() {
            let mut scene = Scene::new("Default");
            scene.add_source(SceneSource {
                name: "Monitor 1".to_string(),
                visible: true,
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
                opacity: 1.0,
                z: 0,
                kind: SourceKind::Monitor { number: 1 },
            });
            store.scenes.push(scene);
        }
        store.sanitize();
        if store
            .active
            .as_ref()
            .is_none_or(|name| !store.scenes.iter().any(|s| s.name == *name))
        {
            store.active = Some(store.scenes[0].name.clone());
        }
        store
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(path, json).map_err(|e| e.to_string())
    }

    pub fn sanitize(&mut self) {
        for scene in &mut self.scenes {
            scene.sanitize();
        }
        self.scenes.retain(|s| !s.name.is_empty());
        // Drop duplicate names, keeping the first.
        let mut seen = Vec::new();
        self.scenes.retain(|s| {
            if seen.contains(&s.name) {
                false
            } else {
                seen.push(s.name.clone());
                true
            }
        });
    }

    pub fn get(&self, name: &str) -> Option<&Scene> {
        self.scenes
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(name.trim()))
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut Scene> {
        self.scenes
            .iter_mut()
            .find(|s| s.name.eq_ignore_ascii_case(name.trim()))
    }

    pub fn names(&self) -> Vec<&str> {
        self.scenes.iter().map(|s| s.name.as_str()).collect()
    }

    /// Adds or replaces a scene by name.
    pub fn upsert(&mut self, mut scene: Scene) {
        scene.sanitize();
        if let Some(existing) = self.get_mut(&scene.name) {
            *existing = scene.clone();
        } else {
            self.scenes.push(scene.clone());
        }
        if self.active.is_none() {
            self.active = Some(scene.name);
        }
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.scenes.len();
        self.scenes
            .retain(|s| !s.name.eq_ignore_ascii_case(name.trim()));
        let removed = self.scenes.len() != before;
        if removed
            && self
                .active
                .as_ref()
                .is_some_and(|a| a.eq_ignore_ascii_case(name.trim()))
        {
            self.active = self.scenes.first().map(|s| s.name.clone());
        }
        removed
    }

    pub fn set_active(&mut self, name: &str) -> bool {
        if let Some(scene) = self.get(name) {
            self.active = Some(scene.name.clone());
            true
        } else {
            false
        }
    }

    pub fn active_scene(&self) -> Option<&Scene> {
        self.active
            .as_deref()
            .and_then(|name| self.get(name))
            .or_else(|| self.scenes.first())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SceneStore {
        let mut store = SceneStore::default();
        let mut scene = Scene::new("Gameplay");
        scene.background = [10, 12, 24, 255];
        scene.add_source(SceneSource {
            name: "Background".into(),
            visible: true,
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
            opacity: 1.0,
            z: 5,
            kind: SourceKind::Color {
                color: [16, 18, 42, 255],
            },
        });
        scene.add_source(SceneSource {
            name: "Title".into(),
            visible: true,
            x: 40.0,
            y: 40.0,
            width: 600.0,
            height: 80.0,
            opacity: 2.0,
            z: 1,
            kind: SourceKind::Text {
                text: "Live".into(),
                size: 48.0,
                weight: 600,
                color: [255, 255, 255, 255],
                center: false,
            },
        });
        scene.add_source(SceneSource {
            name: "Logo".into(),
            visible: false,
            x: 10.0,
            y: 10.0,
            width: 100.0,
            height: 100.0,
            opacity: 0.5,
            z: 9,
            kind: SourceKind::Image {
                path: "logo.png".into(),
            },
        });
        store.upsert(scene);
        store.set_active("gameplay");
        store
    }

    #[test]
    fn default_scene_is_created() {
        let store = SceneStore::load(Path::new("definitely-not-a-real-scenes-file.json"));
        assert_eq!(store.scenes.len(), 1);
        assert_eq!(store.names(), vec!["Default"]);
        assert_eq!(store.active.as_deref(), Some("Default"));
        assert!(matches!(
            store.active_scene().unwrap().sources[0].kind,
            SourceKind::Monitor { number: 1 }
        ));
    }

    #[test]
    fn paint_order_is_by_z_and_skips_hidden() {
        let store = sample();
        let scene = store.active_scene().unwrap();
        let order: Vec<&str> = scene
            .paint_order()
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(order, vec!["Background", "Title"]);
    }

    #[test]
    fn sanitizes_values() {
        let store = sample();
        let scene = store.active_scene().unwrap();
        let title = scene.sources.iter().find(|s| s.name == "Title").unwrap();
        assert_eq!(title.opacity, 1.0);
        assert_eq!(scene.sources.last().unwrap().z, 3);
    }

    #[test]
    fn json_round_trip_and_lookup() {
        let store = sample();
        let json = serde_json::to_string_pretty(&store).unwrap();
        let back: SceneStore = serde_json::from_str(&json).unwrap();
        assert_eq!(back, store);
        assert!(back.get("GAMEPLAY").is_some());
        assert!(back.get("missing").is_none());
    }

    #[test]
    fn upsert_remove_and_active_tracking() {
        let mut store = sample();
        let mut updated = Scene::new("Gameplay");
        updated.background = [1, 2, 3, 255];
        store.upsert(updated);
        assert_eq!(store.scenes.len(), 1);
        assert_eq!(store.active_scene().unwrap().background, [1, 2, 3, 255]);
        store.upsert(Scene::new("BRB"));
        assert!(store.set_active("brb"));
        assert_eq!(store.active.as_deref(), Some("BRB"));
        assert!(store.remove("Gameplay"));
        assert_eq!(store.active.as_deref(), Some("BRB"));
        assert!(!store.remove("nope"));
    }

    #[test]
    fn duplicate_scene_names_are_dropped() {
        let mut store = SceneStore::default();
        store.scenes.push(Scene::new("A"));
        store.scenes.push(Scene::new("A"));
        store.scenes.push(Scene::new("  "));
        store.sanitize();
        assert_eq!(store.names(), vec!["A"]);
    }
}

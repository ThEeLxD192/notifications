//! Where the state lives: `$XDG_STATE_HOME/notifications/state.json` (the
//! history, do-not-disturb, unread count) and `images/` beside it (images
//! that arrived as raw data, saved as PNG so the history and the bar can
//! show them). The bar watches state.json.
//!
//! The first time, the history of the bar's former notification server
//! (`quickshell/notifications.json`) is brought over.

use crate::model::Model;
use std::path::Path;
use std::path::PathBuf;

pub fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/state"));
    base.join("notifications")
}

pub fn state_file(dir: &Path) -> PathBuf {
    dir.join("state.json")
}

pub fn images_dir(dir: &Path) -> PathBuf {
    dir.join("images")
}

/// The saved state, or the bar's old history, or empty.
pub fn load(dir: &Path) -> Model {
    let images = images_dir(dir);
    if let Ok(text) = std::fs::read_to_string(state_file(dir)) {
        match serde_json::from_str::<Model>(&text) {
            Ok(model) => return model.restored(images),
            Err(e) => log::warn!("unreadable {}: {e}; starting empty", state_file(dir).display()),
        }
        return Model::new(images);
    }
    let old = dir.parent().map(|p| p.join("quickshell/notifications.json"));
    if let Some(old) = old
        && let Ok(text) = std::fs::read_to_string(&old)
        && let Some(model) = migrate(&text, images.clone())
    {
        log::info!("history brought over from {}", old.display());
        return model;
    }
    Model::new(images)
}

/// The bar's file: same fields, but its keys were its own and its ids
/// belonged to another server; images were Quickshell URLs.
fn migrate(text: &str, images: PathBuf) -> Option<Model> {
    let mut value: serde_json::Value = serde_json::from_str(text).ok()?;
    let history = value.get_mut("history")?.as_array_mut()?;
    for (i, entry) in history.iter_mut().enumerate() {
        let id = (i + 1) as u64;
        entry["id"] = id.into();
        entry["key"] = id.into();
        let image = entry.get("image").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let image = match image.strip_prefix("image://icon/") {
            Some(rest) => rest.to_owned(),
            None if image.starts_with("image://") => String::new(),
            None => image,
        };
        entry["image"] = image.into();
    }
    let count = history.len() as u64;
    value["nextId"] = (count + 1).into();
    let model: Model = serde_json::from_value(value).ok()?;
    Some(model.restored(images))
}

/// Written beside and renamed: the bar never reads half a file.
pub fn save(dir: &Path, model: &Model) {
    let saved = Model {
        entries: model.history().cloned().collect(),
        ..model.clone()
    };
    let result = std::fs::create_dir_all(dir).and_then(|_| {
        let json = serde_json::to_string(&saved).map_err(std::io::Error::other)?;
        let tmp = state_file(dir).with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, state_file(dir))
    });
    if let Err(e) = result {
        log::warn!("could not save {}: {e}", state_file(dir).display());
    }
}

/// image-data (raw pixels) saved as `images/<id>-<n>.png`; its path.
pub fn save_image(dir: &Path, id: u32, image: &image::RgbaImage) -> Option<String> {
    let images = images_dir(dir);
    std::fs::create_dir_all(&images).ok()?;
    // A new name per update: the bar caches images by path.
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let path = images.join(format!("{id}-{stamp}.png"));
    match image.save(&path) {
        Ok(()) => Some(path.to_string_lossy().into_owned()),
        Err(e) => {
            log::warn!("could not save the image of notification {id}: {e}");
            None
        }
    }
}

/// Images no entry refers to (left by a crash, or by the bar's server).
pub fn prune_images(dir: &Path, model: &Model) {
    let Ok(files) = std::fs::read_dir(images_dir(dir)) else { return };
    for file in files.flatten() {
        let path = file.path().to_string_lossy().into_owned();
        if !model.entries.iter().any(|e| e.image == path) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Incoming;

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = Model::new(images_dir(dir.path()));
        m.notify(Incoming { summary: "kept".into(), expire_timeout: -1, ..Default::default() });
        m.notify(Incoming { summary: "transient".into(), transient: true, expire_timeout: -1, ..Default::default() });
        m.set_dnd(true);
        save(dir.path(), &m);
        let back = load(dir.path());
        assert!(back.dnd);
        assert_eq!(back.entries.len(), 1);
        assert_eq!(back.entries[0].summary, "kept");
        assert!(!back.entries[0].alive);
    }

    #[test]
    fn brings_over_the_bar_history() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("quickshell")).unwrap();
        std::fs::write(
            root.path().join("quickshell/notifications.json"),
            r#"{"dnd":false,"unread":2,"history":[
                {"key":11,"id":33,"alive":true,"appName":"kitty","appIcon":"/usr/lib/kitty/logo/kitty.png","image":"","summary":"Claude Code","body":"waiting","urgency":"normal","timeout":7000,"transient":false,"actions":[{"identifier":"default","text":""}],"time":1796589738067,"revision":0},
                {"key":3,"id":25,"alive":true,"appName":"OCR","appIcon":"","image":"image://icon/scanner","summary":"Text copied","body":"x","urgency":"normal","timeout":7000,"transient":false,"actions":[],"time":1796587417900,"revision":0},
                {"key":2,"id":24,"alive":false,"appName":"Spotify","appIcon":"spotify","image":"image://qsimage/abc","summary":"Song","body":"","urgency":"low","timeout":5000,"transient":false,"actions":[],"time":1796587417000,"revision":2}
            ]}"#,
        )
        .unwrap();
        let m = load(&root.path().join("notifications"));
        assert_eq!(m.entries.len(), 3);
        assert_eq!(m.unread, 2);
        assert_eq!(m.entries.iter().map(|e| e.id).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(m.entries[1].image, "scanner");
        assert_eq!(m.entries[2].image, "");
        assert!(m.entries.iter().all(|e| !e.alive && e.actions.is_empty()));
        assert_eq!(m.next_id, 4);
    }

    #[test]
    fn images_are_saved_and_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        let path = save_image(dir.path(), 7, &img).unwrap();
        assert!(Path::new(&path).is_file());
        let m = Model::new(images_dir(dir.path()));
        prune_images(dir.path(), &m);
        assert!(!Path::new(&path).exists());
    }
}

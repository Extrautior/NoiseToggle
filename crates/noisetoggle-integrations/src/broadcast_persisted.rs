use serde_json::{Map, Value};
use std::fs;
use std::io;
use std::path::Path;

// Requires: serde_json = { version = "1", features = ["preserve_order"] }
// Mirrors BroadcastController.ReadPersistedState / SaveDesiredState /
// EnsureObject fallback semantics (v0.1.19). Never touches production data.

fn load_root(path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    if !value.is_object() {
        return None;
    }
    Some(value)
}

pub fn read_state(path: &Path) -> Option<bool> {
    if !path.exists() {
        return None;
    }
    let root = load_root(path)?;
    root.get("AppStorage")?
        .get("MaxineEffects")?
        .get("MicrophoneEffects")?
        .get("microphoneNoiseRemoval")?
        .get("enabled")?
        .as_bool()
}

fn ensure_object<'a>(parent: &'a mut Map<String, Value>, name: &str) -> &'a mut Map<String, Value> {
    let node = parent
        .entry(name.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !node.is_object() {
        *node = Value::Object(Map::new());
    }
    node.as_object_mut().expect("object ensured")
}

pub fn save_desired_state(path: &Path, enabled: bool) -> io::Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let mut root = match load_root(path) {
        Some(root) => root,
        None => return Ok(false),
    };
    let root_obj = root.as_object_mut().expect("object checked");
    let app = ensure_object(root_obj, "AppStorage");
    let maxine = ensure_object(app, "MaxineEffects");
    let microphone = ensure_object(maxine, "MicrophoneEffects");
    let noise = ensure_object(microphone, "microphoneNoiseRemoval");
    noise.insert("enabled".to_string(), Value::Bool(enabled));
    let rendered = serde_json::to_string_pretty(&root).expect("value serializes");
    match fs::write(path, rendered) {
        Ok(()) => Ok(true),
        Err(_) => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("noisetoggle-broadcast-{nanos}-{tag}.json"))
    }

    fn fixture(tag: &str, contents: &str) -> PathBuf {
        let path = unique(tag);
        fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn mutation_preserves_surrounding_document() {
        let original = r#"{
  "AppStorage": {
    "MaxineEffects": {
      "MicrophoneEffects": {
        "microphoneNoiseRemoval": {
          "enabled": false,
          "gain": 0.5
        },
        "other": 1
      }
    },
    "Unrelated": "keep"
  },
  "Top": [1, 2]
}"#;
        let path = fixture("doc", original);
        assert_eq!(read_state(&path), Some(false));
        assert!(save_desired_state(&path, true).unwrap());
        assert_eq!(read_state(&path), Some(true));
        let after: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            after["AppStorage"]["MaxineEffects"]["MicrophoneEffects"]["microphoneNoiseRemoval"]["gain"],
            Value::from(0.5)
        );
        assert_eq!(
            after["AppStorage"]["MaxineEffects"]["MicrophoneEffects"]["other"],
            Value::from(1)
        );
        assert_eq!(after["AppStorage"]["Unrelated"], Value::from("keep"));
        assert_eq!(after["Top"], serde_json::json!([1, 2]));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn missing_nested_objects_are_created() {
        let path = fixture("empty", "{}");
        assert_eq!(read_state(&path), None);
        assert!(save_desired_state(&path, true).unwrap());
        assert_eq!(read_state(&path), Some(true));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn missing_file_and_invalid_json_fallback_to_none_and_false() {
        let missing = unique("missing");
        assert_eq!(read_state(&missing), None);
        assert!(!save_desired_state(&missing, true).unwrap());
        let bad = fixture("bad", "{ not json");
        assert_eq!(read_state(&bad), None);
        assert!(!save_desired_state(&bad, true).unwrap());
        fs::remove_file(&bad).unwrap();
    }
}

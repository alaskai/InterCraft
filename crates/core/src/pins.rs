// Pins: short notes the user sticks on the model ("needs room for the cable here").
// They live in pins.json in the project folder, outside the undo history, and the
// model reads them in get_project. A shared project can bring pins with it, so the
// file is size-checked and every pin is checked like any other text from a project.

use std::path::Path;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::Project;

pub const PINS_FILE: &str = "pins.json";
pub const MAX_PINS: usize = 200;
pub const MAX_NOTE_CHARS: usize = 300;
const MAX_FILE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    pub part: String,
    /// Where it sits, in the part's own frame (mm), so it moves with the part.
    pub at: [f64; 3],
    pub note: String,
}

impl Pin {
    fn check(&self) -> Result<()> {
        let chars = self.note.chars().count();
        if chars == 0 || chars > MAX_NOTE_CHARS {
            bail!("a pin's note must be 1 to {MAX_NOTE_CHARS} characters");
        }
        if !self.at.iter().all(|v| v.is_finite()) {
            bail!("a pin needs a real position");
        }
        Ok(())
    }

    /// Where the pin is now in the assembly, following its part.
    pub fn shown_at(&self, project: &Project) -> Option<[f64; 3]> {
        let part = project.parts.iter().find(|p| p.name == self.part)?;
        Some(project.shown_pose(part).apply(self.at))
    }
}

/// The project's pins. A missing, oversized or broken file gives none, and any pin
/// that fails its checks is left out, so a bad file never stops a project opening.
pub fn load(dir: &Path) -> Vec<Pin> {
    let path = dir.join(PINS_FILE);
    let too_big = std::fs::metadata(&path).map_or(true, |m| m.len() > MAX_FILE_BYTES);
    if too_big {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(&path) else { return Vec::new() };
    let Ok(pins) = serde_json::from_str::<Vec<Pin>>(&text) else { return Vec::new() };
    pins.into_iter().filter(|p| p.check().is_ok()).take(MAX_PINS).collect()
}

pub fn save(dir: &Path, pins: &[Pin]) -> Result<()> {
    if pins.len() > MAX_PINS {
        bail!("a project can have up to {MAX_PINS} pins");
    }
    for pin in pins {
        pin.check()?;
    }
    let path = dir.join(PINS_FILE);
    if pins.is_empty() {
        let _ = std::fs::remove_file(path);
        return Ok(());
    }
    crate::write_if_changed(&path, &serde_json::to_string_pretty(pins)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("intercraft-pins-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn pins_save_and_load_and_bad_ones_are_left_out() {
        let d = dir("roundtrip");
        let pin = Pin { part: "Base".into(), at: [1.0, 2.0, 3.0], note: "room for the cable".into() };
        save(&d, std::slice::from_ref(&pin)).unwrap();
        assert_eq!(load(&d), [pin.clone()]);
        assert!(save(&d, &[Pin { note: "x".repeat(MAX_NOTE_CHARS + 1), ..pin.clone() }]).is_err());
        assert!(save(&d, &[Pin { note: String::new(), ..pin.clone() }]).is_err());

        // A crafted file: a huge note and a NaN position are dropped, the good pin kept.
        let crafted = format!(
            r#"[{{"part":"Base","at":[0,0,0],"note":"{}"}},{{"part":"Base","at":[0,0,0],"note":"ok"}}]"#,
            "x".repeat(MAX_NOTE_CHARS + 5)
        );
        std::fs::write(d.join(PINS_FILE), crafted).unwrap();
        assert_eq!(load(&d).len(), 1);
        std::fs::write(d.join(PINS_FILE), "not json").unwrap();
        assert!(load(&d).is_empty());

        // Saving none removes the file.
        save(&d, &[]).unwrap();
        assert!(!d.join(PINS_FILE).exists());
        std::fs::remove_dir_all(d).unwrap();
    }
}

use std::{
    io::Read,
    path::{Path, PathBuf},
    time::Instant,
};

use serde::{Deserialize, Serialize};

use crate::reading_preferences::{LineSpacing, PageStyle, PageWidth};

fn default_true() -> bool {
    true
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub night: bool,
    pub cli_enabled: bool,
    pub guide_done: bool,
    /// The reader sidebar starts collapsed so the page keeps the whole window.
    pub contents: bool,
    pub compact: bool,
    #[serde(default = "default_true")]
    pub nav_expanded: bool,
    pub font_size: f32,
    pub paper: Option<String>,
    pub app_theme: Option<String>,
    pub line_spacing: LineSpacing,
    pub page_width: PageWidth,
    pub page_style: PageStyle,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            night: false,
            cli_enabled: false,
            guide_done: false,
            contents: false,
            compact: false,
            nav_expanded: true,
            font_size: 19.0,
            paper: None,
            app_theme: None,
            line_spacing: LineSpacing::default(),
            page_width: PageWidth::default(),
            page_style: PageStyle::default(),
        }
    }
}

pub struct SavedPreferences {
    path: PathBuf,
    latest: Preferences,
    pending: Option<(Preferences, Instant)>,
}

impl SavedPreferences {
    pub fn load(data_dir: &Path) -> (Self, Preferences) {
        let path = data_dir.join("reading-preferences.json");
        let prefs = (|| {
            let mut bytes = Vec::new();
            std::fs::File::open(&path)
                .ok()?
                .take(16_385)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() > 16_384 {
                return None;
            }
            serde_json::from_slice::<Preferences>(&bytes).ok()
        })()
        .unwrap_or_default();
        (
            Self {
                path,
                latest: prefs.clone(),
                pending: None,
            },
            prefs,
        )
    }

    pub fn update(&mut self, ctx: &eframe::egui::Context, preferences: Preferences, closing: bool) {
        if preferences == self.latest {
            self.pending = None;
            return;
        }
        if self
            .pending
            .as_ref()
            .is_none_or(|(previous, _)| previous != &preferences)
        {
            self.pending = Some((
                preferences,
                Instant::now() + std::time::Duration::from_millis(300),
            ));
        }
        let Some((value, due)) = self.pending.as_ref() else {
            return;
        };
        if !closing {
            if let Some(delay) = due.checked_duration_since(Instant::now()) {
                ctx.request_repaint_after(delay);
                return;
            }
        }
        let Some(parent) = self.path.parent() else {
            return;
        };
        let save = (|| -> Result<(), Box<dyn std::error::Error>> {
            std::fs::create_dir_all(parent)?;
            let file = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer(file.as_file(), value)?;
            file.persist(&self.path)?;
            Ok(())
        })();
        if save.is_ok() {
            self.latest = value.clone();
            self.pending = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_preferences_default_to_an_expanded_navigation() {
        let prefs: Preferences = serde_json::from_str(
            r#"{"night":true,"contents":true,"compact":false,"font_size":19.0}"#,
        )
        .unwrap();
        assert!(prefs.nav_expanded);
        // Files written before the reader layout choices keep the medium page.
        assert_eq!(prefs.line_spacing, LineSpacing::Normal);
        assert_eq!(prefs.page_width, PageWidth::Medium);
        assert_eq!(prefs.page_style, PageStyle::Page);
    }

    #[test]
    fn reader_layout_choices_round_trip() {
        let prefs = Preferences {
            line_spacing: LineSpacing::Loose,
            page_width: PageWidth::Narrow,
            page_style: PageStyle::Continuous,
            ..Preferences::default()
        };
        let json = serde_json::to_string(&prefs).unwrap();
        let restored: Preferences = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.line_spacing, LineSpacing::Loose);
        assert_eq!(restored.page_width, PageWidth::Narrow);
        assert_eq!(restored.page_style, PageStyle::Continuous);
    }

    #[test]
    fn a_fresh_install_starts_with_the_reader_sidebar_collapsed() {
        assert!(!Preferences::default().contents);
    }

    #[test]
    fn collapsed_navigation_round_trips() {
        let prefs = Preferences {
            nav_expanded: false,
            ..Preferences::default()
        };
        let json = serde_json::to_string(&prefs).unwrap();
        let restored: Preferences = serde_json::from_str(&json).unwrap();
        assert!(!restored.nav_expanded);
    }
}

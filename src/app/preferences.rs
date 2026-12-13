use std::{collections::BTreeMap, fs, io, path::PathBuf};

use super::{ViewSettings, PROFILES, VIEW_SETTINGS_KEY};

impl ViewSettings {
    fn decode(raw: &str) -> Self {
        let mut settings: Self = ron::from_str(raw).unwrap_or_default();
        if !PROFILES
            .iter()
            .any(|&(secs, _, _)| secs == settings.interval_secs)
        {
            settings.interval_secs = 1.;
        }
        if ![1, 5, 15].contains(&settings.history_minutes) {
            settings.history_minutes = 1;
        }
        settings
    }
}

// Das bisherige eframe-Format ist eine RON-Map mit eingebetteten RON-Werten.
#[derive(Default)]
pub(super) struct Preferences {
    path: Option<PathBuf>,
    values: BTreeMap<String, String>,
}

impl Preferences {
    pub fn load() -> (Self, ViewSettings) {
        let path = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .map(|dir| dir.join("system-dashboard/app.ron"));
        let values = path
            .as_ref()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|raw| ron::from_str(&raw).ok())
            .unwrap_or_default();
        let storage = Self { path, values };
        let settings = storage
            .values
            .get(VIEW_SETTINGS_KEY)
            .map(|raw| ViewSettings::decode(raw))
            .unwrap_or_default();
        (storage, settings)
    }

    pub fn store(&mut self, settings: &ViewSettings) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let raw = ron::to_string(settings).map_err(io::Error::other)?;
        self.values.insert(VIEW_SETTINGS_KEY.into(), raw);
        let encoded = ron::ser::to_string_pretty(&self.values, ron::ser::PrettyConfig::default())
            .map_err(io::Error::other)?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&tmp, encoded)?;
        fs::rename(tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{HistoryMode, ProcessTab};
    use crate::theme::ThemeKind;
    #[test]
    fn legacy_settings_and_new_themes_roundtrip() {
        let mut settings=ViewSettings::decode("(theme:Obsidian,interval_secs:1.0,history_mode:CpuRam,history_minutes:1,process_tab:Vram)");
        assert!(settings.theme == ThemeKind::Obsidian);
        assert!(settings.process_tab == ProcessTab::Vram);
        settings.history_mode = HistoryMode::Network;
        settings.interval_secs = 0.5;
        settings.history_minutes = 15;
        for theme in ThemeKind::ALL {
            settings.theme = theme;
            let stored = ron::to_string(&settings).unwrap();
            assert!(ViewSettings::decode(&stored) == settings);
        }
    }

    #[test]
    fn invalid_settings_recover_and_valid_fields_survive() {
        assert!(ViewSettings::decode("unparseable{") == ViewSettings::default());
        let v = ViewSettings::decode("(interval_secs:7.0,history_minutes:17,theme:Nord)");
        assert_eq!((v.interval_secs, v.history_minutes), (1., 1));
        assert!(v.theme == ThemeKind::Nord);
        assert!(ViewSettings::default().theme == ThemeKind::Graphite);
    }
}

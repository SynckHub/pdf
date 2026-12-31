use std::path::Path;

use gpui_kit::{App, Global};
use serde::{Deserialize, Deserializer, Serialize};
use shell::{
    agent::{AssistantSettings, Preferences},
    panels::{SidebarWidths, arrangement::Arrangement},
    settings::{AccentColor, Interface},
};

use crate::workspace::{Panel, SavedTool};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub(crate) struct Settings {
    #[serde(flatten, deserialize_with = "read_interface")]
    pub(crate) interface: Interface,
    pub(crate) sidebar_widths: SidebarWidths,
    pub(crate) panels: Arrangement<Panel>,
    pub(crate) ribbon_collapsed: bool,
    pub(crate) timestamp_server: Option<String>,
    pub(crate) assistants: Preferences,
    /// How somebody set the tools, by name.
    pub(crate) saved_tools: Vec<SavedTool>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            interface: interface(),
            sidebar_widths: SidebarWidths::default(),
            panels: Arrangement::default(),
            ribbon_collapsed: false,
            timestamp_server: None,
            assistants: Preferences::default(),
            saved_tools: Vec::new(),
        }
    }
}

impl Global for Settings {}

/// Red, as the icon of the app, unless another colour is chosen.
pub(crate) fn interface() -> Interface {
    Interface {
        accent_color: AccentColor::Red,
        ..Interface::default()
    }
}

fn read_interface<'de, D: Deserializer<'de>>(from: D) -> Result<Interface, D::Error> {
    #[derive(Deserialize)]
    #[serde(rename_all = "kebab-case")]
    struct Written {
        accent_color: Option<AccentColor>,
        #[serde(flatten)]
        interface: Interface,
    }
    let Written {
        accent_color,
        interface,
    } = Written::deserialize(from)?;
    Ok(Interface {
        accent_color: accent_color.unwrap_or(AccentColor::Red),
        ..interface
    })
}

impl shell::settings::Settings for Settings {
    const ACCENTS: &[AccentColor] = &[
        AccentColor::Red,
        AccentColor::Green,
        AccentColor::Blue,
        AccentColor::Orange,
    ];

    fn interface(&self) -> &Interface {
        &self.interface
    }

    fn interface_mut(&mut self) -> &mut Interface {
        &mut self.interface
    }
}

impl AssistantSettings for Settings {
    fn assistants(&self) -> &Preferences {
        &self.assistants
    }

    fn assistants_mut(&mut self) -> &mut Preferences {
        &mut self.assistants
    }
}

pub(crate) type SettingsFile = shell::settings::SettingsFile<Settings>;

pub(crate) fn initialize(directory: &Path, cx: &mut App) {
    let path = directory.join("settings.json");
    SettingsFile::initialize(&path, cx);
    SettingsFile::watch(path, cx);
}

#[cfg(test)]
mod tests {
    use std::{fs, time::Duration};

    use gpui_kit::{TestAppContext, component::ActiveTheme as _};
    use shell::settings::{Appearance, InterfaceSize};

    use super::*;

    #[gpui_kit::test]
    fn reader_loads_and_watches_its_settings_file(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        fs::write(&path, r#"{"appearance":"dark","interface-size":"large"}"#).unwrap();
        cx.update(|cx| {
            gpui_kit::init(cx);
            initialize(directory.path(), cx);
            assert!(cx.theme().is_dark());
            let settings = cx.global::<Settings>();
            assert_eq!(settings.interface.interface_size, InterfaceSize::Large);
            assert_eq!(settings.interface.accent_color, AccentColor::Red);
            assert_eq!(SettingsFile::error(cx), None);
        });
        cx.run_until_parked();

        let poll = |cx: &mut TestAppContext| {
            cx.executor().advance_clock(Duration::from_millis(650));
            cx.run_until_parked();
        };
        fs::write(&path, "{").unwrap();
        poll(cx);
        cx.read(|cx| {
            assert!(cx.theme().is_dark());
            assert!(SettingsFile::error(cx).is_some());
        });

        fs::write(&path, r#"{"appearance":"light","accent-color":"blue"}"#).unwrap();
        poll(cx);
        cx.read(|cx| {
            assert!(!cx.theme().is_dark());
            let settings = cx.global::<Settings>();
            assert_eq!(settings.interface.appearance, Appearance::Light);
            assert_eq!(settings.interface.accent_color, AccentColor::Blue);
            assert_eq!(settings.interface.interface_size, InterfaceSize::Standard);
            assert_eq!(SettingsFile::error(cx), None);
        });
    }
}

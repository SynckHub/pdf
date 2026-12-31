//! Settings of a tool that one saves under a name, for work that comes back.

use shell::settings_view::SettingsWorkspace as _;

use super::*;

/// A tool as somebody set it, in the settings file. Passwords are never here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) struct SavedTool {
    name: String,
    tool: Kind,
    #[serde(default)]
    options: Options,
    /// What is written in the fields, by their names.
    #[serde(default)]
    written: BTreeMap<String, String>,
}

impl SavedTool {
    pub(super) fn is(&self, tool: Kind, name: &str) -> bool {
        self.tool == tool && self.name == name
    }
}

impl Fields {
    fn saved(&self) -> [(&'static str, &Entity<InputState>); 13] {
        let [left, top, right, bottom] = &self.margins;
        [
            ("pages-at-a-time", &self.run),
            ("pages-each", &self.count),
            ("megabytes", &self.megabytes),
            ("width", &self.width),
            ("height", &self.height),
            ("left", left),
            ("top", top),
            ("right", right),
            ("bottom", bottom),
            ("watermark", &self.watermark),
            ("prefix", &self.prefix),
            ("start", &self.start),
            ("digits", &self.digits),
        ]
    }
}

impl Workspace {
    /// The names of the settings that are saved for the tool in front.
    pub(in crate::workspace) fn saved_tool_names(&self, cx: &App) -> Vec<String> {
        let saved = cx.global::<Settings>().saved_tools.iter();
        saved
            .filter(|saved| saved.tool == self.tools.kind)
            .map(|saved| saved.name.clone())
            .collect()
    }

    pub(super) fn save_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(fields) = &self.tools.fields else {
            return;
        };
        let name = fields.saved.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return;
        }
        let written = fields.saved().into_iter();
        let new = SavedTool {
            name: name.clone(),
            tool: self.tools.kind,
            options: self.tools.options.clone(),
            written: written
                .map(|(name, field)| (name.to_owned(), field.read(cx).value().to_string()))
                .collect(),
        };
        self.change_settings(
            |settings| {
                let saved = &mut settings.saved_tools;
                match saved.iter_mut().find(|saved| saved.is(new.tool, &new.name)) {
                    Some(saved) => *saved = new,
                    None => saved.push(new),
                }
            },
            window,
            cx,
        );
        self.tools.naming = false;
        self.tools.chosen = Some(name);
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn use_saved_tool(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tool = self.tools.kind;
        let saved = cx.global::<Settings>().saved_tools.iter();
        let Some(saved) = saved.into_iter().find(|saved| saved.is(tool, name)) else {
            return;
        };
        let SavedTool {
            name,
            options,
            written,
            ..
        } = saved.clone();
        if self.tools.busy {
            return;
        }
        if let Some(fields) = &self.tools.fields {
            for (name, field) in fields.saved() {
                if let Some(text) = written.get(name) {
                    field.update(cx, |field, cx| {
                        field.set_value(text.clone(), window, cx);
                    });
                }
            }
        }
        // After the fields: to write in some of them chooses an option.
        cx.defer_in(window, move |workspace, window, cx| {
            workspace.tools.change(|now| *now = options, window, cx);
            workspace.tools.naming = false;
            workspace.tools.chosen = Some(name);
            cx.notify();
        });
    }

    pub(super) fn delete_saved_tool(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tool = self.tools.kind;
        self.change_settings(
            |settings| settings.saved_tools.retain(|saved| !saved.is(tool, name)),
            window,
            cx,
        );
        self.tools.chosen = None;
        cx.notify();
    }
}

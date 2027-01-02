//! The conversations with the assistant about PDFs, and its requests at work.
//! It works on copies with [its tools](crate::agent_tools). What it changes is
//! in the open PDF at once, as one step to undo for each request, unless the
//! person changed the PDF meanwhile.
use std::{
    collections::BTreeMap,
    fs, io,
    path::Path,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use async_channel::Receiver;
use fluent_bundle::FluentArgs;
use futures_lite::future::or;
use gpui_kit::{prelude::*, *};
use pdfcraft_engine::{DocId, Label};
use pdfcraft_render::PageRenderer;
use shell::{
    agent::{
        About, Assistants, Attachment, ChatWorkspace, Chats, Entry, Lent, Loan, Message,
        ProviderUi as _, Subject, Talk, Topic, ask, clock, ready,
    },
    icons::COLOR_PDF,
    settings_view::ASSISTANTS,
};

use super::{Panel, Workspace, editing::ASSISTANT_CHANGES, local_ai::read_selection};
use crate::{
    agent_tools::{self as tools, Change, GUIDE, MEANWHILE, Request, SERVED, Said, Sent},
    l10n::{tr, tr_args},
    reader::text_request,
    settings::Settings,
};

/// How often the app looks for a change that the tools hand in.
const PAUSE: Duration = Duration::from_millis(40);
/// How long a change waits while the person writes in the same PDF.
const WRITING: Duration = Duration::from_secs(30);
/// How long the pages that go with a message may take to read.
const READING: Duration = Duration::from_millis(150);
const IS_WRITING: &str = "Nothing was changed: the person is writing in this document right now. Tell them, and do not try again.";
const IS_CLOSED: &str = "Nothing was changed: the person closed this document. Do not change it.";

/// A PDF that a conversation is about.
#[derive(Clone)]
pub(crate) struct Pdf {
    /// Its tab, if it has one.
    tab: Option<DocId>,
    name: SharedString,
    path: PathBuf,
}

impl Topic for Pdf {
    fn is(&self, other: &Self) -> bool {
        match (self.tab, other.tab) {
            (Some(one), Some(other)) => one == other,
            _ => self.path == other.path,
        }
    }

    fn shown(&self) -> About {
        About {
            name: self.name.clone(),
            glyph: COLOR_PDF,
        }
    }

    fn kept(&self) -> Subject {
        Subject {
            name: self.name.clone(),
            path: Some(self.path.clone()),
        }
    }

    fn recalled(kept: Subject) -> Option<Self> {
        let path = kept.path.filter(|path| path.exists())?;
        Some(Self {
            tab: None,
            name: kept.name,
            path,
        })
    }
}

/// The PDFs of a request at work, the one that was in front first.
pub(super) struct Work {
    folder: PathBuf,
    documents: Vec<Copied>,
    said: u64,
    heard: u64,
    /// What waits until the person has written what they are writing.
    waiting: Option<(Change, Instant)>,
}

struct Copied {
    tab: DocId,
    name: SharedString,
    version: u64,
    generation: u64,
    /// The last step to undo is this request's.
    continues: bool,
    is_changed: bool,
}

impl Work {
    fn names(&self) -> impl Iterator<Item = (DocId, &SharedString)> {
        self.documents.iter().map(|one| (one.tab, &one.name))
    }

    fn say(&mut self, what: &Said) -> io::Result<()> {
        tools::say(&tools::said_file(&self.folder, self.said), what)?;
        self.said += 1;
        Ok(())
    }
}

fn copy_failed(error: impl ToString) -> String {
    let mut args = FluentArgs::new();
    args.set("detail", error.to_string());
    tr_args("agent-copy-failed", &args).into()
}

fn changed_pdf(name: &SharedString) -> Entry {
    let mut args = FluentArgs::new();
    args.set("name", name.to_string());
    Entry::Activity(tr_args("agent-changed-pdf", &args))
}

/// What the person's Assistant works on in a run.
struct Pdfs {
    workspace: WeakEntity<Workspace>,
    talk: WeakEntity<Talk>,
    work: Work,
}

impl Loan for Pdfs {
    fn attend(
        &mut self,
        _: bool,
        cx: &mut AsyncWindowContext,
    ) -> Result<Option<SharedString>, String> {
        let attended = self.workspace.update_in(cx, |workspace, window, cx| {
            workspace.attend(&mut self.work, window, cx)
        });
        attended.map_err(copy_failed)?.map_err(copy_failed)?;
        // It waits until the person has written what they are writing.
        let waiting = self.work.waiting.as_ref();
        Ok(waiting.map(|(change, _)| {
            let mut args = FluentArgs::new();
            let name = &self.work.documents[change.document].name;
            args.set("name", name.to_string());
            tr_args("agent-finish-writing", &args)
        }))
    }

    fn end(self: Box<Self>, cx: &mut AsyncWindowContext) {
        let _ = self.talk.update(cx, |talk, cx| {
            for one in self.work.documents.iter().filter(|one| one.is_changed) {
                talk.note(changed_pdf(&one.name), cx);
            }
        });
    }
}

impl ChatWorkspace for Workspace {
    type Topic = Pdf;

    fn chats(&self) -> &Chats<Pdf> {
        &self.chats
    }

    fn chats_mut(&mut self) -> &mut Chats<Pdf> {
        &mut self.chats
    }

    fn lent(&self) -> Lent {
        Lent {
            app: "pdf",
            tools: tools::lent,
            action: SERVED.action,
        }
    }

    fn lend(
        &mut self,
        talk: WeakEntity<Talk>,
        mut about: Vec<Pdf>,
        front: Option<Pdf>,
        folder: &Path,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(Box<dyn Loan>, String), String> {
        // One of an earlier conversation may have no tab.
        let open: Vec<_> = about
            .iter()
            .filter(|pdf| pdf.tab.is_some())
            .cloned()
            .collect();
        if !open.is_empty() {
            about = open;
        }
        let is_front = front.is_some_and(|front| about[0].is(&front));
        let work = self.copy_pdfs(&mut about, tr("agent-by").into(), folder, cx)?;
        let guide = self.guide(work.names(), is_front);
        let lent = Pdfs {
            workspace: self.this.clone(),
            talk,
            work,
        };
        Ok((Box::new(lent), guide))
    }

    fn beside(
        &mut self,
        about: &[Pdf],
        front: Option<Pdf>,
        room: usize,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> String {
        let open = about.iter().filter_map(|pdf| Some((pdf.tab?, &pdf.name)));
        let open: Vec<_> = open.collect();
        let Some((first, _)) = open.first() else {
            return String::new();
        };
        let guide = self.guide(open.iter().copied(), front.is_some());
        let mut said = format!("\n\n{guide}{}", tools::CALLS);
        let room = room.saturating_sub(said.chars().count());
        said += &self.pages_around(*first, room).unwrap_or_default();
        said
    }

    fn agent_visible(&self, cx: &App) -> bool {
        self.panel_visible(Panel::Agent, cx)
    }

    fn kept_talks(&self) -> Option<PathBuf> {
        let directory = self.window_state.directory.as_ref()?;
        Some(directory.join("Conversations"))
    }

    fn topic_in_front(&self, _: &App) -> Option<Pdf> {
        self.pdf_of(self.active?)
    }

    fn open_topics(&self, _: &App) -> Vec<Pdf> {
        let open = self.documents.iter();
        open.filter_map(|one| self.pdf_of(one.id)).collect()
    }

    fn follow_topic(&self, topic: &mut Pdf, _: &App) -> bool {
        let is_it = |one: &&super::Document| match topic.tab {
            Some(tab) if self.documents.get_id(tab).is_some() => one.id == tab,
            _ => one.path == topic.path,
        };
        let open = self.documents.iter().find(is_it);
        match open.and_then(|one| self.pdf_of(one.id)) {
            Some(pdf) => *topic = pdf,
            None => topic.tab = None,
        }
        // One that never was in a file is gone with its tab.
        topic.tab.is_some() || topic.path.exists()
    }

    fn agent_context(&self, whole: bool, _: &Window, _: &mut Context<Self>) -> Option<Attachment> {
        let id = self.active?;
        let doc = self.session.get(id)?;
        let name = &self.documents.get_id(id)?.title;
        let selection = self
            .active_text_selection()
            .filter(|_| doc.allows_copying())
            .map(|(_, selection)| selection);
        let Some(selection) = selection else {
            let page = self.current_page()? + 1;
            return Some(Attachment {
                label: tools::page("agent-page", page as u64).into(),
                text: format!("of “{name}”").into(),
            });
        };
        let mut text = String::new();
        if whole {
            let (first, last) = (selection.pages().start() + 1, selection.pages().end() + 1);
            let config = self.session.render_config(id)?;
            let mut renderer = PageRenderer::new(doc.display.clone(), config);
            text = match first == last {
                true => format!("on page {first} of “{name}”"),
                false => format!("on the pages {first} to {last} of “{name}”"),
            };
            if let Ok((selected, _)) = read_selection(selection, &mut renderer, false) {
                text = format!("{text}: {selected}");
            }
        }
        Some(Attachment {
            label: tr("agent-selection"),
            text: text.into(),
        })
    }

    fn answer_talk(
        &mut self,
        talk: &Entity<Talk>,
        is_front: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.follow_topics(cx);
        let mut about = self.chats.about(talk.entity_id()).to_vec();
        let front = self.topic_in_front(cx).filter(|_| is_front);
        about.sort_by_key(|one| !front.as_ref().is_some_and(|front| front.is(one)));
        let asked = talk.downgrade();
        talk.update(cx, |talk, cx| {
            talk.begin(|messages| {
                cx.spawn_in(window, {
                    let workspace = self.this.clone();
                    async move |_, cx| {
                        answer(workspace, asked, about, is_front, messages, cx).await;
                    }
                })
            });
        });
    }

    fn set_up_assistants(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some(view) = &mut self.window_state.settings {
            view.show(ASSISTANTS);
        }
    }
}

impl Workspace {
    fn pdf_of(&self, id: DocId) -> Option<Pdf> {
        let tab = self.documents.get_id(id)?;
        Some(Pdf {
            tab: Some(id),
            name: tab.title.clone(),
            path: tab.path.clone(),
        })
    }

    /// Connect the assistants when their panel or their settings are open, and
    /// look again at those with a problem when the user comes back.
    pub(super) fn look_for_assistants(&self, returning: bool, cx: &mut Context<Self>) {
        let settings = self.window_state.settings.is_some();
        if settings || self.panel_visible(Panel::Agent, cx) {
            Assistants::look_for::<Settings>(returning, settings, cx);
        }
    }

    pub(super) fn focus_agent(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.about(cx).is_empty() {
            true => self.agent_focus.focus(window, cx),
            false => self.write_to_agent(window, cx),
        }
    }

    /// Gives the tools a copy of each PDF as it is on the screen.
    pub(super) fn copy_pdfs(
        &mut self,
        about: &mut [Pdf],
        by: String,
        folder: &Path,
        cx: &App,
    ) -> Result<Work, String> {
        let mut request = Request {
            by,
            documents: Vec::new(),
        };
        let mut documents = Vec::new();
        for (index, pdf) in about.iter_mut().enumerate() {
            self.follow_topic(pdf, cx);
            let Some((tab, doc)) = pdf.tab.and_then(|id| Some((id, self.session.get(id)?))) else {
                let mut args = FluentArgs::new();
                args.set("name", pdf.name.to_string());
                return Err(tr_args("agent-pdf-gone", &args).into());
            };
            let bytes = self.session.save_bytes(tab).map_err(copy_failed)?;
            tools::write_version(folder, index, 0, &pdf.name, &bytes).map_err(copy_failed)?;
            request.documents.push(Sent {
                name: pdf.name.to_string(),
                password: doc.password.clone(),
            });
            documents.push(Copied {
                tab,
                name: pdf.name.clone(),
                version: 0,
                generation: doc.edit_generation(),
                continues: false,
                is_changed: false,
            });
        }
        tools::say(&tools::request_file(folder), &request).map_err(copy_failed)?;
        Ok(Work {
            folder: folder.to_owned(),
            documents,
            said: 0,
            heard: 0,
            waiting: None,
        })
    }

    /// Tells the tools what the person changed, and answers a change that they
    /// hand in.
    pub(super) fn attend(
        &mut self,
        work: &mut Work,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> io::Result<()> {
        for index in 0..work.documents.len() {
            let one = &mut work.documents[index];
            let Some(doc) = self.session.get(one.tab) else {
                continue;
            };
            if doc.edit_generation() == one.generation {
                continue;
            }
            let bytes = self.session.save_bytes(one.tab);
            let bytes = bytes.map_err(|error| io::Error::other(error.to_string()))?;
            one.generation = doc.edit_generation();
            one.version += 1;
            one.continues = false;
            let version = one.version;
            tools::write_version(&work.folder, index, version, &one.name, &bytes)?;
            work.say(&Said::Changed {
                document: index,
                version,
            })?;
        }
        let now = cx.background_executor().now();
        let (change, since) = match work.waiting.take() {
            Some(waiting) => waiting,
            None => {
                let file = tools::change_file(&work.folder, work.heard);
                let Some(change) = tools::hear::<Change>(&file)? else {
                    return Ok(());
                };
                work.heard += 1;
                (change, now)
            }
        };
        let one = &work.documents[change.document];
        if self.is_writing_in(one.tab, window, cx) && now - since < WRITING {
            work.waiting = Some((change, since));
            return Ok(());
        }
        let answer = if change.base != one.version {
            Said::Refused {
                reason: MEANWHILE.into(),
            }
        } else if self.is_writing_in(one.tab, window, cx) {
            Said::Refused {
                reason: IS_WRITING.into(),
            }
        } else {
            let pdf = tools::changed_pdf(&work.folder, work.heard - 1);
            self.take_change(&mut work.documents[change.document], fs::read(pdf)?, cx)
        };
        work.say(&answer)
    }

    fn take_change(&mut self, one: &mut Copied, bytes: Vec<u8>, cx: &mut Context<Self>) -> Said {
        let Some(tab) = self.documents.get_id(one.tab) else {
            return Said::Refused {
                reason: IS_CLOSED.into(),
            };
        };
        let page = tab.reader.current().unwrap_or(0);
        let label = Label::of(ASSISTANT_CHANGES);
        let bytes = Arc::new(bytes);
        if let Err(error) = self.session.adopt(one.tab, bytes, label, one.continues) {
            return Said::Refused {
                reason: format!("Nothing was changed: {error}"),
            };
        }
        self.refresh_edited_document(one.tab, page);
        cx.notify();
        let doc = self.session.get(one.tab).expect("the changed PDF");
        one.generation = doc.edit_generation();
        one.version += 1;
        one.continues = true;
        one.is_changed = true;
        Said::Taken {
            version: one.version,
        }
    }

    /// Whether the person is writing something that a change of the PDF would
    /// take away from them.
    fn is_writing_in(&self, id: DocId, window: &Window, cx: &App) -> bool {
        self.comments.is_writing_in(id, cx)
            || self.content.is_writing_in(id)
            || self.legal.is_writing_in(id)
            || (self.active == Some(id) && self.forms.input_focused(window, cx))
    }

    fn end_answer(
        &mut self,
        talk: &WeakEntity<Talk>,
        changed: Vec<SharedString>,
        is_front: bool,
        outcome: Result<(), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let told = changed.iter().map(changed_pdf);
        let error = outcome.err().map(|message| Entry::Error(message.into()));
        let again = talk.update(cx, |talk, cx| {
            talk.conversation.entries.extend(told);
            let failed = error.is_some();
            talk.finish(error, failed, window, cx)
        });
        if again.unwrap_or_default()
            && let Some(talk) = talk.upgrade()
        {
            self.answer_talk(&talk, is_front, window, cx);
        }
        cx.notify();
    }
}

/// Has the assistant answer the last request of a conversation.
async fn answer(
    workspace: WeakEntity<Workspace>,
    talk: WeakEntity<Talk>,
    mut about: Vec<Pdf>,
    is_front: bool,
    messages: Receiver<Message>,
    cx: &mut AsyncWindowContext,
) {
    let _clock = clock(workspace.clone(), cx);
    let mut changed = Vec::new();
    let outcome = async {
        let (assistant, choice) = ready::<Settings>(cx).await?;
        open_all(&workspace, &mut about, cx).await;
        let folder = tempfile::tempdir().map_err(copy_failed)?;
        let by = assistant.provider.name().to_string();
        let work = workspace.update(cx, |workspace, cx| {
            workspace.copy_pdfs(&mut about, by, folder.path(), cx)
        });
        let mut work = work.map_err(copy_failed)??;
        let guide = workspace
            .read_with(cx, |workspace, _| workspace.guide(work.names(), is_front))
            .map_err(copy_failed)?;
        let prompt = talk.read_with(cx, |talk, _| talk.conversation.prompt(&guide));
        let prompt = prompt.map_err(copy_failed)?;
        let mut turn = ask(&assistant, prompt, &choice, folder, messages, SERVED)?;
        let mut hearing = cx.clone();
        let hear = async {
            while let Some(events) = turn.next().await? {
                let _ = talk.update(&mut hearing, |talk, cx| talk.take(events, cx));
            }
            Ok(())
        };
        let attend = async {
            loop {
                cx.background_executor().timer(PAUSE).await;
                let attended = workspace.update_in(cx, |workspace, window, cx| {
                    workspace.attend(&mut work, window, cx)
                });
                attended.map_err(copy_failed)?.map_err(copy_failed)?;
            }
        };
        let outcome = or(hear, attend).await;
        let documents = work.documents.into_iter().filter(|one| one.is_changed);
        changed.extend(documents.map(|one| one.name));
        outcome
    }
    .await;
    let _ = workspace.update_in(cx, |workspace, window, cx| {
        workspace.end_answer(&talk, changed, is_front, outcome, window, cx);
    });
}

/// Opens the PDFs of an earlier conversation that have no tab.
async fn open_all(
    workspace: &WeakEntity<Workspace>,
    about: &mut [Pdf],
    cx: &mut AsyncWindowContext,
) {
    let _ = workspace.update(cx, |workspace, cx| {
        for pdf in about.iter_mut() {
            workspace.follow_topic(pdf, cx);
        }
        let closed = about.iter().filter(|pdf| pdf.tab.is_none());
        let closed: Vec<_> = closed.map(|pdf| pdf.path.clone()).collect();
        if !closed.is_empty() {
            workspace.queue_open(closed, cx);
        }
    });
    while let Ok(true) = workspace.read_with(cx, |workspace, _| workspace.opening.is_at_work()) {
        cx.background_executor().timer(PAUSE).await;
    }
}

impl Workspace {
    /// What the pages around the one on the screen say, in as many characters. What takes longer
    /// than a moment to read is left to the tools.
    fn pages_around(&self, id: DocId, room: usize) -> Option<String> {
        let doc = self.session.get(id).filter(|doc| doc.allows_copying())?;
        let count = doc.info.pages.len();
        let current = self.documents.get_id(id)?.reader.current().unwrap_or(0);
        let config = self.session.render_config(id)?;
        let mut renderer = PageRenderer::new(doc.display.clone(), config);
        let (mut pages, mut used) = (BTreeMap::new(), 0);
        let started = Instant::now();
        let around = (0..count).flat_map(|far| [current.checked_sub(far), Some(current + far)]);
        for page in around.flatten().filter(|page| *page < count) {
            if pages.contains_key(&page) {
                continue;
            }
            let text = renderer.render(text_request(page)).text?;
            let said = match text.plain_text().trim() {
                "" => format!("\n## Page {}\n\n[No text: look at it.]\n", page + 1),
                text => format!("\n## Page {}\n\n{text}\n", page + 1),
            };
            used += said.chars().count();
            if used > room {
                break;
            }
            pages.insert(page, said);
            if started.elapsed() > READING {
                break;
            }
        }
        Some(pages.into_values().collect())
    }

    /// What the assistant is told before the conversation.
    fn guide<'a>(
        &self,
        open: impl Iterator<Item = (DocId, &'a SharedString)>,
        is_front: bool,
    ) -> String {
        let mut guide = format!("{GUIDE}\n# The documents\n\n");
        for (index, (tab, name)) in open.enumerate() {
            let Some(doc) = self.session.get(tab) else {
                continue;
            };
            let (number, pages) = (index + 1, doc.info.pages.len());
            guide += &format!("- {number}: “{name}”, pages: {pages}");
            if index == 0 && is_front {
                guide += ", in front of the person";
            }
            if doc.is_signed() {
                guide += ", signed: some changes would break its signatures, and are refused";
            }
            guide.push('\n');
        }
        guide
    }
}

#[cfg(all(target_os = "macos", feature = "layout-capture"))]
impl Workspace {
    /// A conversation about the PDF in front, for a picture.
    pub(super) fn stage_talk(&mut self, window: &Window, cx: &mut Context<Self>) {
        use shell::agent::{Account, Action, Assistant, Connected, Event, Model, Provider};

        let connected = Connected {
            assistant: Assistant {
                provider: Provider::Claude,
                program: "claude".into(),
                tools: "pdf-reader".into(),
            },
            account: Account {
                email: Some("name@example.com".into()),
                plan: Some("max".into()),
            },
            models: vec![Model {
                id: "opus".into(),
                name: "Opus 5.5".into(),
                detail: String::new(),
                default: true,
                earlier: false,
                efforts: Vec::new(),
                effort: None,
                speeds: Vec::new(),
            }],
        };
        cx.global_mut::<Assistants>()
            .set(Provider::Claude, Ok(connected));
        self.show_panel(Panel::Agent, window, cx);
        let context = self.agent_context(true, window, cx);
        let step = |id: &str, action| {
            let id = id.to_owned();
            let done = Event::StepDone {
                id: id.clone(),
                problem: None,
            };
            [Event::Step { id, action }, done]
        };
        let steps = step("read", Action::Read)
            .into_iter()
            .chain(step("look", Action::Show(tools::page("agent-looked-at-page", 1))))
            .chain(step("note", Action::Comment))
            .chain(step("turn", Action::Pages))
            .chain([Event::Say("The notice period is **30 days** on page 1, but the schedule gives 60. I left a comment there.".into())]);
        self.talk().clone().update(cx, |talk, _| {
            let request = "Does the notice period match the schedule? Leave a comment if not.";
            talk.conversation.submit(request.into(), context);
            for event in steps {
                talk.conversation.take(event);
            }
            let mut args = FluentArgs::new();
            args.set("name", "Lease.pdf");
            let changed = Entry::Activity(tr_args("agent-changed-pdf", &args));
            talk.conversation.finish(Some(changed));
        });
    }
}

#[cfg(test)]
mod tests {
    // The one of GPUI would stand for it.
    use core::prelude::v1::test;
    use std::thread;

    use gpui_kit::TestAppContext;
    use pdfcraft_engine::{Edit, Protection, Session};
    use serde_json::{Value, json};

    use super::*;
    use crate::{agent_tools::Tools, workspace::tests::open};
    use shell::settings_view::SettingsWorkspace as _;

    /// A window with a PDF, and a request about it at work.
    struct Asked {
        workspace: Entity<Workspace>,
        id: DocId,
        file: Vec<u8>,
        work: Work,
        tools: Option<Tools>,
        _folders: [tempfile::TempDir; 2],
    }

    impl Asked {
        fn new(file: Vec<u8>, password: Option<&str>, cx: &mut TestAppContext) -> Self {
            let folders = [(); 2].map(|()| tempfile::tempdir().unwrap());
            let path = folders[0].path().join("Lease.pdf");
            fs::write(&path, &file).unwrap();
            let workspace = open(cx);
            let (id, work) = cx.update(|cx| {
                workspace.update(cx, |workspace, cx| {
                    let context = workspace.session.open_context();
                    let bytes = Arc::new(file.clone());
                    let name = Some(path.to_string_lossy().into_owned());
                    let opened = context.prepare_open("Lease.pdf", name, bytes.clone(), password);
                    let (_, identity) = publish::read_version(&path).unwrap();
                    workspace.install_pdf(path, opened.unwrap(), bytes, identity, cx);
                    let id = workspace.active.unwrap();
                    let mut about = [workspace.pdf_of(id).unwrap()];
                    let folder = folders[1].path();
                    let work = workspace.copy_pdfs(&mut about, "Claude".into(), folder, cx);
                    (id, work.unwrap())
                })
            });
            let tools = Some(Tools::open(folders[1].path()).unwrap());
            Self {
                workspace,
                id,
                file,
                work,
                tools,
                _folders: folders,
            }
        }

        /// What a tool answers, and whether it failed. The app attends to it as
        /// it does for an assistant.
        fn call(
            &mut self,
            name: &str,
            arguments: Value,
            cx: &mut TestAppContext,
        ) -> (String, bool) {
            let mut tools = self.tools.take().unwrap();
            let message = json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": name, "arguments": arguments},
            });
            let calling = thread::spawn(move || {
                let mut reply = Vec::new();
                let line = message.to_string();
                tools.serve(line.as_bytes(), &mut reply).unwrap();
                (tools, serde_json::from_slice::<Value>(&reply).unwrap())
            });
            while !calling.is_finished() {
                self.attend(cx);
                thread::sleep(Duration::from_millis(5));
            }
            let (tools, reply) = calling.join().unwrap();
            self.tools = Some(tools);
            let result = &reply["result"];
            let text = result["content"][0]["text"].as_str().unwrap_or_default();
            (text.to_owned(), result["isError"] == true)
        }

        fn attend(&mut self, cx: &mut TestAppContext) {
            let window = cx.windows()[0];
            let Self {
                workspace, work, ..
            } = self;
            cx.update_window(window, |_, window, cx| {
                workspace.update(cx, |workspace, cx| workspace.attend(work, window, cx))
            })
            .unwrap()
            .unwrap();
        }

        fn update<R>(
            &self,
            cx: &mut TestAppContext,
            change: impl FnOnce(&mut Workspace, &mut Context<Workspace>) -> R,
        ) -> R {
            cx.update(|cx| self.workspace.update(cx, change))
        }

        fn rotations(&self, cx: &mut TestAppContext) -> Vec<u16> {
            self.update(cx, |workspace, _| {
                let pages = &workspace.session.get(self.id).unwrap().info.pages;
                pages.iter().map(|page| page.rotation).collect()
            })
        }

        fn saved(&self, cx: &mut TestAppContext) -> Arc<Vec<u8>> {
            self.update(cx, |workspace, _| {
                workspace.session.save_bytes(self.id).unwrap()
            })
        }
    }

    fn pages(count: usize) -> Vec<u8> {
        let blank = Session::new().create_blank(612., 792., count);
        blank.unwrap().to_vec()
    }

    #[gpui_kit::test]
    fn a_request_is_one_step_to_undo_and_adds_to_the_file(cx: &mut TestAppContext) {
        let mut asked = Asked::new(pages(3), None, cx);
        let turn = json!({"doc": 1, "pages": [1], "degrees": 90});
        assert!(!asked.call("page_rotate", turn.clone(), cx).1);
        assert!(!asked.call("page_rotate", turn, cx).1);
        assert_eq!(asked.rotations(cx), [180, 0, 0]);
        let note = json!({
            "doc": 1, "page": 2, "type": "note", "at": [40, 40], "contents": "Too long",
        });
        let (told, failed) = asked.call("comment_add", note, cx);
        assert!(!failed, "{told}");
        let saved = asked.saved(cx);
        assert!(saved.starts_with(&asked.file), "the file only grew");
        let (comments, _) = asked.call("comment_list", json!({"doc": 1}), cx);
        assert!(comments.contains("Claude"), "{comments}");

        asked.update(cx, |workspace, cx| workspace.undo_redo(false, cx));
        assert_eq!(asked.rotations(cx), [0, 0, 0]);
        assert_eq!(*asked.saved(cx), asked.file);
        asked.update(cx, |workspace, cx| {
            let doc = workspace.session.get(asked.id).unwrap();
            assert!(doc.undo_label().is_none(), "nothing else to undo");
            workspace.undo_redo(true, cx);
        });
        assert_eq!(asked.rotations(cx), [180, 0, 0]);
    }

    #[gpui_kit::test]
    fn what_the_person_changes_meanwhile_stays(cx: &mut TestAppContext) {
        let mut asked = Asked::new(pages(3), None, cx);
        let turn = json!({"doc": 1, "pages": [1], "degrees": 90});
        assert!(!asked.call("page_rotate", turn.clone(), cx).1);
        asked.update(cx, |workspace, cx| {
            let pages = vec![1];
            workspace.apply_edit(asked.id, Edit::RotatePages { pages, degrees: 90 }, 1, cx)
        });
        // The app had not said so yet, or it had: either way it is told once.
        assert_eq!(
            asked.call("page_rotate", turn.clone(), cx),
            (MEANWHILE.into(), true)
        );
        assert_eq!(asked.rotations(cx), [90, 90, 0]);
        assert!(!asked.call("page_rotate", turn, cx).1);
        assert_eq!(asked.rotations(cx), [180, 90, 0]);
        // Each of the three is a step of its own, in the order they were made.
        for rotations in [[90, 90, 0], [90, 0, 0], [0, 0, 0]] {
            asked.update(cx, |workspace, cx| workspace.undo_redo(false, cx));
            assert_eq!(asked.rotations(cx), rotations);
        }

        asked.update(cx, |workspace, cx| workspace.close(asked.id, cx));
        let turn = json!({"doc": 1, "pages": [3], "degrees": 90});
        assert_eq!(
            asked.call("page_rotate", turn, cx),
            (IS_CLOSED.into(), true)
        );
    }

    #[gpui_kit::test]
    fn the_tools_open_a_protected_pdf_and_no_others(cx: &mut TestAppContext) {
        let mut session = Session::new();
        let id = session
            .open("Lease.pdf", None, Arc::new(pages(1)), None)
            .unwrap();
        session
            .apply(
                id,
                Edit::Protect(Protection {
                    open_password: Some("open".into()),
                    ..Protection::default()
                }),
            )
            .unwrap();
        let file = session.save_bytes(id).unwrap().to_vec();
        let mut asked = Asked::new(file, Some("open"), cx);
        let turn = json!({"doc": 1, "pages": [1], "degrees": 90});
        let (told, failed) = asked.call("page_rotate", turn, cx);
        assert!(!failed, "{told}");
        assert_eq!(asked.rotations(cx), [90]);
        for name in ["doc_open", "doc_save", "redact_apply", "command_run"] {
            assert!(asked.call(name, json!({"path": "Lease.pdf"}), cx).1);
        }
    }

    /// `cargo test -p pdf-reader real_assistants -- --ignored --nocapture`
    #[gpui_kit::test]
    #[ignore = "sends a request to Anthropic and OpenAI with the accounts on this computer"]
    fn real_assistants_change_a_pdf(cx: &mut TestAppContext) {
        use shell::agent::Provider;

        cx.executor().allow_parking();
        let asked = Asked::new(pages(2), None, cx);
        let window = cx.windows()[0];
        let mut notes = 0;
        for provider in Provider::ALL {
            cx.update_window(window, |_, window, cx| {
                asked.workspace.update(cx, |workspace, cx| {
                    let choose = |settings: &mut Settings| {
                        settings.assistants.choose(provider, Default::default());
                    };
                    workspace.change_settings(choose, window, cx);
                    Assistants::go_live(cx);
                    workspace.show_panel(Panel::Agent, window, cx);
                    Assistants::look_for::<Settings>(false, false, cx);
                });
            })
            .unwrap();
            let start = std::time::Instant::now();
            let wait = |cx: &mut TestAppContext| {
                let (answer, said) = cx.read(|cx| {
                    let answer = cx.global::<Assistants>().answer(provider).clone();
                    let talk = asked.workspace.read(cx).talk().read(cx);
                    let said = serde_json::to_string_pretty(&talk.conversation.entries);
                    (answer, said.unwrap())
                });
                let is_late = start.elapsed().as_secs() > 180;
                assert!(!is_late, "no answer: {answer:?} {said}");
                cx.executor().advance_clock(PAUSE);
                cx.run_until_parked();
                thread::sleep(Duration::from_millis(5));
            };
            while cx.read(|cx| cx.global::<Assistants>().answer(provider).is_none()) {
                wait(cx);
            }
            if cx.read(|cx| cx.global::<Assistants>().connected(provider).is_none()) {
                println!("{provider:?} cannot be asked here");
                continue;
            }
            notes += 1;
            // This test is not the reader: the built app serves the tools.
            let exe = std::env::current_exe().unwrap();
            let mut folders = exe.ancestors().map(|folder| folder.join("pdf-reader"));
            let app = folders
                .find(|app| app.is_file())
                .expect("build the app first");
            cx.update_window(window, |_, window, cx| {
                let known = cx.global::<Assistants>().connected(provider);
                let mut connected = known.unwrap().clone();
                connected.assistant.tools = app;
                cx.global_mut::<Assistants>().set(provider, Ok(connected));
                asked.workspace.update(cx, |workspace, cx| {
                    let request = "Write “Notice period: 30 days” at the top of page 1, put a sticky note next to it that says “Check this”, and turn page 2 a quarter clockwise. Look at page 1 at the end.";
                    let composer = workspace.talk().read(cx).composer.clone();
                    composer.update(cx, |input, cx| input.set_value(request, window, cx));
                    workspace.ask_agent(window, cx);
                });
            })
            .unwrap();
            let chat = |cx: &App| asked.workspace.read(cx).talk().clone();
            while cx.read(|cx| chat(cx).read(cx).conversation.working) {
                wait(cx);
            }
            cx.read(|cx| {
                let entries = &chat(cx).read(cx).conversation.entries;
                println!("{provider:?} {:?}", start.elapsed());
                println!("{}", serde_json::to_string_pretty(entries).unwrap());
            });
            asked.update(cx, |workspace, _| {
                let doc = workspace.session.get(asked.id).unwrap();
                assert_eq!(doc.info.annotations.len(), notes);
                assert_eq!(doc.info.pages[1].rotation as usize, notes * 90);
                assert_eq!(doc.undo_label().unwrap().wording, ASSISTANT_CHANGES);
            });
        }
        assert!(notes > 0, "sign in to an assistant first");
    }

    /// The names are PdfCraft's, and may change with it.
    #[test]
    fn every_tool_exists() {
        for name in SERVED.names {
            let action = (SERVED.action)(name, &json!({}));
            let needs = ["text_find", "page_render", "text_replace", "form_fill"];
            assert!(tools::tool(name).is_some(), "{name}");
            assert!(action.is_some() || needs.contains(name), "{name}");
        }
    }
}

//! The tools an assistant gets for PDFs, which are PdfCraft's own. They work on
//! copies in the request's folder, in a process that the assistant starts. The
//! app has the last word: it takes every change into the open PDF at once, or
//! refuses it, and says when the person changed something meanwhile.
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::LazyLock,
    thread,
    time::{Duration, Instant},
};

use fluent_bundle::FluentArgs;
use pdfcraft_automation::{Automation, ToolDef, mcp::McpServer, tools};
use pdfcraft_engine::DocId;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use shell::agent::{Action, Served, Tool as Lendable};

use crate::l10n::tr_args;

pub(crate) const GUIDE: &str = include_str!("agent_guide.txt");
/// How the person's Assistant calls the tools it needs most.
pub(crate) const CALLS: &str = include_str!("agent_calls.txt");

pub(crate) const SERVED: Served = Served {
    names: &[
        "doc_info",
        "doc_list",
        "text_extract",
        "text_find",
        "text_word_count",
        "text_paragraphs",
        "text_styles",
        "page_render",
        "page_images",
        "object_list",
        "bookmark_list",
        "form_fields",
        "link_list",
        "comment_list",
        "sign_list",
        "doc_hidden_info",
        "doc_audit_redactions",
        "doc_compare",
        "doc_header_footers",
        "text_replace",
        "text_edit",
        "page_add_text",
        "page_rotate",
        "page_delete",
        "page_move",
        "page_reverse",
        "page_insert_blank",
        "page_duplicate",
        "page_number",
        "page_set_box",
        "page_scale",
        "bookmark_add",
        "bookmark_rename",
        "bookmark_delete",
        "bookmark_move",
        "bookmark_set_page",
        "bookmark_set_style",
        "bookmark_from_structure",
        "bookmark_from_text_styles",
        "form_fill",
        "form_reset",
        "form_add_field",
        "form_delete_field",
        "form_set_props",
        "form_detect_fields",
        "comment_add",
        "comment_reply",
        "comment_edit",
        "comment_delete",
        "comment_mark",
        "comment_set_status",
        "link_add",
        "link_edit",
        "link_delete",
        "doc_header_footer",
        "doc_watermark",
        "doc_remove_marks",
        "doc_set_info",
        "doc_compare_mark",
        "redact_mark",
        "redact_clear",
        "image_edit",
        "object_move",
        "edit_undo",
    ],
    purpose: "You help someone with their PDFs.",
    web: true,
    action: action_of,
};

/// How the conversation shows a call.
fn action_of(name: &str, arguments: &Value) -> Option<Action> {
    let words = |key: &str| {
        let text = arguments[key].as_str().unwrap_or_default();
        text.split_whitespace().count()
    };
    let is_change = tool(name).is_some_and(|tool| !tool.read_only);
    Some(match name {
        "text_find" => Action::Find(arguments["query"].as_str()?.into()),
        "page_render" => Action::Show(page("agent-looked-at-page", arguments["page"].as_u64()?)),
        "text_replace" => Action::Replace {
            old: arguments["find"].as_str()?.into(),
            new: arguments["replace"].as_str()?.into(),
        },
        "text_edit" | "page_add_text" => Action::Write {
            words: words("text"),
        },
        "form_fill" => Action::Change {
            count: arguments["values"].as_object()?.len(),
        },
        "comment_add" | "comment_reply" | "comment_edit" => Action::Comment,
        _ if is_change && name.starts_with("page_") => Action::Pages,
        _ if is_change => Action::Change { count: 1 },
        _ => Action::Read,
    })
}

pub(crate) fn page(name: &str, number: u64) -> String {
    let mut args = FluentArgs::new();
    args.set("page", number);
    tr_args(name, &args).into()
}

pub(crate) fn tool(name: &str) -> Option<&'static ToolDef> {
    static TOOLS: LazyLock<Vec<ToolDef>> = LazyLock::new(|| {
        let mut tools = tools();
        tools.retain(|tool| SERVED.names.contains(&tool.name));
        tools
    });
    TOOLS.iter().find(|tool| tool.name == name)
}

/// What the app gives the tools at the start.
#[derive(Serialize, Deserialize)]
pub(crate) struct Request {
    /// Who the comments are by.
    pub by: String,
    pub documents: Vec<Sent>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Sent {
    pub name: String,
    pub password: Option<String>,
}

/// What the app says while the tools work, one file each.
#[derive(Serialize, Deserialize)]
pub(crate) enum Said {
    /// The person changed a PDF: there is a new version of it.
    Changed {
        document: usize,
        version: u64,
    },
    /// The change is in the open PDF, whose version this is now.
    Taken {
        version: u64,
    },
    Refused {
        reason: String,
    },
}

/// What the tools ask the app to take, with the PDF beside it.
#[derive(Serialize, Deserialize)]
pub(crate) struct Change {
    pub document: usize,
    /// The version it was made in.
    pub base: u64,
}

pub(crate) const MEANWHILE: &str = "Nothing was changed: the person changed the document meanwhile. Read again what you work on, then repeat the call.";
const NO_ANSWER: &str = "Nothing was changed: the document cannot be changed now. Tell the person, and do not try again.";

/// How long the app may take to answer. A program may give up on a tool after a
/// minute.
const PATIENCE: Duration = Duration::from_secs(50);
const PAUSE: Duration = Duration::from_millis(10);

pub(crate) fn request_file(folder: &Path) -> PathBuf {
    folder.join("request.json")
}

pub(crate) fn said_file(folder: &Path, number: u64) -> PathBuf {
    folder.join(format!("said-{number}.json"))
}

pub(crate) fn change_file(folder: &Path, number: u64) -> PathBuf {
    folder.join(format!("change-{number}.json"))
}

/// The PDF of a change.
pub(crate) fn changed_pdf(folder: &Path, number: u64) -> PathBuf {
    folder.join(format!("change-{number}.pdf"))
}

/// The only folder that the tools reach.
fn documents(folder: &Path) -> PathBuf {
    folder.join("documents")
}

/// A version of a PDF, under its own name.
pub(crate) fn version_file(folder: &Path, document: usize, version: u64, name: &str) -> PathBuf {
    documents(folder)
        .join(format!("{}-{version}", document + 1))
        .join(name)
}

pub(crate) fn write_version(
    folder: &Path,
    document: usize,
    version: u64,
    name: &str,
    bytes: &[u8],
) -> io::Result<()> {
    let file = version_file(folder, document, version, name);
    fs::create_dir_all(file.parent().expect("a folder for each version"))?;
    fs::write(file, bytes)
}

/// Says something to the other side, which sees all of it or nothing yet.
pub(crate) fn say(file: &Path, what: &impl Serialize) -> io::Result<()> {
    let whole = file.with_extension("part");
    fs::write(&whole, serde_json::to_vec(what)?)?;
    fs::rename(whole, file)
}

/// What the other side said, if it did by now.
pub(crate) fn hear<T: DeserializeOwned>(file: &Path) -> io::Result<Option<T>> {
    match fs::read(file) {
        Ok(said) => Ok(Some(serde_json::from_slice(&said)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The copies of a request, and the tools at work on them.
pub(crate) struct Tools {
    folder: PathBuf,
    request: Request,
    versions: Vec<u64>,
    server: McpServer,
    heard: u64,
    changes: u64,
    /// The person changed something that the assistant was not told of.
    is_stale: bool,
}

impl Tools {
    pub(crate) fn open(folder: &Path) -> io::Result<Self> {
        let request: Request = serde_json::from_slice(&fs::read(request_file(folder))?)?;
        let versions = vec![0; request.documents.len()];
        let server = open_copies(folder, &request, &versions)?;
        Ok(Self {
            folder: folder.to_owned(),
            request,
            versions,
            server,
            heard: 0,
            changes: 0,
            is_stale: false,
        })
    }

    pub(crate) fn serve(
        &mut self,
        input: impl io::BufRead,
        mut output: impl io::Write,
    ) -> io::Result<()> {
        for line in input.lines() {
            let Ok(message) = serde_json::from_str::<Value>(&line?) else {
                continue;
            };
            if let Some(reply) = self.answer(message)? {
                writeln!(output, "{reply}")?;
                output.flush()?;
            }
        }
        Ok(())
    }

    fn answer(&mut self, message: Value) -> io::Result<Option<Value>> {
        match message["method"].as_str() {
            Some("tools/list") => Ok(Some(
                json!({"jsonrpc": "2.0", "id": message["id"], "result": {"tools": listed()}}),
            )),
            Some("tools/call") => self.call(message),
            Some("initialize") => Ok(self.server.handle(&message).map(|mut reply| {
                reply["result"]["instructions"] = SERVED.purpose.into();
                reply["result"]["capabilities"] = json!({"tools": {}});
                reply
            })),
            Some(method) if method.starts_with("resources/") => Ok(Some(json!({
                "jsonrpc": "2.0",
                "id": message["id"],
                "error": {"code": -32601, "message": "there are only tools"},
            }))),
            _ => Ok(self.server.handle(&message)),
        }
    }

    fn call(&mut self, mut message: Value) -> io::Result<Option<Value>> {
        let id = message["id"].clone();
        let failed = |why: &str| {
            Ok(Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"content": [{"type": "text", "text": why}], "isError": true},
            })))
        };
        let Some(tool) = message["params"]["name"].as_str().and_then(tool) else {
            return failed("There is no such tool.");
        };
        while let Some(said) = self.hear()? {
            self.note(&said)?;
        }
        if self.is_stale && !tool.read_only {
            self.is_stale = false;
            return failed(MEANWHILE);
        }
        if !tool.input_schema["properties"]["author"].is_null() {
            message["params"]["arguments"]["author"] = self.request.by.as_str().into();
        }
        let before = self.generations();
        let reply = self.server.handle(&message);
        for (document, (was, is)) in before.into_iter().zip(self.generations()).enumerate() {
            if was != is
                && let Some(reason) = self.hand_in(document)?
            {
                self.reopen()?;
                self.is_stale = false;
                return failed(&reason);
            }
        }
        Ok(reply)
    }

    fn generations(&self) -> Vec<Option<u64>> {
        let session = self.server.automation().session();
        (0..self.versions.len())
            .map(|document| Some(session.get(copy_id(document))?.edit_generation()))
            .collect()
    }

    /// Gives a changed copy to the app and waits for its answer. Returns why it
    /// did not take it.
    fn hand_in(&mut self, document: usize) -> io::Result<Option<String>> {
        let session = self.server.automation().session();
        let bytes = match session.save_bytes(copy_id(document)) {
            Ok(bytes) => bytes,
            Err(error) => return Ok(Some(format!("Nothing was changed: {error}"))),
        };
        let number = self.changes;
        self.changes += 1;
        let pdf = changed_pdf(&self.folder, number);
        fs::write(&pdf, bytes.as_slice())?;
        let change = Change {
            document,
            base: self.versions[document],
        };
        say(&change_file(&self.folder, number), &change)?;
        let start = Instant::now();
        while start.elapsed() < PATIENCE {
            match self.hear()? {
                Some(Said::Taken { version }) => {
                    let name = &self.request.documents[document].name;
                    let file = version_file(&self.folder, document, version, name);
                    fs::create_dir_all(file.parent().expect("a folder for each version"))?;
                    fs::rename(pdf, file)?;
                    self.versions[document] = version;
                    return Ok(None);
                }
                Some(Said::Refused { reason }) => return Ok(Some(reason)),
                Some(Said::Changed { document, version }) => self.versions[document] = version,
                None => thread::sleep(PAUSE),
            }
        }
        Ok(Some(NO_ANSWER.into()))
    }

    fn hear(&mut self) -> io::Result<Option<Said>> {
        let said = hear(&said_file(&self.folder, self.heard))?;
        self.heard += u64::from(said.is_some());
        Ok(said)
    }

    /// Learns what the app said between two calls.
    fn note(&mut self, said: &Said) -> io::Result<()> {
        if let Said::Changed { document, version } = said {
            self.versions[*document] = *version;
            self.is_stale = true;
            self.reopen()?;
        }
        Ok(())
    }

    fn reopen(&mut self) -> io::Result<()> {
        self.server = open_copies(&self.folder, &self.request, &self.versions)?;
        Ok(())
    }
}

/// What the app lends to the person's Assistant.
pub(crate) fn lent() -> Vec<Lendable> {
    let tools = listed().into_iter().map(|mut tool| Lendable {
        kind: match tool["annotations"]["readOnlyHint"] == true {
            true => "READ",
            false => "WRITE",
        },
        name: tool["name"].as_str().unwrap_or_default().to_owned(),
        description: tool["description"].as_str().unwrap_or_default().to_owned(),
        input_schema: tool["inputSchema"].take(),
    });
    tools.collect()
}

/// The tools with what the assistant is told of them.
fn listed() -> Vec<Value> {
    let tools = SERVED.names.iter().filter_map(|name| tool(name));
    let listed = tools.map(|tool| {
        let mut schema = tool.input_schema.clone();
        if let Some(properties) = schema["properties"].as_object_mut() {
            properties.remove("author");
            if let Some(doc) = properties.get_mut("doc") {
                doc["description"] = "The number of the document.".into();
            }
        }
        json!({
            "name": tool.name,
            "description": tool.description,
            "inputSchema": schema,
            "annotations": {"readOnlyHint": tool.read_only},
        })
    });
    listed.collect()
}

fn copy_id(document: usize) -> DocId {
    DocId(document as u64 + 1)
}

/// Opens the copies as the documents 1, 2 and so on.
fn open_copies(folder: &Path, request: &Request, versions: &[u64]) -> io::Result<McpServer> {
    let mut automation = Automation::new().with_root(documents(folder))?;
    for (document, sent) in request.documents.iter().enumerate() {
        let path = version_file(folder, document, versions[document], &sent.name);
        let mut arguments = json!({"path": path});
        if let Some(password) = &sent.password {
            arguments["password"] = password.as_str().into();
        }
        automation
            .call("doc_open", &arguments)
            .map_err(|error| io::Error::other(error.to_string()))?;
    }
    Ok(McpServer::new(automation))
}

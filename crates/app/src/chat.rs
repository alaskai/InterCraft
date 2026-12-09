// Built-in chat panel. The conversation runs on a background thread with its own
// tool host, which edits the project files. The viewer picks those edits up from
// disk, the same way it does for an external MCP client.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use eframe::egui;
use intercraft_llm::{
    claude_code_version, AnthropicChat, AnthropicSettings, Cancelled, ChatEvent, ChatSession,
    ClaudeCodeChat, ClaudeCodeSettings, OpenAiChat, OpenAiSettings, ToolDef, ToolExecutor, Usage,
    ANTHROPIC_MODELS, CLAUDE_CODE_MODELS, OPENAI_PRESETS,
};
use intercraft_tools::ToolHost;
use serde_json::{json, Value};

use crate::settings::{self, Explain, KeySource, Provider, Settings, EFFORTS};

enum Command {
    Send { text: String, images: Vec<String>, again: bool },
    Reset,
    Configure(Config),
    /// Pick up the conversations saved with the project.
    Restore(Value),
}

/// Everything the worker needs to talk to either provider.
#[derive(Clone)]
struct Config {
    provider: Provider,
    anthropic: AnthropicSettings,
    claude_code: ClaudeCodeSettings,
    openai: OpenAiSettings,
}

/// Said to the model in Claude Code sessions, on top of the MCP server's own guide.
const CLAUDE_CODE_PROMPT: &str = "You are running inside the InterCraft desktop app's chat panel. \
The user watches the 3D viewer update after each tool call. Only the InterCraft tools are available. \
Keep replies short and give measured numbers from the build reports.";

enum Reply {
    Event(ChatEvent),
    Failed(String),
    Stopped,
    /// Each provider's conversation after a reply, to save with the project.
    State(Value),
}

enum Message {
    /// The text, and whether a sketch went with it.
    User(String, bool),
    Assistant { model: String, items: Vec<Item> },
    Notice(String),
    Error(String),
}

enum Item {
    Text(String),
    Note(String),
    Tool(ToolCall),
}

struct ToolCall {
    id: String,
    name: String,
    input: Value,
    /// None while running.
    result: Option<(bool, Value)>,
    /// For ask_user: what the user picked or typed.
    answer: Option<String>,
    /// For ask_user: the "Other" text box and the multi-select ticks.
    other: String,
    picks: Vec<bool>,
}

/// Most messages kept in a saved chat, newest last.
const MAX_SAVED_MESSAGES: usize = 300;
/// Longest tool result kept in a saved chat. The model's own copy is saved separately.
const MAX_SAVED_OUTPUT: usize = 4000;

impl Message {
    /// For the saved chat. Notices and errors are about one session, so they're left out.
    fn to_json(&self) -> Option<Value> {
        match self {
            Message::User(text, sketch) => Some(json!({ "user": text, "sketch": sketch })),
            Message::Assistant { model, items } => {
                let items: Vec<Value> = items
                    .iter()
                    .map(|item| match item {
                        Item::Text(text) => json!({ "text": text }),
                        Item::Note(text) => json!({ "note": text }),
                        Item::Tool(call) => {
                            let (ok, output) = call.result.as_ref().map_or((false, Value::Null), |(ok, out)| (*ok, out.clone()));
                            // Big results (pictures, long reports) are cut down: this copy is only for reading back.
                            let output = match output.to_string() {
                                text if text.len() > MAX_SAVED_OUTPUT => {
                                    let cut: String = text.chars().take(MAX_SAVED_OUTPUT).collect();
                                    Value::String(format!("{cut}… (shortened)"))
                                }
                                _ => output,
                            };
                            json!({ "tool": call.name, "id": call.id, "input": call.input, "ok": ok, "output": output, "answer": call.answer })
                        }
                    })
                    .collect();
                Some(json!({ "assistant": items, "model": model }))
            }
            Message::Notice(_) | Message::Error(_) => None,
        }
    }

    fn from_json(value: &Value) -> Option<Message> {
        if let Some(text) = value["user"].as_str() {
            return Some(Message::User(text.to_owned(), value["sketch"] == true));
        }
        let items = value["assistant"].as_array()?;
        let items = items
            .iter()
            .filter_map(|item| {
                if let Some(text) = item["text"].as_str() {
                    Some(Item::Text(text.to_owned()))
                } else if let Some(text) = item["note"].as_str() {
                    Some(Item::Note(text.to_owned()))
                } else {
                    Some(Item::Tool(ToolCall {
                        id: item["id"].as_str()?.to_owned(),
                        name: item["tool"].as_str()?.to_owned(),
                        input: item["input"].clone(),
                        // A call cut off by closing the app reads as failed, never as still running.
                        result: Some((item["ok"] == true, item["output"].clone())),
                        answer: item["answer"].as_str().map(str::to_owned),
                        other: String::new(),
                        picks: Vec::new(),
                    }))
                }
            })
            .collect();
        Some(Message::Assistant { model: value["model"].as_str().unwrap_or_default().to_owned(), items })
    }
}

/// The conversation in plain words, newest part kept, for a model that has lost it.
fn recap(messages: &[Message]) -> String {
    let mut lines = Vec::new();
    for message in messages {
        match message {
            Message::User(text, _) => lines.push(format!("User: {text}")),
            Message::Assistant { items, .. } => {
                let said: Vec<&str> = items.iter().filter_map(|i| if let Item::Text(t) = i { Some(t.as_str()) } else { None }).collect();
                let tools: Vec<&str> = items.iter().filter_map(|i| if let Item::Tool(c) = i { Some(c.name.as_str()) } else { None }).collect();
                let mut line = format!("You: {}", said.join(" "));
                if !tools.is_empty() {
                    line += &format!(" (tools used: {})", tools.join(", "));
                }
                lines.push(line);
            }
            _ => {}
        }
    }
    let mut kept = Vec::new();
    let mut size = 0;
    for line in lines.iter().rev() {
        size += line.len();
        if size > 10_000 {
            break;
        }
        kept.push(line.as_str());
    }
    if kept.is_empty() {
        return String::new();
    }
    kept.reverse();
    format!(
        "[This project's earlier chat was saved and is given here because the session it ran in is gone. \
         It is background, not a new request. The project itself is as get_project shows it now.]\n{}\n[End of the earlier chat.]",
        kept.join("\n")
    )
}

pub struct ChatPanel {
    project_dir: PathBuf,
    settings: Settings,
    api_key: String,
    key_source: KeySource,
    key_input: String,
    /// Key for the OpenAI-compatible server currently set, if one is saved.
    server_key: String,
    /// Set when the user asks for the Settings window from the chat panel.
    pub wants_settings: bool,
    settings_error: Option<String>,
    /// Result of `claude --version`, checked when Claude Code is chosen.
    claude_code: Option<Option<String>>,

    worker: Option<(Sender<Command>, Receiver<Reply>)>,
    cancel: Arc<AtomicBool>,
    busy: bool,
    /// What was last sent to the model, and whether the reply to it failed.
    last_sent: Option<(String, Vec<String>)>,
    failed: bool,
    /// New chat set the last one aside, and it can still be brought back.
    can_undo_clear: bool,
    /// Parts and groups that can be @ mentioned, refreshed by the app while the input has an @.
    mentionables: Vec<crate::mention::Mentionable>,
    /// Faces, edges and corners the user Alt-clicked in this chat.
    references: Vec<crate::mention::Mentionable>,
    /// Put the cursor at the end of the input and focus it on the next frame.
    focus_end: bool,
    /// Which suggestion is highlighted, and the @ whose list was closed with Escape.
    mention_pick: usize,
    mention_closed: Option<usize>,
    /// When the running reply was asked for.
    busy_since: std::time::Instant,
    messages: Vec<Message>,
    markdown: egui_commonmark::CommonMarkCache,
    input: String,
    /// A sketch waiting to go with the next message: base64 PNG and its written summary.
    sketch: Option<(String, String)>,
    usage: Usage,
    /// Every Usage event of this chat added up, for the real model runs.
    #[cfg(test)]
    usage_total: [u64; 4],
    /// Estimated dollars for the newest reply and for the whole conversation, and
    /// whether any price was known at all.
    reply_cost: f64,
    chat_cost: f64,
    cost_known: bool,
    /// What the model is doing right now, for the caption over the 3D view.
    caption: crate::caption::Caption,
    /// Each provider's conversation as last saved, so the model keeps its context when
    /// the project is opened again.
    sessions: Value,
    /// Saved conversations the worker hasn't been given yet (it starts on first use).
    restore: Option<Value>,
    ctx: egui::Context,
}

/// A tool call as the model-run tests see it: reply number, name, input and result.
#[cfg(test)]
pub type TestCall = (usize, String, Value, Option<(bool, Value)>);

impl ChatPanel {
    pub fn new(ctx: egui::Context, project_dir: PathBuf) -> Self {
        let (api_key, key_source) = settings::load_api_key();
        let settings = Settings::load();
        let server_key = match settings.provider {
            Provider::OpenAi => settings::load_server_key(&settings.openai_base_url),
            _ => String::new(),
        };
        let claude_code = (settings.provider == Provider::ClaudeCode).then(claude_code_version);
        let panel = Self {
            project_dir,
            settings,
            wants_settings: false,
            api_key,
            key_source,
            key_input: String::new(),
            server_key,
            settings_error: None,
            claude_code,
            worker: None,
            cancel: Arc::new(AtomicBool::new(false)),
            busy: false,
            last_sent: None,
            failed: false,
            can_undo_clear: false,
            mentionables: Vec::new(),
            references: Vec::new(),
            focus_end: false,
            mention_pick: 0,
            mention_closed: None,
            busy_since: std::time::Instant::now(),
            messages: Vec::new(),
            markdown: Default::default(),
            input: String::new(),
            sketch: None,
            usage: Usage::default(),
            #[cfg(test)]
            usage_total: [0; 4],
            reply_cost: 0.0,
            chat_cost: 0.0,
            cost_known: false,
            caption: Default::default(),
            sessions: Value::Null,
            restore: None,
            ctx,
        };
        let mut panel = panel;
        if !panel.load_saved() {
            panel.can_undo_clear = crate::chat_store::has_previous(&panel.project_dir);
        }
        panel
    }

    /// Bring back the chat saved with this project. False when there is none.
    fn load_saved(&mut self) -> bool {
        let Some(saved) = crate::chat_store::load(&self.project_dir) else { return false };
        let messages: Vec<Message> = saved["messages"].as_array().into_iter().flatten().filter_map(Message::from_json).collect();
        if messages.is_empty() {
            return false;
        }
        let mut sessions = saved["sessions"].clone();
        if !sessions.is_object() {
            sessions = json!({});
        }
        // Claude Code keeps its own sessions and may have dropped this one, so it also
        // gets the conversation in words to start a fresh session from.
        if !sessions["claude_code"].is_object() {
            sessions["claude_code"] = json!({});
        }
        sessions["claude_code"]["recap"] = recap(&messages).into();
        if let Some(cost) = saved["cost_usd"].as_f64().filter(|c| c.is_finite() && *c >= 0.0) {
            (self.chat_cost, self.cost_known) = (cost, true);
        }
        let count = messages.iter().filter(|m| matches!(m, Message::User(..) | Message::Assistant { .. })).count();
        self.messages = messages;
        self.messages.push(Message::Notice(format!("Picked up this project's chat ({count} messages). New chat starts over.")));
        self.sessions = sessions.clone();
        self.restore = Some(sessions);
        true
    }

    /// Save the chat with the project. A failure is shown once, not on every reply.
    fn save(&mut self) {
        let kept = self.messages.len().saturating_sub(MAX_SAVED_MESSAGES);
        let messages: Vec<Value> = self.messages[kept..].iter().filter_map(Message::to_json).collect();
        let cost = self.cost_known.then_some(self.chat_cost);
        if let Err(e) = crate::chat_store::save(&self.project_dir, json!(messages), &self.sessions, cost) {
            let note = format!("Couldn't save this chat with the project: {e}");
            if !self.messages.iter().any(|m| matches!(m, Message::Error(text) if *text == note)) {
                self.messages.push(Message::Error(note));
            }
        }
    }

    /// Whether the chosen provider can take a message right now.
    fn ready(&self) -> bool {
        match self.settings.provider {
            Provider::Anthropic => !self.api_key.is_empty(),
            Provider::ClaudeCode => matches!(self.claude_code, Some(Some(_))),
            // A local server needs no key, so the address and model are enough.
            Provider::OpenAi => {
                intercraft_llm::completions_url(&self.settings.openai_base_url).is_ok()
                    && !self.settings.openai_model.trim().is_empty()
            }
        }
    }

    /// The model's instructions: the tool guide plus a line for the explanation level.
    pub(crate) fn system_prompt(&self) -> String {
        format!("{}\n\nExplanation level:\n- {}", intercraft_tools::GUIDE, self.settings.explain.model_note())
    }

    /// Change the explanation level. Takes effect from the next message.
    pub fn set_explain(&mut self, explain: Explain) {
        if self.settings.explain == explain {
            return;
        }
        self.settings.explain = explain;
        if self.worker.is_some() {
            let config = self.config();
            let _ = self.worker().send(Command::Configure(config));
        }
    }

    pub fn explain(&self) -> Explain {
        self.settings.explain
    }

    fn config(&self) -> Config {
        // The Claude Code session starts its own InterCraft MCP server, pinned to this project.
        let (mcp_command, mut mcp_args) = mcp_server();
        mcp_args.extend([
            self.project_dir.to_string_lossy().into_owned(),
            // Adds ask_user, which only this chat panel can show.
            "--chat-panel".to_owned(),
        ]);
        Config {
            provider: self.settings.provider,
            anthropic: AnthropicSettings {
                api_key: self.api_key.clone(),
                model: self.settings.model.clone(),
                effort: self.settings.effort.clone(),
                system: self.system_prompt(),
            },
            claude_code: ClaudeCodeSettings {
                project_dir: self.project_dir.clone(),
                mcp_command,
                mcp_args,
                model: self.settings.claude_code_model.clone(),
                extra_prompt: format!("{CLAUDE_CODE_PROMPT}\n{}", self.settings.explain.model_note()),
            },
            openai: OpenAiSettings {
                base_url: self.settings.openai_base_url.clone(),
                // Looked up for this exact address every time, so a key can never go
                // to a server other than the one it was saved for.
                api_key: match self.settings.provider {
                    Provider::OpenAi => settings::load_server_key(&self.settings.openai_base_url),
                    _ => String::new(),
                },
                model: self.settings.openai_model.trim().to_owned(),
                system: self.system_prompt(),
                vision: self.settings.openai_vision,
                price_input: self.settings.openai_price_input,
                price_output: self.settings.openai_price_output,
            },
        }
    }

    fn worker(&mut self) -> &Sender<Command> {
        if self.worker.is_none() {
            let (cmd_tx, cmd_rx) = channel();
            let (reply_tx, reply_rx) = channel();
            let ctx = self.ctx.clone();
            let cancel = self.cancel.clone();
            let config = self.config();
            let dir = self.project_dir.clone();
            std::thread::spawn(move || run_worker(dir, config, cmd_rx, reply_tx, cancel, ctx));
            if let Some(saved) = self.restore.take() {
                let _ = cmd_tx.send(Command::Restore(saved));
            }
            self.worker = Some((cmd_tx, reply_rx));
        }
        &self.worker.as_ref().expect("worker was just started").0
    }

    fn push_settings(&mut self) {
        let mine = self.settings.clone();
        let saved = Settings::update(|s| {
            s.provider = mine.provider;
            s.model = mine.model.clone();
            s.effort = mine.effort.clone();
            s.claude_code_model = mine.claude_code_model.clone();
            s.openai_base_url = mine.openai_base_url.clone();
            s.openai_model = mine.openai_model.clone();
            s.openai_vision = mine.openai_vision;
            s.openai_price_input = mine.openai_price_input;
            s.openai_price_output = mine.openai_price_output;
        });
        if let Err(e) = saved {
            self.settings_error = Some(format!("Couldn't save settings: {e:#}"));
        }
        if self.worker.is_some() {
            let config = self.config();
            let _ = self.worker().send(Command::Configure(config));
        }
    }

    /// Start fresh on another project: stop any reply, forget the conversation, and
    /// point the tools at the new folder.
    pub fn set_project(&mut self, dir: PathBuf, name: &str) {
        self.cancel.store(true, Ordering::Relaxed);
        // The old worker thread ends once its reply stops and its channel closes.
        self.worker = None;
        self.cancel = Arc::new(AtomicBool::new(false));
        self.busy = false;
        self.project_dir = dir;
        self.messages.clear();
        self.usage = Usage::default();
        (self.reply_cost, self.chat_cost, self.cost_known) = (0.0, 0.0, false);
        self.caption = Default::default();
        (self.sessions, self.restore) = (Value::Null, None);
        (self.last_sent, self.failed) = (None, false);
        let loaded = self.load_saved();
        if !loaded {
            self.messages.push(Message::Notice(format!("Opened {name}. This is a new conversation.")));
        }
        self.can_undo_clear = !loaded && crate::chat_store::has_previous(&self.project_dir);
    }

    /// Start over. The saved chat is set aside, not deleted, so it can be brought back.
    fn new_chat(&mut self) {
        (self.last_sent, self.failed) = (None, false);
        self.messages.clear();
        self.references.clear();
        self.usage = Usage::default();
        (self.reply_cost, self.chat_cost, self.cost_known) = (0.0, 0.0, false);
        (self.sessions, self.restore) = (Value::Null, None);
        self.can_undo_clear = crate::chat_store::set_aside(&self.project_dir) || self.can_undo_clear;
        if self.worker.is_some() {
            let _ = self.worker().send(Command::Reset);
        }
    }

    /// Undo New chat: the messages, what they cost, and the model's own memory of them.
    fn bring_back_chat(&mut self) {
        self.can_undo_clear = false;
        if !crate::chat_store::bring_back(&self.project_dir) {
            return;
        }
        self.messages.clear();
        if self.load_saved() {
            // A worker already running needs the old conversation now; a new one gets it
            // when it starts.
            if let (Some((commands, _)), Some(saved)) = (&self.worker, self.restore.as_ref()) {
                let _ = commands.send(Command::Restore(saved.clone()));
                self.restore = None;
            }
        }
    }

    /// As if the user had typed `text` and a reply had ended with these provider states.
    #[cfg(test)]
    pub fn finish_turn(&mut self, text: &str, sessions: Value) {
        let at = self.messages.iter().rposition(|m| matches!(m, Message::Assistant { .. })).unwrap_or(self.messages.len());
        self.messages.insert(at, Message::User(text.to_owned(), false));
        self.sessions = sessions;
        self.save();
    }

    /// A question and its reply, as if a turn had happened, without saving.
    #[cfg(test)]
    pub fn add_turn_for_test(&mut self, question: &str, reply: &str) {
        self.messages.push(Message::User(question.to_owned(), false));
        self.messages.push(Message::Assistant { model: "test-model".into(), items: vec![Item::Text(reply.to_owned())] });
    }

    /// Two replies with one of everything a reply can hold, for checking the layout.
    #[cfg(test)]
    pub fn add_everything_for_test(&mut self) {
        let call = |id: &str, name: &str, input: Value, result: Option<(bool, Value)>| {
            Item::Tool(ToolCall {
                id: id.into(),
                name: name.into(),
                input,
                result,
                answer: None,
                other: String::new(),
                picks: Vec::new(),
            })
        };
        let markdown = "## Plan

| Part | Size |
|---|---|
| Base | 60 x 40 |
| Lid | 60 x 40 |

```python
part = Box(60, 40, 5)
```

- one
- two";
        for round in 0..2 {
            self.messages.push(Message::User(format!("round {round}"), round == 1));
            let question = json!({ "question": "Which size?", "options": [{ "label": "M3", "description": "small" }, { "label": "M4", "description": "" }] });
            let many = json!({ "question": "Which parts?", "multi_select": true, "options": [{ "label": "Base" }, { "label": "Lid" }] });
            self.messages.push(Message::Assistant {
                model: "test-model".into(),
                items: vec![
                    Item::Text(markdown.into()),
                    Item::Note("thinking about it".into()),
                    call(&format!("a{round}"), "get_project", json!({}), Some((true, json!({ "ok": true })))),
                    call(&format!("b{round}"), "get_project", json!({}), Some((false, json!("no such part")))),
                    call(&format!("c{round}"), "add_feature", json!({ "part": "Base", "label": "Hole" }), None),
                    call(&format!("d{round}"), "ask_user", question, None),
                    call(&format!("e{round}"), "ask_user", many, None),
                    Item::Text(markdown.into()),
                ],
            });
        }
        self.messages.push(Message::Error("Something went wrong".into()));
        self.messages.push(Message::Notice("A notice".into()));
    }

    /// The conversation as plain lines, and what the worker will be given to restore.
    #[cfg(test)]
    pub fn transcript(&self) -> (Vec<String>, Option<&Value>) {
        let lines = self
            .messages
            .iter()
            .map(|m| match m {
                Message::User(text, _) => format!("user: {text}"),
                Message::Assistant { items, .. } => {
                    let parts: Vec<String> = items
                        .iter()
                        .map(|i| match i {
                            Item::Text(t) => t.clone(),
                            Item::Note(t) => format!("({t})"),
                            Item::Tool(c) => format!("[{} {}]", c.name, c.result.as_ref().is_some_and(|r| r.0)),
                        })
                        .collect();
                    format!("assistant: {}", parts.join(" "))
                }
                Message::Notice(text) => format!("notice: {text}"),
                Message::Error(text) => format!("error: {text}"),
            })
            .collect();
        (lines, self.restore.as_ref())
    }

    #[cfg(test)]
    pub fn use_server(&mut self, base_url: &str, model: &str) {
        self.settings.provider = Provider::OpenAi;
        self.settings.openai_base_url = base_url.to_owned();
        self.settings.openai_model = model.to_owned();
    }

    /// Hold a sketch to go with the next message. It replaces one already waiting.
    pub fn attach_sketch(&mut self, png_base64: String, summary: String) {
        self.sketch = Some((png_base64, summary));
    }

    /// The sketch waiting to be sent, as (base64 PNG, summary).
    #[cfg(test)]
    pub fn attached_sketch(&self) -> Option<&(String, String)> {
        self.sketch.as_ref()
    }

    /// A reply is being written, so nothing new can be sent or attached yet.
    /// The cost line under the chat, with its hover text. None when there's nothing to say.
    pub fn cost_line(&self) -> Option<(String, &'static str)> {
        let local = self.settings.provider == Provider::OpenAi
            && intercraft_llm::completions_url(&self.settings.openai_base_url).is_ok_and(|url| url.starts_with("http://"));
        if local && !self.cost_known {
            return Some(("Free: the model runs on this computer".to_owned(), "Local models cost nothing per message."));
        }
        if !self.cost_known {
            let hint = match self.settings.provider {
                Provider::OpenAi => Some(("Enter the server's prices in Settings to see costs".to_owned(), "Prices are per million tokens, from the provider's pricing page.")),
                _ => None,
            };
            return hint;
        }
        let text = format!("Reply ~{} · chat ~{}", money(self.reply_cost), money(self.chat_cost));
        Some(match self.settings.provider {
            Provider::ClaudeCode => (
                format!("{text} (subscription)"),
                "Claude Code's own estimate. On a Claude plan this counts toward your usage limits rather than being billed per message.",
            ),
            Provider::Anthropic => (text, "Worked out from Anthropic's list prices. Your Anthropic bill is the real figure."),
            Provider::OpenAi => (text, "Worked out from the prices entered in Settings. The provider's bill is the real figure."),
        })
    }

    /// The caption for the 3D view, with its opacity.
    pub fn caption(&self) -> Option<(&str, f32)> {
        self.caption.shown()
    }

    #[cfg(test)]
    pub fn use_provider(&mut self, provider: Provider) {
        self.settings.provider = provider;
    }

    /// Tokens summed over the chat: input, cache read, cache write, output.
    #[cfg(test)]
    pub fn usage_total_for_test(&self) -> [u64; 4] {
        self.usage_total
    }

    /// The dollars the chat has cost so far, as the panel counts them.
    #[cfg(test)]
    pub fn chat_cost_for_test(&self) -> f64 {
        self.chat_cost
    }

    /// Every tool call of the chat in order: reply number, name, input, and the result if it finished.
    #[cfg(test)]
    pub fn tool_calls_for_test(&self) -> Vec<TestCall> {
        let mut out = Vec::new();
        let mut reply = 0;
        for message in &self.messages {
            if let Message::Assistant { items, .. } = message {
                reply += 1;
                for item in items {
                    if let Item::Tool(call) = item {
                        out.push((reply, call.name.clone(), call.input.clone(), call.result.clone()));
                    }
                }
            }
        }
        out
    }

    /// The model's own words, joined, for the report.
    #[cfg(test)]
    pub fn reply_text_for_test(&self) -> String {
        let mut out = String::new();
        for message in &self.messages {
            if let Message::Assistant { items, .. } = message {
                for item in items {
                    if let Item::Text(text) = item {
                        out.push_str(text);
                        out.push('\n');
                    }
                }
            }
        }
        out
    }

    /// The model names the replies came from, for the report.
    #[cfg(test)]
    pub fn models_for_test(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for message in &self.messages {
            if let Message::Assistant { model, .. } = message {
                if !model.is_empty() && !out.contains(model) {
                    out.push(model.clone());
                }
            }
        }
        out
    }

    /// Errors shown in the chat, for the report.
    #[cfg(test)]
    pub fn errors_for_test(&self) -> Vec<String> {
        self.messages
            .iter()
            .filter_map(|m| if let Message::Error(e) = m { Some(e.clone()) } else { None })
            .collect()
    }

    /// Answer every open question on the newest reply with its first option (or a
    /// plain sentence when it has none) and send the answers, as a person clicking
    /// would. Returns how many questions it answered.
    #[cfg(test)]
    pub fn answer_questions_for_test(&mut self) -> usize {
        if self.busy {
            return 0;
        }
        let Some(Message::Assistant { items, .. }) =
            self.messages.iter_mut().rev().find(|m| matches!(m, Message::Assistant { .. }))
        else {
            return 0;
        };
        let mut answered = 0;
        for item in items {
            if let Item::Tool(call) = item {
                if is_question(call) && call.answer.is_none() && call.result.is_some() {
                    let first = call.input["options"][0]["label"].as_str().unwrap_or("Whatever you think is best");
                    call.answer = Some(first.to_owned());
                    answered += 1;
                }
            }
        }
        if answered > 0 {
            if let Some(reply) = self.answers_ready() {
                self.send_text(reply, None);
            }
        }
        answered
    }

    /// Stop the running reply, as the Stop button does.
    #[cfg(test)]
    pub fn stop_for_test(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Feed an event to the panel as if a reply had produced it, for tests.
    #[cfg(test)]
    pub fn inject(&mut self, event: ChatEvent) {
        if !self.busy {
            self.busy_since = std::time::Instant::now();
        }
        self.busy = !matches!(event, ChatEvent::Done);
        self.apply_event(event);
    }

    /// The @ word being typed and its suggestions, if the list should show.
    fn mention_state(&self, ctx: &egui::Context, input_id: egui::Id) -> Option<(usize, usize, Vec<String>)> {
        let state = egui::TextEdit::load_state(ctx, input_id)?;
        let cursor: usize = state.cursor.char_range()?.primary.index.into();
        let (at, typed) = crate::mention::typing(&self.input, cursor)?;
        if self.mention_closed == Some(at) {
            return None;
        }
        let names: Vec<String> =
            crate::mention::suggest(&self.mentionables, &typed).iter().map(|m| m.name.clone()).collect();
        (!names.is_empty()).then_some((at, cursor, names))
    }

    /// Arrow keys, Tab, Enter and Escape while the list is open. Returns a name picked
    /// with the keyboard.
    fn mention_keys(&mut self, ui: &egui::Ui, input_id: egui::Id, focused: bool) -> Option<String> {
        let (at, _, names) = self.mention_state(ui.ctx(), input_id).filter(|_| focused)?;
        self.mention_pick = self.mention_pick.min(names.len() - 1);
        let key = |key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
        if key(egui::Key::ArrowDown) {
            self.mention_pick = (self.mention_pick + 1) % names.len();
        }
        if key(egui::Key::ArrowUp) {
            self.mention_pick = (self.mention_pick + names.len() - 1) % names.len();
        }
        if key(egui::Key::Escape) {
            self.mention_closed = Some(at);
            return None;
        }
        (key(egui::Key::Tab) || key(egui::Key::Enter)).then(|| names[self.mention_pick].clone())
    }

    /// The suggestion list above the input box. Returns a name that was clicked.
    fn mention_list(&mut self, ui: &egui::Ui, input_id: egui::Id, input: egui::Rect) -> Option<String> {
        let (_, _, names) = self.mention_state(ui.ctx(), input_id)?;
        let mut clicked = None;
        egui::Area::new(input_id.with("mentions"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(input.left_top())
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(input.width().min(320.0));
                    for (i, name) in names.iter().enumerate() {
                        let hint = self.mentionables.iter().find(|m| &m.name == name).map(|m| m.hint.clone());
                        ui.horizontal(|ui| {
                            if ui.selectable_label(i == self.mention_pick, name.as_str()).clicked() {
                                clicked = Some(name.clone());
                            }
                            ui.weak(hint.unwrap_or_default());
                        });
                    }
                });
            });
        clicked
    }

    /// Put the picked name in place of the @ word and keep typing after it.
    fn pick_mention(&mut self, ctx: &egui::Context, input_id: egui::Id, name: &str) {
        let Some((at, cursor, _)) = self.mention_state(ctx, input_id) else { return };
        let (text, after) = crate::mention::insert(&self.input, at, cursor, name);
        self.input = text;
        self.mention_pick = 0;
        if let Some(mut state) = egui::TextEdit::load_state(ctx, input_id) {
            let place = egui::text::CCursor::new(after);
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(place)));
            state.store(ctx, input_id);
        }
        ctx.memory_mut(|m| m.request_focus(input_id));
    }

    /// What the running reply is doing now, from its newest item.
    pub fn doing(&self) -> String {
        let last = match self.messages.last() {
            Some(Message::Assistant { items, .. }) => items.last(),
            _ => None,
        };
        match last {
            Some(Item::Tool(call)) if call.result.is_none() => format!("Running {}", call.name),
            Some(Item::Text(_)) => "Writing".to_owned(),
            _ => "Thinking".to_owned(),
        }
    }

    /// Whether a question can be sent right now: a provider is set up and no reply is running.
    pub fn can_ask(&self) -> bool {
        self.ready() && !self.busy
    }

    /// Send a question on the user's behalf, as if they had typed it. Returns false
    /// when it can't be sent yet.
    pub fn ask(&mut self, text: &str) -> bool {
        if !self.can_ask() {
            return false;
        }
        self.send_text(text.to_owned(), None);
        true
    }

    /// The newest message the user sent, for tests.
    #[cfg(test)]
    pub fn last_question(&self) -> Option<&str> {
        self.messages.iter().rev().find_map(|m| if let Message::User(text, _) = m { Some(text.as_str()) } else { None })
    }

    pub fn busy(&self) -> bool {
        self.busy
    }

    /// One line describing the chat setup, for the panel header.
    pub fn summary(&self) -> String {
        match self.settings.provider {
            Provider::Anthropic => {
                let model = ANTHROPIC_MODELS
                    .iter()
                    .find(|(id, _)| *id == self.settings.model)
                    .map_or(self.settings.model.as_str(), |(_, name)| name);
                if self.settings.explain == Explain::Beginner {
                    model.to_owned()
                } else {
                    format!("{model} · effort {}", self.settings.effort)
                }
            }
            Provider::ClaudeCode => match self.settings.claude_code_model.as_str() {
                "" => "Claude Code · default model".to_owned(),
                alias => format!("Claude Code · {}", claude_code_model_name(alias)),
            },
            Provider::OpenAi => {
                let url = &self.settings.openai_base_url;
                let server = OPENAI_PRESETS.iter().find(|(_, preset)| preset == url).map_or(url.as_str(), |(name, _)| name);
                match self.settings.openai_model.trim() {
                    "" => format!("{server} · no model chosen"),
                    model => format!("{model} · {server}"),
                }
            }
        }
    }

    /// `context` is a short note about what the user is looking at, sent with their message.
    fn send(&mut self, context: Option<String>) {
        let text = self.input.trim().to_owned();
        if (text.is_empty() && self.sketch.is_none()) || self.busy || !self.ready() {
            return;
        }
        self.input.clear();
        // What the user mentioned goes along, so the model needn't look it up.
        let known: Vec<_> = self.mentionables.iter().chain(&self.references).cloned().collect();
        let context = match (context, crate::mention::note(&text, &known)) {
            (Some(c), Some(n)) => Some(format!("{c}. {n}")),
            (c, n) => c.or(n),
        };
        self.send_text(text, context);
    }

    #[cfg(test)]
    pub fn input_text(&self) -> &str {
        &self.input
    }

    /// What would go to the model about the mentions in the current input.
    #[cfg(test)]
    pub fn mention_note(&self) -> Option<String> {
        let known: Vec<_> = self.mentionables.iter().chain(&self.references).cloned().collect();
        crate::mention::note(&self.input, &known)
    }

    /// Put the cursor in the message box.
    pub fn focus_input(&mut self) {
        self.focus_end = true;
    }

    /// Whether the input has an @ in it, so the app should supply what can be mentioned.
    pub fn wants_mentions(&self) -> bool {
        self.input.contains('@')
    }

    pub fn set_mentionables(&mut self, items: Vec<crate::mention::Mentionable>) {
        self.mentionables = items;
    }

    /// Put a reference to what the user Alt-clicked into the message being written.
    pub fn add_reference(&mut self, item: crate::mention::Mentionable) {
        let token = crate::mention::token(&item.name);
        if !self.input.is_empty() && !self.input.ends_with(char::is_whitespace) {
            self.input.push(' ');
        }
        self.input.push_str(&token);
        self.input.push(' ');
        self.references.retain(|r| r.name != item.name);
        self.references.push(item);
        // Keep typing after it, next time the box is drawn.
        self.focus_end = true;
    }

    fn send_text(&mut self, text: String, context: Option<String>) {
        if self.busy || !self.ready() {
            return;
        }
        let sketch = self.sketch.take();
        self.messages.push(Message::User(text.clone(), sketch.is_some()));
        let mut full = text;
        let mut images = Vec::new();
        if let Some((png, summary)) = sketch {
            // The summary goes along in words, so the labels and numbers survive even
            // if the model reads the picture badly or can't read pictures at all.
            let said = if full.is_empty() { "See my sketch.".to_owned() } else { full };
            full = format!("{said}\n\n[Attached sketch]\n{summary}");
            images.push(png);
        }
        if let Some(context) = context {
            full = format!("{full}\n\n[{context}]");
        }
        self.cancel.store(false, Ordering::Relaxed);
        self.busy = true;
        self.can_undo_clear = false;
        self.busy_since = std::time::Instant::now();
        self.reply_cost = 0.0;
        self.failed = false;
        self.last_sent = Some((full.clone(), images.clone()));
        let _ = self.worker().send(Command::Send { text: full, images, again: false });
    }

    /// Whether the newest reply failed and can be asked for again.
    fn can_retry(&self) -> bool {
        self.failed && !self.busy && self.ready() && self.last_sent.is_some()
    }

    /// Ask for the reply that failed, without adding the message a second time.
    fn try_again(&mut self) {
        let Some((text, images)) = self.last_sent.clone() else { return };
        self.cancel.store(false, Ordering::Relaxed);
        self.busy = true;
        self.failed = false;
        self.busy_since = std::time::Instant::now();
        self.reply_cost = 0.0;
        let _ = self.worker().send(Command::Send { text, images, again: true });
    }

    /// Drain replies from the worker. Returns the part the model last touched, so the
    /// viewer can follow it.
    pub fn poll(&mut self) -> Option<String> {
        let mut focus = None;
        let Some((_, rx)) = &self.worker else { return None };
        let replies: Vec<Reply> = rx.try_iter().collect();
        for reply in replies {
            match reply {
                Reply::Event(event) => {
                    if let Some(part) = self.apply_event(event) {
                        focus = Some(part);
                    }
                }
                Reply::Failed(error) => {
                    self.messages.push(Message::Error(error));
                    self.failed = true;
                    self.busy = false;
                    self.caption.finish();
                }
                Reply::Stopped => {
                    self.messages.push(Message::Notice("Stopped.".into()));
                    self.busy = false;
                    self.caption.finish();
                }
                Reply::State(sessions) => {
                    self.sessions = sessions;
                    self.save();
                }
            }
        }
        focus
    }

    fn apply_event(&mut self, event: ChatEvent) -> Option<String> {
        if let ChatEvent::ReplyStarted { model } = &event {
            match self.messages.last_mut() {
                Some(Message::Assistant { model: current, .. }) => {
                    if current.is_empty() {
                        *current = model.clone();
                    }
                }
                _ => self.messages.push(Message::Assistant { model: model.clone(), items: Vec::new() }),
            }
            return None;
        }
        if let ChatEvent::Done = event {
            self.busy = false;
            self.caption.finish();
            return None;
        }
        if let ChatEvent::Usage(usage) = event {
            #[cfg(test)]
            {
                self.usage_total[0] += usage.input_tokens;
                self.usage_total[1] += usage.cache_read_tokens;
                self.usage_total[2] += usage.cache_write_tokens;
                self.usage_total[3] += usage.output_tokens;
            }
            self.usage = usage;
            return None;
        }
        if let ChatEvent::Cost(usd) = event {
            self.reply_cost += usd;
            self.chat_cost += usd;
            self.cost_known = true;
            return None;
        }
        if let ChatEvent::Notice(text) = event {
            self.messages.push(Message::Notice(text));
            return None;
        }

        // Everything else belongs to the current assistant reply.
        if !matches!(self.messages.last(), Some(Message::Assistant { .. })) {
            self.messages.push(Message::Assistant { model: String::new(), items: Vec::new() });
        }
        let Some(Message::Assistant { items, .. }) = self.messages.last_mut() else { return None };
        match event {
            ChatEvent::TextDelta(text) => match items.last_mut() {
                Some(Item::Text(current)) => current.push_str(&text),
                _ => items.push(Item::Text(text)),
            },
            ChatEvent::NoteDelta(text) => match items.last_mut() {
                Some(Item::Note(current)) => current.push_str(&text),
                _ => items.push(Item::Note(text)),
            },
            ChatEvent::ToolStarted { id, name, input } => {
                if let Some(text) = crate::caption::caption(&name, &input, self.settings.explain) {
                    self.caption.set(text);
                }
                items.push(Item::Tool(ToolCall {
                    id,
                    name,
                    input,
                    result: None,
                    answer: None,
                    other: String::new(),
                    picks: Vec::new(),
                }));
            }
            ChatEvent::ToolFinished { id, ok, output } => {
                for item in items.iter_mut().rev() {
                    if let Item::Tool(call) = item {
                        if call.id == id {
                            let part = call.input["part"].as_str().map(str::to_owned);
                            call.result = Some((ok, output));
                            return part;
                        }
                    }
                }
            }
            _ => {}
        }
        None
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, context: Option<String>) {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Settings").clicked() {
                    self.wants_settings = true;
                }
                // Up here, away from Send, since it clears the whole conversation.
                let new = ui.add_enabled(!self.busy, egui::Button::new("New chat").small());
                if new.on_disabled_hover_text("Wait for the reply to finish, or press Stop").clicked() {
                    self.new_chat();
                }
                // The model's name takes what is left, cut short in a narrow panel.
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(self.summary()).strong()).truncate());
                });
            });
        });
        if self.can_undo_clear && !self.busy {
            ui.horizontal_wrapped(|ui| {
                ui.weak("Your last chat was cleared.");
                if ui.button("Bring it back").clicked() {
                    self.bring_back_chat();
                }
            });
        }
        ui.separator();

        // Input sits at the bottom, the transcript fills the rest.
        egui::Panel::bottom("chat_input").show(ui, |ui| {
            ui.add_space(4.0);
            // Take Enter before the text box sees it, but only while the box has focus.
            let input_id = ui.make_persistent_id("chat_input_box");
            if std::mem::take(&mut self.focus_end) {
                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), input_id) {
                    let end = egui::text::CCursor::new(self.input.chars().count());
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                    state.store(ui.ctx(), input_id);
                }
                ui.memory_mut(|m| m.request_focus(input_id));
            }
            let focused = ui.memory(|m| m.has_focus(input_id));
            // An @ being typed opens a list of parts; its keys come before the text box's.
            let picked = self.mention_keys(ui, input_id, focused);
            let enter = focused
                && ui.input_mut(|i| !i.modifiers.shift && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            // A label that stays when the hint goes, once something is typed.
            ui.weak("Message. Enter sends, Shift+Enter for a new line, @ names a part.");
            let input = ui.add(
                egui::TextEdit::multiline(&mut self.input)
                    .id(input_id)
                    .hint_text("Describe a part or a change")
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter)),
            );
            // Named for screen readers and the UI tests.
            input.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "Chat message"));
            let clicked = self.mention_list(ui, input_id, input.rect);
            if let Some(name) = picked.or(clicked) {
                self.pick_mention(ui.ctx(), input_id, &name);
            }
            ui.horizontal(|ui| {
                if self.busy {
                    ui.spinner();
                    if ui.button("Stop").clicked() {
                        self.cancel.store(true, Ordering::Relaxed);
                    }
                    ui.weak(format!("{}… {} s", self.doing(), self.busy_since.elapsed().as_secs()));
                } else {
                    let can_send = (!self.input.trim().is_empty() || self.sketch.is_some()) && self.ready();
                    if ui.add_enabled(can_send, egui::Button::new("Send")).clicked() || (enter && can_send) {
                        self.send(context.clone());
                    }
                }
                // On the same line as the buttons, so attaching never pushes them out of view.
                if self.sketch.is_some() {
                    ui.separator();
                    ui.label("Sketch attached").on_hover_text("It goes with your next message, as a picture and a written summary");
                    if ui.small_button("Remove").clicked() {
                        self.sketch = None;
                    }
                }
            });
            if self.usage.input_tokens + self.usage.cache_read_tokens > 0 {
                ui.weak(format!(
                    "Last request: {}k tokens, {}k from cache",
                    (self.usage.input_tokens + self.usage.cache_read_tokens + self.usage.cache_write_tokens) / 1000,
                    self.usage.cache_read_tokens / 1000
                ))
                .on_hover_text("Size of the last request and how much of it came from the prompt cache.");
            }
            if let Some((text, hint)) = self.cost_line() {
                ui.weak(text).on_hover_text(hint);
            }
            ui.add_space(4.0);
        });

        let mut answered = false;
        // A suggested next step the user clicked.
        let mut next = None;
        let mut again = false;
        let mut open_settings = false;
        let explain = self.settings.explain;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if self.messages.is_empty() {
                    if self.settings.provider == Provider::Anthropic && !self.ready() {
                        open_settings |= subscription_help(ui);
                    } else if self.settings.provider == Provider::OpenAi && !self.ready() {
                        ui.weak("Open Settings and set the server address and a model. Local servers (Ollama, LM Studio) need no API key.");
                    } else {
                        ui.weak("Ask for a part, for example: \"Make a 60 x 40 x 5 mm plate with four M4 holes 6 mm in from the corners.\"");
                    }
                }
                // Questions can only be answered on the newest reply, once it has finished.
                let newest = self.messages.iter().rposition(|m| matches!(m, Message::Assistant { .. }));
                let open = newest.filter(|&i| {
                    !self.busy && !self.messages[i + 1..].iter().any(|m| matches!(m, Message::User(..)))
                });
                for (i, message) in self.messages.iter_mut().enumerate() {
                    // Each message gets its own id scope: Markdown tables are grids with a
                    // fixed id, and two in one scope clash (egui draws red boxes over them).
                    ui.push_id(i, |ui| {
                        answered |= message_ui(ui, message, &mut self.markdown, open == Some(i), explain, &mut next);
                    });
                    ui.add_space(6.0);
                }
                if self.can_retry() && ui.button("Try again").on_hover_text("Ask the model for that reply again").clicked() {
                    again = true;
                }
            });

        // Once every question in the reply has an answer, send them together.
        if answered {
            if let Some(reply) = self.answers_ready() {
                self.send_text(reply, context);
            }
        } else if let Some(step) = next {
            self.send_text(step, context);
        }
        if again {
            self.try_again();
        }
        if open_settings {
            self.wants_settings = true;
        }
    }

    /// The answers to the newest reply's questions, if all of them are answered.
    fn answers_ready(&self) -> Option<String> {
        let Some(Message::Assistant { items, .. }) =
            self.messages.iter().rev().find(|m| matches!(m, Message::Assistant { .. }))
        else {
            return None;
        };
        let questions: Vec<&ToolCall> = items
            .iter()
            .filter_map(|item| match item {
                Item::Tool(call) if is_question(call) => Some(call),
                _ => None,
            })
            .collect();
        if questions.is_empty() || questions.iter().any(|q| q.answer.is_none()) {
            return None;
        }
        let lines: Vec<String> = questions
            .iter()
            .map(|q| {
                let question = q.input["question"].as_str().unwrap_or_default();
                format!("{question} {}", q.answer.as_deref().unwrap_or_default())
            })
            .collect();
        Some(lines.join("\n"))
    }

    /// The chat part of the Settings window.
    pub fn settings_contents(&mut self, ui: &mut egui::Ui) {
        let model_name = ANTHROPIC_MODELS
            .iter()
            .find(|(id, _)| *id == self.settings.model)
            .map_or(self.settings.model.clone(), |(_, name)| (*name).to_owned());
        {
            {
                let mut changed = false;
                egui::Grid::new("chat_settings_grid").num_columns(2).show(ui, |ui| {
                    ui.label("Use");
                    let before = self.settings.provider;
                    egui::ComboBox::from_id_salt("provider")
                        .selected_text(provider_name(self.settings.provider))
                        .show_ui(ui, |ui| {
                            for provider in [Provider::Anthropic, Provider::ClaudeCode, Provider::OpenAi] {
                                ui.selectable_value(&mut self.settings.provider, provider, provider_name(provider));
                            }
                        });
                    ui.end_row();
                    if self.settings.provider != before {
                        changed = true;
                        if self.settings.provider == Provider::ClaudeCode {
                            self.claude_code = Some(claude_code_version());
                        }
                        if self.settings.provider == Provider::OpenAi {
                            self.server_key = settings::load_server_key(&self.settings.openai_base_url);
                        }
                        self.messages.push(Message::Notice(format!(
                            "Now using {}. It starts its own conversation and doesn't see the messages above.",
                            provider_name(self.settings.provider)
                        )));
                    }

                    if self.settings.provider == Provider::ClaudeCode {
                        ui.label("Model");
                        egui::ComboBox::from_id_salt("cc_model")
                            .selected_text(claude_code_model_name(&self.settings.claude_code_model))
                            .show_ui(ui, |ui| {
                                for (alias, name) in CLAUDE_CODE_MODELS {
                                    changed |= ui
                                        .selectable_value(&mut self.settings.claude_code_model, (*alias).to_owned(), *name)
                                        .changed();
                                }
                            });
                        ui.end_row();

                        ui.label("Status");
                        ui.vertical(|ui| {
                            match &self.claude_code {
                                Some(Some(version)) => {
                                    ui.weak(format!("Found {version}. Uses your own Claude sign-in."));
                                }
                                _ => {
                                    ui.colored_label(
                                        ui.visuals().error_fg_color,
                                        "Claude Code wasn't found. Install it, run claude once in a terminal to sign in, then check again.",
                                    );
                                    if ui.button("Check again").clicked() {
                                        self.claude_code = Some(claude_code_version());
                                    }
                                }
                            }
                        });
                        ui.end_row();
                        return;
                    }

                    if self.settings.provider == Provider::OpenAi {
                        changed |= self.server_settings(ui);
                        return;
                    }

                    ui.label("Model");
                    egui::ComboBox::from_id_salt("model").selected_text(model_name.as_str()).show_ui(ui, |ui| {
                        for (id, name) in ANTHROPIC_MODELS {
                            changed |= ui.selectable_value(&mut self.settings.model, (*id).to_owned(), *name).changed();
                        }
                    });
                    ui.end_row();

                    ui.label("Effort");
                    egui::ComboBox::from_id_salt("effort").selected_text(&self.settings.effort).show_ui(ui, |ui| {
                        for effort in EFFORTS {
                            changed |= ui.selectable_value(&mut self.settings.effort, (*effort).to_owned(), *effort).changed();
                        }
                    })
                    .response
                    .on_hover_text("Higher effort thinks longer and costs more. High suits most modelling.");
                    ui.end_row();

                    ui.label("API key");
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.key_input)
                                    .password(true)
                                    .hint_text("sk-ant-...")
                                    .desired_width((ui.available_width() - 70.0).max(60.0)),
                            );
                            if ui.add_enabled(!self.key_input.trim().is_empty(), egui::Button::new("Save")).clicked() {
                                match settings::save_api_key(&self.key_input) {
                                    Ok(()) => {
                                        self.key_input.clear();
                                        self.settings_error = None;
                                        changed = true;
                                    }
                                    Err(e) => self.settings_error = Some(format!("Couldn't save the key: {e:#}")),
                                }
                            }
                            if self.key_source == KeySource::Keyring && ui.button("Remove").clicked() {
                                if let Err(e) = settings::clear_api_key() {
                                    self.settings_error = Some(format!("Couldn't remove the key: {e:#}"));
                                }
                                changed = true;
                            }
                        });
                        ui.weak(match self.key_source {
                            KeySource::Keyring => "Saved in the system credential store.",
                            KeySource::Environment => "Read from ANTHROPIC_API_KEY.",
                            KeySource::Missing => "Not set. Get one at console.anthropic.com.",
                        });
                    });
                    ui.end_row();
                });
                if let Some(error) = &self.settings_error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                if changed {
                    (self.api_key, self.key_source) = settings::load_api_key();
                    self.push_settings();
                }
            }
        }
    }
}

impl ChatPanel {
    /// Settings rows for an OpenAI-compatible server. Returns true when something changed.
    fn server_settings(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        let mut new_server = false;

        ui.label("Server");
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                let field = egui::TextEdit::singleline(&mut self.settings.openai_base_url)
                    .hint_text("https://api.openai.com/v1")
                    .desired_width((ui.available_width() - 70.0).max(60.0));
                // Saved when the box is left, not on every key press.
                new_server |= ui.add(field).lost_focus();
                egui::ComboBox::from_id_salt("server_presets").selected_text("Pick").width(50.0).show_ui(ui, |ui| {
                    for (name, url) in OPENAI_PRESETS {
                        if ui.selectable_label(self.settings.openai_base_url == *url, *name).clicked() {
                            self.settings.openai_base_url = (*url).to_owned();
                            new_server = true;
                        }
                    }
                });
            });
            if let Err(e) = intercraft_llm::completions_url(&self.settings.openai_base_url) {
                ui.colored_label(ui.visuals().error_fg_color, capitalise(&format!("{e:#}")));
            }
        });
        ui.end_row();

        ui.label("Model");
        let model = egui::TextEdit::singleline(&mut self.settings.openai_model).hint_text("The model's id on that server, e.g. gpt-5 or qwen3:14b");
        changed |= ui.add(model).lost_focus();
        ui.end_row();

        ui.label("Prices");
        ui.horizontal(|ui| {
            fn price(value: &mut f64) -> egui::DragValue<'_> {
                egui::DragValue::new(value).speed(0.05).range(0.0..=1000.0).prefix("$").max_decimals(3)
            }
            ui.label("in");
            changed |= ui.add(price(&mut self.settings.openai_price_input)).changed();
            ui.label("out");
            changed |= ui.add(price(&mut self.settings.openai_price_output)).changed();
            ui.weak("per million tokens");
        })
        .response
        .on_hover_text("From the provider's pricing page. Leave at $0 to show tokens only.");
        ui.end_row();

        ui.label("Images");
        changed |= ui
            .checkbox(&mut self.settings.openai_vision, "This model can read images")
            .on_hover_text("Lets the model look at the part with view_model. Leave it off for text-only models.")
            .changed();
        ui.end_row();

        ui.label("API key");
        ui.vertical(|ui| {
            ui.weak(if self.server_key.is_empty() {
                "None saved for this server. Local servers don't need one."
            } else {
                "Saved for this server in the system credential store."
            });
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.key_input)
                        .password(true)
                        .hint_text("sk-...")
                        .desired_width((ui.available_width() - 70.0).max(60.0)),
                );
                let url = self.settings.openai_base_url.clone();
                if ui.add_enabled(!self.key_input.trim().is_empty(), egui::Button::new("Save")).clicked() {
                    match settings::save_server_key(&url, &self.key_input) {
                        Ok(()) => {
                            self.key_input.clear();
                            self.settings_error = None;
                            new_server = true;
                        }
                        Err(e) => self.settings_error = Some(format!("Couldn't save the key: {e:#}")),
                    }
                }
                if !self.server_key.is_empty() && ui.button("Remove").clicked() {
                    if let Err(e) = settings::clear_server_key(&url) {
                        self.settings_error = Some(format!("Couldn't remove the key: {e:#}"));
                    }
                    new_server = true;
                }
            });
        });
        ui.end_row();

        if new_server {
            // Each server has its own key, so a key is never sent to a server it wasn't saved for.
            self.server_key = settings::load_server_key(&self.settings.openai_base_url);
        }
        changed | new_server
    }
}

/// "$0.035", "$1.20", "<$0.01".
fn money(usd: f64) -> String {
    match usd {
        u if u < 0.01 => "<$0.01".to_owned(),
        u if u < 1.0 => format!("${u:.3}"),
        u => format!("${u:.2}"),
    }
}

fn capitalise(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Anthropic => "Anthropic API key",
        Provider::ClaudeCode => "Claude Code (your subscription)",
        Provider::OpenAi => "OpenAI-compatible server",
    }
}

/// How to start the InterCraft tools server: the program shipped next to this one, or,
/// in a checkout, the launcher that builds and runs it. The folder to work in and
/// `--chat-panel` are added by the caller.
fn mcp_server() -> (String, Vec<String>) {
    let shipped = intercraft_geo::install_dir().map(|dir| dir.join(if cfg!(windows) { "intercraft-mcp.exe" } else { "intercraft-mcp" }));
    if let Some(exe) = shipped.filter(|exe| exe.exists()) {
        return (exe.to_string_lossy().into_owned(), Vec::new());
    }
    let launcher = std::path::absolute(concat!(env!("CARGO_MANIFEST_DIR"), "/../../dev/mcp_launcher.py")).unwrap_or_default();
    ("python".to_owned(), vec![launcher.to_string_lossy().into_owned()])
}

/// A command line for the terminal, with the paths in quotes.
fn quoted(program: &str, args: &[String]) -> String {
    let mut line = if program == "python" { program.to_owned() } else { format!("\"{program}\"") };
    for arg in args {
        line.push_str(&format!(" \"{arg}\""));
    }
    line
}

fn claude_code_model_name(alias: &str) -> &'static str {
    CLAUDE_CODE_MODELS
        .iter()
        .find(|(a, _)| *a == alias)
        .map_or("Your Claude Code default", |(_, name)| name)
}

/// Shown when there's no API key: subscription users can drive InterCraft from Claude Code.
fn subscription_help(ui: &mut egui::Ui) -> bool {
    let mut open_settings = false;
    // Registers the server for every folder.
    let (program, args) = mcp_server();
    let command = format!("claude mcp add --scope user intercraft -- {}", quoted(&program, &args));

    egui::Frame::new()
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(6.0)
        .inner_margin(10)
        .show(ui, |ui| {
            // Stay inside the panel and wrap, however narrow it is.
            ui.set_max_width(ui.available_width());
            ui.strong("Using a Claude Pro or Max subscription?");
            ui.label(concat!(
                "Open Settings and set \"Use\" to Claude Code. It runs your own Claude Code ",
                "in the background with your sign-in, and you chat here as normal."
            ));
            open_settings = ui.button("Open Settings").clicked();
            ui.add_space(4.0);
            ui.label("Then ask for a part, for example \"make a 60 x 40 x 5 mm plate with four M4 holes\".");
            ui.collapsing("Other ways to connect", |ui| {
                ui.label("From a Claude Code terminal: copy this command, run it once, then run claude in any folder and check /mcp shows intercraft.");
                if ui.button("Copy command").on_hover_text(&command).clicked() {
                    ui.ctx().copy_text(command.clone());
                }
                ui.weak(concat!(
                    "Other agent apps that support MCP (Codex CLI, Gemini CLI, Cursor) work the same way. ",
                    "Or add an API key in Settings to chat here."
                ));
            });
        });
    open_settings
}

/// Returns true when the user answered a question this frame.
fn message_ui(
    ui: &mut egui::Ui,
    message: &mut Message,
    markdown: &mut egui_commonmark::CommonMarkCache,
    open: bool,
    explain: Explain,
    next: &mut Option<String>,
) -> bool {
    let mut answered = false;
    match message {
        Message::User(text, sketch) => {
            egui::Frame::new()
                .fill(ui.visuals().selection.bg_fill.gamma_multiply(0.3))
                .corner_radius(6.0)
                .inner_margin(8)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if !text.is_empty() {
                        ui.label(text.as_str());
                    }
                    if *sketch {
                        ui.weak("Sent with a sketch");
                    }
                });
        }
        Message::Assistant { model, items } => {
            if !model.is_empty() {
                ui.weak(model.as_str());
            }
            let last_text = items.iter().rposition(|i| matches!(i, Item::Text(_)));
            for (j, item) in items.iter_mut().enumerate() {
                match item {
                    Item::Text(text) => {
                        let (body, steps) = next_steps(text);
                        ui.push_id(j, |ui| egui_commonmark::CommonMarkViewer::new().show(ui, markdown, body.trim()));
                        // The reply's suggested next steps, as buttons on the newest reply only.
                        if open && last_text == Some(j) && !steps.is_empty() {
                            ui.horizontal_wrapped(|ui| {
                                for step in steps {
                                    if ui.button(step).on_hover_text("Send this").clicked() {
                                        *next = Some(step.to_owned());
                                    }
                                }
                            });
                        }
                    }
                    Item::Note(text) => {
                        ui.label(egui::RichText::new(text.trim()).italics().weak());
                    }
                    Item::Tool(call) if is_question(call) => answered |= question_ui(ui, call, open),
                    Item::Tool(call) => tool_ui(ui, call, explain),
                }
            }
        }
        Message::Notice(text) => {
            ui.weak(text);
        }
        Message::Error(text) => {
            ui.colored_label(ui.visuals().error_fg_color, text.as_str());
        }
    }
    answered
}

/// A reply's closing "Next: a | b | c" line, split off: the text without it, and the
/// steps. Bold markers around "Next:" are allowed, since models add them.
fn next_steps(text: &str) -> (&str, Vec<&str>) {
    let trimmed = text.trim_end();
    let start = trimmed.rfind('\n').map_or(0, |i| i + 1);
    let last = trimmed[start..].trim().trim_start_matches('*');
    let Some(rest) = last.strip_prefix("Next:") else { return (text, Vec::new()) };
    let steps = rest
        .trim_start_matches('*')
        .split('|')
        .map(|s| s.trim().trim_matches('*').trim())
        .filter(|s| !s.is_empty())
        .take(3)
        .collect();
    (&trimmed[..start], steps)
}

/// An ask_user call that passed validation (a rejected one shows as a normal tool row).
fn is_question(call: &ToolCall) -> bool {
    call.name == "ask_user" && !matches!(call.result, Some((false, _)))
}

/// A question card. Returns true when the user answered it this frame.
fn question_ui(ui: &mut egui::Ui, call: &mut ToolCall, open: bool) -> bool {
    let question = call.input["question"].as_str().unwrap_or_default().to_owned();
    let options: Vec<(String, String)> = call.input["options"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|o| {
            (
                o["label"].as_str().unwrap_or_default().to_owned(),
                o["description"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let multi = call.input["multi_select"] == true;
    if call.picks.len() != options.len() {
        call.picks = vec![false; options.len()];
    }

    let mut answer = None;
    let accent = ui.visuals().selection.stroke.color;
    egui::Frame::new()
        .stroke(egui::Stroke::new(1.0, if open { accent } else { ui.visuals().widgets.noninteractive.bg_stroke.color }))
        .corner_radius(6.0)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong(&question);
            if let Some(given) = &call.answer {
                ui.weak(format!("You answered: {given}"));
                return;
            }
            ui.add_space(4.0);
            ui.add_enabled_ui(open, |ui| {
                for (i, (label, description)) in options.iter().enumerate() {
                    if multi {
                        ui.checkbox(&mut call.picks[i], label.as_str());
                    } else {
                        let button = egui::Button::new(label.as_str())
                            .min_size(egui::vec2(ui.available_width(), 26.0));
                        if ui.add(button).clicked() {
                            answer = Some(label.clone());
                        }
                    }
                    if !description.is_empty() {
                        ui.label(egui::RichText::new(description).small().weak());
                    }
                    ui.add_space(2.0);
                }
                if multi {
                    let any = call.picks.iter().any(|p| *p);
                    if ui.add_enabled(any, egui::Button::new("Send choices")).clicked() {
                        let chosen: Vec<&str> = options
                            .iter()
                            .zip(&call.picks)
                            .filter(|(_, picked)| **picked)
                            .map(|((label, _), _)| label.as_str())
                            .collect();
                        answer = Some(chosen.join(", "));
                    }
                }
                ui.horizontal(|ui| {
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut call.other)
                            .hint_text("Or type your own answer")
                            .desired_width((ui.available_width() - 60.0).max(80.0)),
                    );
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let typed = !call.other.trim().is_empty();
                    if (ui.add_enabled(typed, egui::Button::new("Send")).clicked() || enter) && typed {
                        answer = Some(call.other.trim().to_owned());
                    }
                });
            });
            if !open {
                ui.weak("Answer once the reply has finished.");
            }
        });
    match answer {
        Some(given) => {
            call.answer = Some(given);
            true
        }
        None => false,
    }
}

fn tool_ui(ui: &mut egui::Ui, call: &ToolCall, explain: Explain) {
    let green = crate::settings::good_color(ui.visuals());
    let (color, outcome) = match &call.result {
        None => (ui.visuals().weak_text_color(), "running".to_owned()),
        Some((false, output)) => (ui.visuals().error_fg_color, first_line(output)),
        Some((true, output)) if output["ok"] == false => {
            (ui.visuals().error_fg_color, "saved, but the part doesn't build".to_owned())
        }
        Some((true, output)) => (green, success_summary(&call.input, output)),
    };
    let response = egui::Frame::new()
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(6, 3))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                if call.result.is_none() {
                    ui.spinner();
                } else {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 4.0, color);
                }
                ui.monospace(&call.name);
                let summary = call_summary(&call.input);
                if !summary.is_empty() {
                    ui.weak(summary);
                }
                ui.label(egui::RichText::new(outcome).color(color).small());
            });
        })
        .response;
    response.on_hover_ui(|ui| {
        ui.set_max_width(420.0);
        // A plain description first, unless the user asked for the terse version.
        let purpose = crate::caption::tool_purpose(&call.name);
        if explain != Explain::Expert && !purpose.is_empty() {
            ui.label(purpose);
            if explain == Explain::Beginner {
                ui.weak("Below is exactly what the model sent.");
            }
            ui.separator();
        }
        ui.monospace(serde_json::to_string_pretty(&call.input).unwrap_or_default());
    });
}

/// "RodBracket · Rod bore", "f020 · bore_d = 14"
fn call_summary(input: &Value) -> String {
    let mut parts = Vec::new();
    for key in ["part", "feature_id", "label", "name"] {
        if let Some(v) = input[key].as_str() {
            parts.push(v.to_owned());
        }
    }
    if let Some(value) = input.get("value") {
        if let Some(last) = parts.last_mut() {
            *last = format!("{last} = {value}");
        }
    }
    parts.join(" · ")
}

fn success_summary(input: &Value, output: &Value) -> String {
    // Show the volume change of the feature this call touched, when there is one.
    let target = output["added_feature"].as_str().or(input["feature_id"].as_str());
    let features = output["features"].as_array();
    let feature = features.and_then(|fs| match target {
        Some(id) => fs.iter().find(|f| f["id"] == id),
        None => fs.last(),
    });
    match feature.and_then(|f| f["volume_change_mm3"].as_f64().or(f["volume_mm3"].as_f64())) {
        Some(v) if feature.is_some_and(|f| f.get("volume_change_mm3").is_some()) => format!("{v:+.1} mm³"),
        Some(v) => format!("{v:.1} mm³"),
        None => "done".to_owned(),
    }
}

fn first_line(value: &Value) -> String {
    let text = value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string());
    text.lines().next().unwrap_or_default().chars().take(120).collect()
}

/// Exposes the shared InterCraft tools to the chat model.
struct HostTools(ToolHost);

impl ToolExecutor for HostTools {
    fn definitions(&self) -> Vec<ToolDef> {
        intercraft_tools::chat_panel_definitions()
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| ToolDef {
                name: t["name"].as_str().unwrap_or_default().to_owned(),
                description: t["description"].as_str().unwrap_or_default().to_owned(),
                input_schema: t["inputSchema"].clone(),
            })
            .collect()
    }

    fn call(&mut self, name: &str, input: &Value) -> anyhow::Result<Value> {
        self.0.call(name, input)
    }
}

fn run_worker(
    dir: PathBuf,
    config: Config,
    commands: Receiver<Command>,
    replies: Sender<Reply>,
    cancel: Arc<AtomicBool>,
    ctx: egui::Context,
) {
    // Claude Code runs the tools itself, so only the API route needs a warm tool host.
    let mut host = ToolHost::new(dir).with_ask_user();
    if config.provider != Provider::ClaudeCode {
        host.warm_up();
    }
    let mut tools = HostTools(host);
    let mut provider = config.provider;
    let mut anthropic = AnthropicChat::new(config.anthropic);
    let mut claude_code = ClaudeCodeChat::new(config.claude_code);
    let mut openai = OpenAiChat::new(config.openai);

    for command in commands {
        match command {
            Command::Send { text, images, again } => {
                let mut on_event = |event| {
                    let _ = replies.send(Reply::Event(event));
                    ctx.request_repaint();
                };
                let chat: &mut dyn ChatSession = match provider {
                    Provider::Anthropic => &mut anthropic,
                    Provider::ClaudeCode => &mut claude_code,
                    Provider::OpenAi => &mut openai,
                };
                let asked = if again {
                    chat.retry(&text, &images, &mut tools, &mut on_event, &cancel)
                } else {
                    chat.send_with_images(&text, &images, &mut tools, &mut on_event, &cancel)
                };
                let reply = match asked {
                    Ok(()) => None,
                    Err(e) if e.is::<Cancelled>() => Some(Reply::Stopped),
                    Err(e) => Some(Reply::Failed(format!("{e:#}"))),
                };
                if let Some(reply) = reply {
                    let _ = replies.send(reply);
                }
                // After every reply, finished or not, so a crash loses at most one turn.
                let state = json!({ "anthropic": anthropic.state(), "claude_code": claude_code.state(), "openai": openai.state() });
                let _ = replies.send(Reply::State(state));
                ctx.request_repaint();
            }
            Command::Reset => {
                anthropic.reset();
                claude_code.reset();
                openai.reset();
            }
            Command::Restore(saved) => {
                anthropic.restore(&saved["anthropic"]);
                claude_code.restore(&saved["claude_code"]);
                openai.restore(&saved["openai"]);
            }
            Command::Configure(config) => {
                provider = config.provider;
                anthropic.update_settings(config.anthropic);
                claude_code.update_settings(config.claude_code);
                openai.update_settings(config.openai);
            }
        }
    }
}

#[cfg(test)]
mod next_step_tests {
    use super::next_steps;

    #[test]
    fn a_closing_next_line_becomes_buttons() {
        let (body, steps) = next_steps("Done. The plate is 60 mm wide.\n\nNext: Add M4 holes | Round the corners | Run print check\n");
        assert_eq!(body, "Done. The plate is 60 mm wide.\n\n");
        assert_eq!(steps, ["Add M4 holes", "Round the corners", "Run print check"]);
        let (_, steps) = next_steps("Done.\n**Next:** Add a lid | Check the fit");
        assert_eq!(steps, ["Add a lid", "Check the fit"]);
        // Only the last line counts, and at most three.
        let (body, steps) = next_steps("Next: in the middle\nmore text");
        assert_eq!((body, steps.len()), ("Next: in the middle\nmore text", 0));
        assert_eq!(next_steps("Next: a | b | c | d").1.len(), 3);
    }
}

#[cfg(test)]
mod command_line_tests {
    use super::quoted;

    #[test]
    fn paths_with_spaces_are_quoted_for_the_terminal() {
        assert_eq!(quoted("python", &["C:/My Tools/launch.py".into()]), "python \"C:/My Tools/launch.py\"");
        assert_eq!(quoted("C:/Program Files/InterCraft/intercraft-mcp.exe", &[]), "\"C:/Program Files/InterCraft/intercraft-mcp.exe\"");
    }
}

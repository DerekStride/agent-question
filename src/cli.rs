use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Write},
    path::PathBuf,
    sync::mpsc,
    time::Duration,
};

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use notify::{Event as NotifyEvent, RecursiveMode, Watcher};

use crate::{
    identity::{resolve_agent, AgentMatcher},
    schema::{
        derive_subject, Answer, NewRequestSpec, OptionInput, Question, QuestionKind,
        QuestionOption, QuestionRequest, RequestInput, RequestStatus, Response, ResponseInput,
        SelectedOption,
    },
    skill,
    store::{parse_duration, PruneFilter, Store, StorePaths, STATE_DIR_ENV},
    tui::{self, app::ViewMode},
};

#[derive(Debug, Clone, Copy, ValueEnum, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    Filesystem,
    Sqlite,
    Http,
}

#[derive(Debug, Parser)]
#[command(
    name = "agent-question",
    version,
    about = "Asynchronous human-in-the-loop question queue, TUI, and agent extension",
    long_about = "agent-question stores coding-agent questions in persistent local storage, lets humans answer or revise them via a TUI or CLI, and feeds answers back to agent sessions asynchronously."
)]
pub struct Cli {
    /// Print the canonical agent-facing usage manual and exit
    #[arg(long)]
    pub skill: bool,

    /// Select local storage (HTTP is reserved)
    #[arg(long, global = true, value_enum, env = "AGENT_QUESTION_BACKEND")]
    pub backend: Option<Backend>,

    /// Exact database filename for the SQLite backend
    #[arg(
        long,
        global = true,
        env = "AGENT_QUESTION_SQLITE_PATH",
        value_name = "FILE"
    )]
    pub sqlite_path: Option<PathBuf>,

    /// Override the state directory (default: $XDG_STATE_HOME/agent-question)
    #[arg(long, global = true, env = STATE_DIR_ENV, value_name = "PATH")]
    pub dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Queue a new pending question request
    Ask(AskArgs),
    /// Launch the interactive TUI (no ID) or answer/revise a request by ID
    Answer(AnswerArgs),
    /// List pending questions (or history / all)
    List(ListArgs),
    /// Show details of one question request by ID or unique prefix
    Show(ShowArgs),
    /// Dismiss a pending question request without answering
    Dismiss(DismissArgs),
    /// Watch for answered, dismissed, or revised question requests
    Watch(WatchArgs),
    /// Prune entries from history
    Prune(PruneArgs),
    /// Print resolved XDG state directory and storage paths
    Path(PathArgs),
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliQuestionKind {
    #[value(name = "single_select", alias = "single")]
    SingleSelect,
    #[value(name = "multi_select", alias = "multi")]
    MultiSelect,
    #[value(name = "free_text", alias = "free", alias = "text")]
    FreeText,
}

impl From<CliQuestionKind> for QuestionKind {
    fn from(kind: CliQuestionKind) -> Self {
        match kind {
            CliQuestionKind::SingleSelect => QuestionKind::SingleSelect,
            CliQuestionKind::MultiSelect => QuestionKind::MultiSelect,
            CliQuestionKind::FreeText => QuestionKind::FreeText,
        }
    }
}

#[derive(Debug, Args)]
pub struct AskArgs {
    /// Read question request JSON from a file path or '-' for stdin
    #[arg(long, value_name = "PATH|-", conflicts_with = "json_input")]
    pub input: Option<String>,

    /// Inline question request JSON payload
    #[arg(long, value_name = "JSON", conflicts_with = "input")]
    pub json_input: Option<String>,

    /// Top-level subject for quick single-question CLI invocations
    #[arg(long, value_name = "TEXT")]
    pub subject: Option<String>,

    /// Optional top-level background context
    #[arg(long, value_name = "TEXT")]
    pub context: Option<String>,

    /// Question prompt text (quick single-question CLI form)
    #[arg(short = 'q', long, value_name = "TEXT")]
    pub question: Option<String>,

    /// Positional question prompt (shorthand for --question)
    #[arg(value_name = "PROMPT")]
    pub prompt: Option<String>,

    /// Question ID for quick single-question CLI form (default: "q1")
    #[arg(long = "question-id", value_name = "ID", default_value = "q1")]
    pub question_id: String,

    /// Short tab label for quick single-question CLI form
    #[arg(long, value_name = "TEXT")]
    pub label: Option<String>,

    /// Acceptable answer kind (inferred when omitted)
    #[arg(long, value_enum)]
    pub kind: Option<CliQuestionKind>,

    /// Predefined option (repeatable): "Label", "value=Label", or JSON object
    #[arg(short = 'o', long = "option", value_name = "SPEC")]
    pub options: Vec<String>,

    /// Arbitrary JSON object attached to top-level metadata
    #[arg(long, value_name = "JSON")]
    pub metadata: Option<String>,

    /// Explicit agent ID override (slug, name, or custom label)
    #[arg(long, value_name = "ID")]
    pub agent_id: Option<String>,

    /// Harness session ID; defaults to AGENT_QUESTION_SESSION_ID or AGENT_ID_SESSION_ID
    #[arg(long, value_name = "ID")]
    pub session_id: Option<String>,

    /// Path to the harness session file; defaults to AGENT_QUESTION_SESSION_FILE
    #[arg(long, value_name = "PATH")]
    pub session_file: Option<String>,

    /// Working directory of the asking agent; defaults to current directory
    #[arg(long, value_name = "PATH")]
    pub cwd: Option<String>,

    /// Print the created question request as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct AnswerArgs {
    /// Question request ID (or unique 4+ char prefix). Omit to launch the interactive TUI.
    #[arg(value_name = "ID")]
    pub id: Option<String>,

    /// Show one request at a time without a queue sidebar (J/K switch requests)
    #[arg(long, conflicts_with = "id")]
    pub focused: bool,

    /// Start the interactive TUI on the History view instead of Active
    #[arg(long)]
    pub history: bool,

    /// Read full Response JSON from a file path or '-' for stdin
    #[arg(long, value_name = "PATH|-", conflicts_with = "response_json")]
    pub response: Option<String>,

    /// Inline full Response JSON payload
    #[arg(long, value_name = "JSON", conflicts_with = "response")]
    pub response_json: Option<String>,

    /// Select an option: VALUE (single-question) or QID:VALUE (repeatable)
    #[arg(short = 's', long = "select", value_name = "VALUE|QID:VALUE")]
    pub select: Vec<String>,

    /// Notes / custom text: per-question for single-question requests, or top-level for multi-question
    #[arg(short = 'n', long, value_name = "TEXT")]
    pub notes: Option<String>,

    /// Per-question notes as QID:TEXT (repeatable)
    #[arg(long = "notes-for", value_name = "QID:TEXT")]
    pub notes_for: Vec<String>,

    /// Top-level notes applying across the entire question request
    #[arg(long, value_name = "TEXT")]
    pub overall_notes: Option<String>,

    /// Skip the question (single-question requests)
    #[arg(long)]
    pub skip: bool,

    /// Skip a specific question by ID (repeatable)
    #[arg(long = "skip-question", value_name = "QID")]
    pub skip_questions: Vec<String>,

    /// Optional responder identity recorded in response.answered_by
    #[arg(long, value_name = "NAME")]
    pub answered_by: Option<String>,

    /// Print the updated question request as JSON
    #[arg(long)]
    pub json: bool,
}

impl AnswerArgs {
    fn has_non_interactive_flags(&self) -> bool {
        self.response.is_some()
            || self.response_json.is_some()
            || !self.select.is_empty()
            || self.notes.is_some()
            || !self.notes_for.is_empty()
            || self.overall_notes.is_some()
            || self.skip
            || !self.skip_questions.is_empty()
            || self.answered_by.is_some()
    }
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// List answered and dismissed questions from history
    #[arg(long, conflicts_with = "all")]
    pub history: bool,

    /// List both active and history entries
    #[arg(long, conflicts_with = "history")]
    pub all: bool,

    /// Filter by agent ID, slug, canonical name, or session ID
    #[arg(long, value_name = "ID")]
    pub agent: Option<String>,

    /// Filter by exact agent.session_id
    #[arg(long, value_name = "SESSION_ID")]
    pub session_id: Option<String>,

    /// Maximum number of entries to print
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,

    /// Print entries as a JSON array
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct ShowArgs {
    /// Question request ID or unique prefix (4+ characters)
    #[arg(value_name = "ID")]
    pub id: String,

    /// Print the full question request as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct DismissArgs {
    /// Question request ID or unique prefix (4+ characters)
    #[arg(value_name = "ID")]
    pub id: String,

    /// Optional reason recorded as response notes
    #[arg(long, value_name = "TEXT")]
    pub reason: Option<String>,

    /// Optional responder identity recorded in response.answered_by
    #[arg(long, value_name = "NAME")]
    pub answered_by: Option<String>,

    /// Print the dismissed question request as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct WatchArgs {
    /// Watch one specific question request ID or prefix
    #[arg(long, value_name = "ID")]
    pub id: Option<String>,

    /// Filter events to one exact agent.session_id
    #[arg(long, value_name = "SESSION_ID")]
    pub session_id: Option<String>,

    /// Filter events to one agent ID, slug, name, or session ID
    #[arg(long, value_name = "ID")]
    pub agent: Option<String>,

    /// Emit updates whose revision is greater than this number
    #[arg(long, value_name = "N")]
    pub since_revision: Option<u64>,

    /// Emit matching history entries that already exist on startup
    #[arg(long)]
    pub include_existing: bool,

    /// Exit after emitting the first matching answered/dismissed/revised entry
    #[arg(long)]
    pub wait: bool,

    /// Fallback poll interval in milliseconds
    #[arg(long, default_value_t = 250, value_name = "MS")]
    pub poll_ms: u64,

    /// Emit newline-delimited JSON records
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct PruneArgs {
    /// Remove history entries with updated_at before this RFC 3339 timestamp
    #[arg(long, value_name = "TIMESTAMP", conflicts_with = "older_than")]
    pub before: Option<String>,

    /// Remove history entries older than this duration (e.g. 30m, 24h, 7d, 2w)
    #[arg(long, value_name = "DURATION", conflicts_with = "before")]
    pub older_than: Option<String>,

    /// Retain only the N most recently updated history entries
    #[arg(long, value_name = "N")]
    pub keep: Option<usize>,

    /// Remove all entries from history
    #[arg(long)]
    pub all: bool,

    /// Preview matching entries without modifying history
    #[arg(long)]
    pub dry_run: bool,

    /// Print the prune report as JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct PathArgs {
    /// Print paths as a JSON object
    #[arg(long)]
    pub json: bool,
}

#[derive(Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    backend: Option<Backend>,
    #[serde(default)]
    sqlite: SqliteConfig,
}

#[derive(Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SqliteConfig {
    path: Option<PathBuf>,
}

impl Config {
    fn load() -> Result<Self> {
        let variable = |key| {
            std::env::var_os(key)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let Some(root) = variable("XDG_CONFIG_HOME")
            .filter(|p| p.is_absolute())
            .or_else(|| {
                variable("HOME")
                    .filter(|p| p.is_absolute())
                    .map(|p| p.join(".config"))
            })
        else {
            return Ok(Self::default());
        };
        let dir = root.join("agent-question");
        let file = dir.join("config.toml");
        let contents = match fs::read_to_string(&file) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
        };
        let mut config: Self = toml::from_str(&contents)
            .with_context(|| format!("invalid config {}", file.display()))?;
        if let Some(path) = &mut config.sqlite.path {
            if path.as_os_str().is_empty() {
                bail!("empty sqlite.path in {}", file.display());
            }
            *path = dir.join(&*path);
        }
        Ok(config)
    }
}

pub fn run() -> Result<()> {
    let cli = Cli::parse();

    if cli.skill {
        skill::print();
        return Ok(());
    }

    let Some(command) = cli.command else {
        Cli::command().print_help()?;
        println!();
        std::process::exit(2);
    };

    let config = Config::load()?;
    let store = match cli
        .backend
        .or(config.backend)
        .unwrap_or(Backend::Filesystem)
    {
        Backend::Filesystem => Store::new(Store::resolve_dir(cli.dir)?),
        Backend::Sqlite => match cli.sqlite_path.or(config.sqlite.path) {
            Some(path) => Store::sqlite_file(path)?,
            None => Store::sqlite_file(Store::resolve_dir(cli.dir)?.join("questions.sqlite3"))?,
        },
        Backend::Http => bail!("HTTP backend not implemented"),
    };

    match command {
        Commands::Ask(args) => cmd_ask(&store, &args),
        Commands::Answer(args) => cmd_answer(&store, &args),
        Commands::List(args) => cmd_list(&store, &args),
        Commands::Show(args) => cmd_show(&store, &args),
        Commands::Dismiss(args) => cmd_dismiss(&store, &args),
        Commands::Watch(args) => cmd_watch(&store, &args),
        Commands::Prune(args) => cmd_prune(&store, &args),
        Commands::Path(args) => cmd_path(&store, &args),
    }
}

fn cmd_ask(store: &Store, args: &AskArgs) -> Result<()> {
    let extra_metadata = parse_optional_metadata(args.metadata.as_deref())?;

    let mut spec = if let Some(input_src) = &args.input {
        let raw = read_file_or_stdin(input_src)?;
        let parsed: RequestInput =
            serde_json::from_str(&raw).context("parsing question request JSON from --input")?;
        parsed.into_spec()?
    } else if let Some(inline) = &args.json_input {
        let parsed: RequestInput = serde_json::from_str(inline)
            .context("parsing question request JSON from --json-input")?;
        parsed.into_spec()?
    } else {
        build_quick_spec(args)?
    };

    if let Some(extra) = extra_metadata {
        merge_metadata(&mut spec.metadata, extra)?;
    }

    let agent = resolve_agent(
        args.agent_id.as_deref(),
        args.session_id.as_deref(),
        args.session_file.as_deref(),
        args.cwd.as_deref(),
    );

    let created = store.create(spec, agent)?;

    if args.json {
        println!("{}", serde_json::to_string(&created)?);
    } else {
        println!("{}", created.id);
    }
    Ok(())
}

fn build_quick_spec(args: &AskArgs) -> Result<NewRequestSpec> {
    let prompt = args
        .question
        .as_deref()
        .or(args.prompt.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "provide a question prompt (--question / positional) or structured JSON (--input / --json-input)"
            )
        })?
        .to_string();

    let options: Vec<QuestionOption> = args
        .options
        .iter()
        .map(|spec| parse_option_flag(spec))
        .collect::<Result<Vec<_>>>()?;

    let kind = match args.kind {
        Some(cli_kind) => cli_kind.into(),
        None if options.is_empty() => QuestionKind::FreeText,
        None => QuestionKind::SingleSelect,
    };

    let question = Question {
        id: args.question_id.trim().to_string(),
        label: args.label.as_deref().and_then(trim_opt),
        prompt,
        context: None,
        kind,
        options,
    };
    question.validate()?;

    let subject = args
        .subject
        .as_deref()
        .and_then(trim_opt)
        .unwrap_or_else(|| derive_subject(&question));

    Ok(NewRequestSpec {
        subject,
        context: args.context.as_deref().and_then(trim_opt),
        questions: vec![question],
        metadata: serde_json::Value::Object(serde_json::Map::new()),
    })
}

fn parse_option_flag(spec: &str) -> Result<QuestionOption> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        bail!("option specification must not be empty");
    }
    if trimmed.starts_with('{') {
        let input: OptionInput = serde_json::from_str(trimmed)
            .with_context(|| format!("parsing JSON option '{trimmed}'"))?;
        return Ok(input.into_option());
    }
    if let Some((value, label)) = trimmed.split_once('=') {
        let value = value.trim();
        let label = label.trim();
        if value.is_empty() || label.is_empty() {
            bail!("option '{spec}' must have non-empty value and label around '='");
        }
        return Ok(QuestionOption {
            value: value.to_string(),
            label: label.to_string(),
            description: None,
            recommended: false,
        });
    }
    Ok(QuestionOption {
        value: trimmed.to_string(),
        label: trimmed.to_string(),
        description: None,
        recommended: false,
    })
}

fn cmd_answer(store: &Store, args: &AnswerArgs) -> Result<()> {
    let Some(id) = args.id.as_deref() else {
        if args.has_non_interactive_flags() {
            bail!("a question ID is required when passing non-interactive answer flags");
        }
        let initial_view = if args.history {
            ViewMode::History
        } else {
            ViewMode::Active
        };
        return if args.focused {
            tui::run(store, initial_view, tui::Focused)
        } else {
            tui::run(store, initial_view, tui::Inbox)
        };
    };

    if !args.has_non_interactive_flags() {
        bail!(
            "provide answer flags (--select, --notes, --skip, --response, --response-json) or omit ID to launch the TUI"
        );
    }

    let Some((_, existing)) = store.find(id)? else {
        bail!("no question request found matching '{id}'");
    };

    let response = if let Some(resp_src) = &args.response {
        let raw = read_file_or_stdin(resp_src)?;
        let parsed: ResponseInput =
            serde_json::from_str(&raw).context("parsing response JSON from --response")?;
        let mut resp = parsed.into_response();
        if resp.answered_by.is_none() {
            resp.answered_by = args.answered_by.clone();
        }
        resp
    } else if let Some(inline) = &args.response_json {
        let parsed: ResponseInput =
            serde_json::from_str(inline).context("parsing response JSON from --response-json")?;
        let mut resp = parsed.into_response();
        if resp.answered_by.is_none() {
            resp.answered_by = args.answered_by.clone();
        }
        resp
    } else {
        build_flag_response(&existing, args)?
    };

    let updated = store.answer(&existing.id, response)?;
    if args.json {
        println!("{}", serde_json::to_string(&updated)?);
    } else {
        println!(
            "{}\t{}\trev:{}\t{}",
            updated.status.as_str(),
            updated.id,
            updated.revision,
            updated.subject
        );
    }
    Ok(())
}

fn build_flag_response(req: &QuestionRequest, args: &AnswerArgs) -> Result<Response> {
    let single_qid = if req.questions.len() == 1 {
        Some(req.questions[0].id.as_str())
    } else {
        None
    };

    let mut per_q: HashMap<String, Answer> = HashMap::new();
    fn get_entry<'a>(map: &'a mut HashMap<String, Answer>, qid: &str) -> &'a mut Answer {
        map.entry(qid.to_string()).or_insert_with(|| Answer {
            question_id: qid.to_string(),
            selected: Vec::new(),
            notes: None,
            skipped: false,
        })
    }

    for raw in &args.select {
        let (qid, value) = split_qid_spec(req, single_qid, raw, "--select")?;
        get_entry(&mut per_q, &qid).selected.push(SelectedOption {
            value,
            label: String::new(),
        });
    }

    for raw in &args.notes_for {
        let (qid, text) = raw
            .split_once(':')
            .ok_or_else(|| anyhow::anyhow!("--notes-for expects 'QID:TEXT', got '{raw}'"))?;
        let qid = qid.trim();
        if qid.is_empty() {
            bail!("--notes-for question ID must not be empty");
        }
        get_entry(&mut per_q, qid).notes = Some(text.to_string());
    }

    for qid in &args.skip_questions {
        let qid = qid.trim();
        if qid.is_empty() {
            bail!("--skip-question ID must not be empty");
        }
        get_entry(&mut per_q, qid).skipped = true;
    }

    if args.skip {
        let Some(qid) = single_qid else {
            bail!("--skip applies to single-question requests; use --skip-question QID for multi-question requests");
        };
        get_entry(&mut per_q, qid).skipped = true;
    }

    let mut overall_notes = args.overall_notes.clone();
    if let Some(notes) = &args.notes {
        if let Some(qid) = single_qid {
            get_entry(&mut per_q, qid).notes = Some(notes.clone());
        } else {
            if overall_notes.is_some() {
                bail!(
                    "pass either --notes or --overall-notes on multi-question requests, not both"
                );
            }
            overall_notes = Some(notes.clone());
        }
    }

    Ok(Response {
        answers: per_q.into_values().collect(),
        notes: overall_notes,
        answered_by: args.answered_by.clone(),
    })
}

fn split_qid_spec(
    req: &QuestionRequest,
    single_qid: Option<&str>,
    raw: &str,
    flag: &str,
) -> Result<(String, String)> {
    if let Some((left, right)) = raw.split_once(':') {
        let left_trimmed = left.trim();
        if req.questions.iter().any(|q| q.id == left_trimmed) {
            return Ok((left_trimmed.to_string(), right.to_string()));
        }
        if single_qid.is_none() {
            // Let schema validation produce the clean unknown-question error message.
            return Ok((left_trimmed.to_string(), right.to_string()));
        }
    }

    if let Some(qid) = single_qid {
        Ok((qid.to_string(), raw.to_string()))
    } else {
        bail!(
            "{flag} requires 'QID:VALUE' for multi-question requests (valid questions: {})",
            req.questions
                .iter()
                .map(|q| q.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
}

fn cmd_list(store: &Store, args: &ListArgs) -> Result<()> {
    let mut items = if args.all {
        let (mut active, history) = store.snapshot()?;
        active.extend(history);
        active
    } else if args.history {
        store.list_history()?
    } else {
        store.list_active()?
    };

    if let Some(query) = &args.agent {
        let matcher = AgentMatcher::from_query(query);
        items.retain(|r| matcher.matches(&r.agent));
    }

    if let Some(session_id) = &args.session_id {
        items.retain(|r| r.agent.session_id.as_deref() == Some(session_id.as_str()));
    }

    if let Some(limit) = args.limit {
        items.truncate(limit);
    }

    if args.json {
        println!("{}", serde_json::to_string(&items)?);
        return Ok(());
    }

    if items.is_empty() {
        let label = if args.history {
            "history entries"
        } else if args.all {
            "questions"
        } else {
            "pending questions"
        };
        println!("(no {label})");
        return Ok(());
    }

    for req in &items {
        println!(
            "{}\t{}\trev:{}\t{}\t{}q\t{}",
            req.id,
            req.status.as_str(),
            req.revision,
            req.agent.id,
            req.questions.len(),
            req.subject
        );
    }
    Ok(())
}

fn cmd_show(store: &Store, args: &ShowArgs) -> Result<()> {
    let Some((_, req)) = store.find(&args.id)? else {
        bail!("no question request found matching '{}'", args.id);
    };

    if args.json {
        println!("{}", serde_json::to_string(&req)?);
        return Ok(());
    }

    print_human_request(&req);
    Ok(())
}

fn print_human_request(req: &QuestionRequest) {
    println!("ID:         {}", req.id);
    println!("Status:     {} (rev {})", req.status.as_str(), req.revision);
    println!("Subject:    {}", req.subject);
    if let Some(name) = &req.agent.name {
        println!("Agent:      {} ({})", name, req.agent.id);
    } else {
        println!("Agent:      {}", req.agent.id);
    }
    if let Some(session_id) = &req.agent.session_id {
        println!("Session:    {session_id}");
    }
    if let Some(session_file) = &req.agent.session_file {
        println!("Transcript: {session_file}");
    }
    if let Some(cwd) = &req.agent.cwd {
        println!("CWD:        {cwd}");
    }
    println!("Created:    {}", req.created_at.to_rfc3339());
    println!("Updated:    {}", req.updated_at.to_rfc3339());
    if let Some(answered_at) = req.answered_at {
        println!("Answered:   {}", answered_at.to_rfc3339());
    }
    if let Some(context) = &req.context {
        println!("Context:    {context}");
    }
    if req.metadata.as_object().is_some_and(|m| !m.is_empty()) {
        println!("Metadata:   {}", req.metadata);
    }

    let answers_by_id: HashMap<&str, &Answer> = req
        .response
        .as_ref()
        .map(|r| {
            r.answers
                .iter()
                .map(|a| (a.question_id.as_str(), a))
                .collect()
        })
        .unwrap_or_default();

    println!("\nQuestions:");
    for (idx, q) in req.questions.iter().enumerate() {
        println!(
            "  {}. [{}] {} ({})",
            idx + 1,
            q.id,
            q.prompt,
            q.kind.display_label()
        );
        if let Some(ctx) = &q.context {
            println!("     Context: {ctx}");
        }
        for opt in &q.options {
            let star = if opt.recommended { " ★" } else { "" };
            let desc = opt
                .description
                .as_deref()
                .map(|d| format!(" — {d}"))
                .unwrap_or_default();
            println!("     - {} ({}){}{}", opt.label, opt.value, star, desc);
        }
        if let Some(ans) = answers_by_id.get(q.id.as_str()) {
            if ans.skipped {
                println!("     Answer: (skipped)");
            } else {
                if !ans.selected.is_empty() {
                    let chosen: Vec<String> = ans
                        .selected
                        .iter()
                        .map(|s| format!("{} ({})", s.label, s.value))
                        .collect();
                    println!("     Selected: {}", chosen.join(", "));
                }
                if let Some(notes) = &ans.notes {
                    println!("     Notes: {notes}");
                }
            }
        }
    }

    if let Some(resp) = &req.response {
        if let Some(notes) = &resp.notes {
            println!("\nOverall notes: {notes}");
        }
        if let Some(by) = &resp.answered_by {
            println!("Answered by:      {by}");
        }
    }
}

fn cmd_dismiss(store: &Store, args: &DismissArgs) -> Result<()> {
    let updated = store.dismiss(&args.id, args.reason.clone(), args.answered_by.clone())?;
    if args.json {
        println!("{}", serde_json::to_string(&updated)?);
    } else {
        println!(
            "{}\t{}\trev:{}\t{}",
            updated.status.as_str(),
            updated.id,
            updated.revision,
            updated.subject
        );
    }
    Ok(())
}

fn cmd_watch(store: &Store, args: &WatchArgs) -> Result<()> {
    fs::create_dir_all(store.dir())
        .with_context(|| format!("creating state directory {}", store.dir().display()))?;

    let matcher = args.agent.as_deref().map(AgentMatcher::from_query);
    let target_upper = args.id.as_deref().map(|id| id.trim().to_ascii_uppercase());

    let matches_request = |req: &QuestionRequest| -> bool {
        if req.status == RequestStatus::Pending {
            return false;
        }
        if let Some(target) = &target_upper {
            let id_upper = req.id.to_ascii_uppercase();
            if !(id_upper == *target || (target.len() >= 4 && id_upper.starts_with(target))) {
                return false;
            }
        }
        if let Some(session_id) = &args.session_id {
            if req.agent.session_id.as_deref() != Some(session_id.as_str()) {
                return false;
            }
        }
        if let Some(matcher) = &matcher {
            if !matcher.matches(&req.agent) {
                return false;
            }
        }
        true
    };

    let emit_existing = args.include_existing || args.id.is_some() || args.since_revision.is_some();
    let min_rev = args.since_revision.unwrap_or(0);

    let mut seen: HashMap<String, u64> = HashMap::new();
    let initial = store.list_history()?;
    for req in initial {
        if !matches_request(&req) {
            continue;
        }
        if emit_existing && req.revision > min_rev {
            emit_watch_record(&req, args.json)?;
            seen.insert(req.id.clone(), req.revision);
            if args.wait {
                return Ok(());
            }
        } else {
            seen.insert(req.id.clone(), req.revision);
        }
    }

    let (tx, rx) = mpsc::channel::<()>();
    let mut watcher = notify::recommended_watcher(
        move |res: std::result::Result<NotifyEvent, notify::Error>| {
            if res.is_ok_and(|event| !event.kind.is_access()) {
                let _ = tx.send(());
            }
        },
    )
    .ok();
    if let Some(w) = watcher.as_mut() {
        let _ = w.watch(store.dir(), RecursiveMode::NonRecursive);
    }

    let poll_interval = Duration::from_millis(args.poll_ms.max(25));

    loop {
        let _ = rx.recv_timeout(poll_interval);
        while rx.try_recv().is_ok() {}

        let history = store.list_history()?;
        for req in history {
            if !matches_request(&req) {
                continue;
            }
            let prev = seen.get(&req.id).copied().unwrap_or(min_rev);
            if req.revision > prev {
                emit_watch_record(&req, args.json)?;
                seen.insert(req.id.clone(), req.revision);
                if args.wait {
                    return Ok(());
                }
            }
        }
    }
}

fn emit_watch_record(req: &QuestionRequest, json: bool) -> Result<()> {
    let mut stdout = io::stdout().lock();
    if json {
        writeln!(stdout, "{}", serde_json::to_string(req)?)?;
    } else {
        writeln!(
            stdout,
            "{}\t{}\trev:{}\t{}\t{}",
            req.id,
            req.status.as_str(),
            req.revision,
            req.agent.id,
            req.subject
        )?;
    }
    stdout.flush()?;
    Ok(())
}

fn cmd_prune(store: &Store, args: &PruneArgs) -> Result<()> {
    let before = if let Some(raw_ts) = &args.before {
        let parsed = DateTime::parse_from_rfc3339(raw_ts)
            .with_context(|| format!("invalid RFC 3339 timestamp '{raw_ts}'"))?;
        Some(parsed.with_timezone(&Utc))
    } else if let Some(raw_dur) = &args.older_than {
        let duration = parse_duration(raw_dur)?;
        Some(Utc::now() - duration)
    } else {
        None
    };

    let filter = PruneFilter {
        before,
        keep: args.keep,
        all: args.all,
    };
    let report = store.prune(&filter, args.dry_run)?;

    if args.json {
        println!("{}", serde_json::to_string(&report)?);
    } else {
        let verb = if report.dry_run {
            "would remove"
        } else {
            "removed"
        };
        println!(
            "{verb} {} history entr{} ({} remaining)",
            report.removed_count,
            if report.removed_count == 1 {
                "y"
            } else {
                "ies"
            },
            report.remaining_count
        );
    }
    Ok(())
}

fn cmd_path(store: &Store, args: &PathArgs) -> Result<()> {
    let paths = store.paths();
    if args.json {
        println!("{}", serde_json::to_string(&paths)?);
    } else {
        println!("dir:     {}", store.dir().display());
        match paths {
            StorePaths::Filesystem {
                active, history, ..
            } => {
                println!("active:  {}", active.display());
                println!("history: {}", history.display());
            }
            StorePaths::Sqlite { database, .. } => println!("database: {}", database.display()),
        }
    }
    Ok(())
}

fn read_file_or_stdin(source: &str) -> Result<String> {
    if source == "-" {
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .context("reading JSON from stdin")?;
        Ok(buf)
    } else {
        fs::read_to_string(source).with_context(|| format!("reading file '{source}'"))
    }
}

fn parse_optional_metadata(raw: Option<&str>) -> Result<Option<serde_json::Value>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let value: serde_json::Value = serde_json::from_str(raw).context("parsing --metadata JSON")?;
    if !value.is_object() {
        bail!("--metadata must be a JSON object");
    }
    Ok(Some(value))
}

fn merge_metadata(target: &mut serde_json::Value, extra: serde_json::Value) -> Result<()> {
    let Some(target_map) = target.as_object_mut() else {
        bail!("metadata must be a JSON object");
    };
    let Some(extra_map) = extra.as_object() else {
        bail!("--metadata must be a JSON object");
    };
    for (k, v) in extra_map {
        target_map.insert(k.clone(), v.clone());
    }
    Ok(())
}

fn trim_opt(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

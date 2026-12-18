use std::collections::{HashMap, HashSet};

use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: u8 = 1;

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_metadata() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

fn trim_non_empty(value: Option<String>) -> Option<String> {
    value.and_then(|text| {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

/// Metadata identifying the agent session that created a question request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentInfo {
    /// Human-readable agent identifier (`agent-id` slug when resolved, otherwise `session_id`).
    pub id: String,

    /// Harness session identifier, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,

    /// Canonical display name from `agent-id` (e.g. "Peziza Humber of Lighthouse").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// Immutable slug from `agent-id` (e.g. "peziza-humber-lighthouse").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,

    /// Path to the harness session transcript file, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_file: Option<String>,

    /// Working directory of the asking agent, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// Lifecycle state of a question request.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    /// Waiting for human input (stored in `active.jsonl`).
    Pending,
    /// Answered by a human (stored in `history.jsonl`).
    Answered,
    /// Dismissed without answering (stored in `history.jsonl`).
    Dismissed,
}

impl RequestStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Answered => "answered",
            Self::Dismissed => "dismissed",
        }
    }
}

/// Answer selection semantics for a single question.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuestionKind {
    /// Choose at most one predefined option, and/or provide free-form notes.
    SingleSelect,
    /// Choose zero or more predefined options, and/or provide free-form notes.
    MultiSelect,
    /// Free-form text response without predefined options.
    FreeText,
}

impl QuestionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SingleSelect => "single_select",
            Self::MultiSelect => "multi_select",
            Self::FreeText => "free_text",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::SingleSelect => "single choice",
            Self::MultiSelect => "multiple choice",
            Self::FreeText => "free text",
        }
    }
}

/// One predefined option offered by a `single_select` or `multi_select` question.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuestionOption {
    /// Machine-readable value recorded in `Answer.selected`.
    pub value: String,

    /// Human-readable display label.
    pub label: String,

    /// Optional explanation or tradeoff shown to the human.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Marks the option recommended by the asking agent.
    #[serde(default, skip_serializing_if = "is_false")]
    pub recommended: bool,
}

/// A single question inside a [`QuestionRequest`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Question {
    /// Unique identifier for this question within its parent request.
    pub id: String,

    /// Short tab / summary label (1-3 words).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,

    /// The question being asked.
    pub prompt: String,

    /// Optional per-question background context or instruction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,

    /// Acceptable selection type for this question.
    pub kind: QuestionKind,

    /// Predefined choices (non-empty for select kinds; empty for `free_text`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<QuestionOption>,
}

impl Question {
    pub fn short_label(&self) -> &str {
        self.label.as_deref().unwrap_or(self.id.as_str())
    }

    pub fn recommended_index(&self) -> Option<usize> {
        self.options.iter().position(|opt| opt.recommended)
    }

    pub fn validate(&self) -> Result<()> {
        if self.id.trim().is_empty() {
            bail!("question id must not be empty");
        }
        if self.prompt.trim().is_empty() {
            bail!("question '{}' prompt must not be empty", self.id);
        }

        match self.kind {
            QuestionKind::SingleSelect | QuestionKind::MultiSelect => {
                if self.options.is_empty() {
                    bail!(
                        "question '{}' ({}) requires at least one option",
                        self.id,
                        self.kind.as_str()
                    );
                }
                let mut seen = HashSet::new();
                for opt in &self.options {
                    if opt.value.trim().is_empty() {
                        bail!("question '{}' has an option with an empty value", self.id);
                    }
                    if opt.label.trim().is_empty() {
                        bail!(
                            "question '{}' option '{}' must have a non-empty label",
                            self.id,
                            opt.value
                        );
                    }
                    if !seen.insert(opt.value.as_str()) {
                        bail!(
                            "question '{}' contains duplicate option value '{}'",
                            self.id,
                            opt.value
                        );
                    }
                }
            }
            QuestionKind::FreeText => {
                if !self.options.is_empty() {
                    bail!(
                        "question '{}' is free_text and must not define options",
                        self.id
                    );
                }
            }
        }

        Ok(())
    }
}

/// Snapshot of a predefined option chosen by the human.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SelectedOption {
    pub value: String,
    #[serde(default)]
    pub label: String,
}

/// The human's response to one [`Question`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Answer {
    pub question_id: String,

    /// Predefined options selected by the human.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected: Vec<SelectedOption>,

    /// Free-form notes, custom answer, or extra context. Always allowed on any question kind,
    /// either alongside selected options or instead of them.
    #[serde(
        default,
        alias = "guidance",
        alias = "note",
        skip_serializing_if = "Option::is_none"
    )]
    pub notes: Option<String>,

    /// Explicit indication that the user skipped this question.
    #[serde(default, skip_serializing_if = "is_false")]
    pub skipped: bool,
}

/// Complete response attached to an answered or dismissed [`QuestionRequest`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Response {
    #[serde(default)]
    pub answers: Vec<Answer>,

    /// Optional top-level notes applying to the entire question request.
    #[serde(
        default,
        alias = "guidance",
        alias = "note",
        skip_serializing_if = "Option::is_none"
    )]
    pub notes: Option<String>,

    /// Optional responder identity (e.g. "human").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<String>,
}

/// Top-level JSONL record persisted in `active.jsonl` and `history.jsonl`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QuestionRequest {
    pub version: u8,
    pub id: String,
    pub status: RequestStatus,
    /// Monotonically incremented whenever a response is recorded or modified (0 while pending).
    pub revision: u64,
    pub agent: AgentInfo,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    pub questions: Vec<Question>,
    #[serde(default = "default_metadata")]
    pub metadata: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<Response>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<DateTime<Utc>>,
}

impl QuestionRequest {
    pub fn validate(&self) -> Result<()> {
        if self.subject.trim().is_empty() {
            bail!("subject must not be empty");
        }
        if self.agent.id.trim().is_empty() {
            bail!("agent.id must not be empty");
        }
        if self.questions.is_empty() {
            bail!("at least one question is required");
        }
        if !self.metadata.is_object() {
            bail!("metadata must be a JSON object");
        }

        let mut seen_ids = HashSet::new();
        for question in &self.questions {
            question.validate()?;
            if !seen_ids.insert(question.id.as_str()) {
                bail!("duplicate question id '{}'", question.id);
            }
        }
        Ok(())
    }

    /// Validate and normalize a [`Response`] against this request's question schema.
    ///
    /// Rules enforced:
    /// - Every `answer.question_id` must match a defined question (no unknown or duplicate IDs).
    /// - `single_select`: at most 1 selected option; every value must exist in `question.options`.
    ///   Selecting 0 options is allowed when `notes` is provided or `skipped` is true.
    /// - `multi_select`: every selected value must exist in `question.options` and be unique.
    ///   Selecting 0 options is allowed when `notes` is provided or `skipped` is true.
    /// - `free_text`: `selected` must be empty; free-form text goes in `notes`.
    /// - `notes` is always allowed on any question kind, alongside or instead of options.
    /// - `skipped: true` cannot be combined with `selected` or `notes`.
    /// - Unless top-level `response.notes` is provided, every question must be answered or skipped.
    pub fn validate_response(&self, response: &Response) -> Result<Response> {
        let questions_by_id: HashMap<&str, &Question> =
            self.questions.iter().map(|q| (q.id.as_str(), q)).collect();

        let top_notes = trim_non_empty(response.notes.clone());
        let answered_by = trim_non_empty(response.answered_by.clone());

        let mut normalized_by_id: HashMap<&str, Answer> = HashMap::new();

        for raw_answer in &response.answers {
            let Some(question) = questions_by_id.get(raw_answer.question_id.as_str()) else {
                let valid: Vec<&str> = self.questions.iter().map(|q| q.id.as_str()).collect();
                bail!(
                    "unknown question_id '{}'; valid questions: {}",
                    raw_answer.question_id,
                    valid.join(", ")
                );
            };

            if normalized_by_id.contains_key(question.id.as_str()) {
                bail!("duplicate answer for question '{}'", question.id);
            }

            let notes = trim_non_empty(raw_answer.notes.clone());

            if raw_answer.skipped && (!raw_answer.selected.is_empty() || notes.is_some()) {
                bail!(
                    "question '{}' cannot be marked skipped when selections or notes are provided",
                    question.id
                );
            }

            let mut normalized_selected = Vec::with_capacity(raw_answer.selected.len());

            match question.kind {
                QuestionKind::FreeText => {
                    if !raw_answer.selected.is_empty() {
                        bail!(
                            "question '{}' is free_text and does not accept option selections; pass notes instead",
                            question.id
                        );
                    }
                }
                QuestionKind::SingleSelect | QuestionKind::MultiSelect => {
                    if question.kind == QuestionKind::SingleSelect && raw_answer.selected.len() > 1
                    {
                        bail!(
                            "question '{}' is single_select and accepts at most one option, got {}",
                            question.id,
                            raw_answer.selected.len()
                        );
                    }

                    let mut seen_values = HashSet::new();
                    for sel in &raw_answer.selected {
                        let Some(defined) = question.options.iter().find(|o| o.value == sel.value)
                        else {
                            let valid: Vec<&str> =
                                question.options.iter().map(|o| o.value.as_str()).collect();
                            bail!(
                                "unknown option '{}' for question '{}'; valid options: {}",
                                sel.value,
                                question.id,
                                valid.join(", ")
                            );
                        };
                        if !seen_values.insert(defined.value.as_str()) {
                            bail!(
                                "duplicate option '{}' selected for question '{}'",
                                defined.value,
                                question.id
                            );
                        }
                        normalized_selected.push(SelectedOption {
                            value: defined.value.clone(),
                            label: defined.label.clone(),
                        });
                    }
                }
            }

            if !raw_answer.skipped && normalized_selected.is_empty() && notes.is_none() {
                bail!(
                    "question '{}' requires at least one selection, notes, or skipped=true",
                    question.id
                );
            }

            normalized_by_id.insert(
                question.id.as_str(),
                Answer {
                    question_id: question.id.clone(),
                    selected: normalized_selected,
                    notes,
                    skipped: raw_answer.skipped,
                },
            );
        }

        if top_notes.is_none() {
            for question in &self.questions {
                if !normalized_by_id.contains_key(question.id.as_str()) {
                    bail!(
                        "question '{}' requires a selection, notes, or --skip",
                        question.id
                    );
                }
            }
        }

        // Preserve the canonical question ordering in the persisted response.
        let mut ordered_answers = Vec::with_capacity(normalized_by_id.len());
        for question in &self.questions {
            if let Some(answer) = normalized_by_id.remove(question.id.as_str()) {
                ordered_answers.push(answer);
            }
        }

        Ok(Response {
            answers: ordered_answers,
            notes: top_notes,
            answered_by,
        })
    }
}

// ── Flexible JSON input deserialization for `ask` ───────────────────────────

/// Accepts either a single value or an array of values in JSON input.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<T> OneOrMany<T> {
    pub fn into_vec(self) -> Vec<T> {
        match self {
            Self::One(item) => vec![item],
            Self::Many(items) => items,
        }
    }
}

/// Option input supporting either plain string shorthand (`"Red"`) or structured object.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum OptionInput {
    Shorthand(String),
    Detailed {
        label: String,
        #[serde(default)]
        value: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        recommended: bool,
    },
}

impl OptionInput {
    pub fn into_option(self) -> QuestionOption {
        match self {
            Self::Shorthand(text) => {
                let trimmed = text.trim().to_string();
                QuestionOption {
                    value: trimmed.clone(),
                    label: trimmed,
                    description: None,
                    recommended: false,
                }
            }
            Self::Detailed {
                label,
                value,
                description,
                recommended,
            } => {
                let label = label.trim().to_string();
                let value = trim_non_empty(value).unwrap_or_else(|| label.clone());
                QuestionOption {
                    value,
                    label,
                    description: trim_non_empty(description),
                    recommended,
                }
            }
        }
    }
}

/// Question input accepting either `prompt` or `question`, and either `kind` or `multi`.
#[derive(Debug, Clone, Deserialize)]
pub struct QuestionInput {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(alias = "question")]
    pub prompt: String,
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub kind: Option<QuestionKind>,
    #[serde(default)]
    pub multi: Option<bool>,
    #[serde(default)]
    pub options: Vec<OptionInput>,
}

impl QuestionInput {
    pub fn into_question(self) -> Result<Question> {
        let options: Vec<QuestionOption> = self
            .options
            .into_iter()
            .map(OptionInput::into_option)
            .collect();

        let kind = match (self.kind, self.multi) {
            (Some(kind), Some(multi)) => match (kind, multi) {
                (QuestionKind::SingleSelect, true) => bail!(
                    "question '{}' specifies conflicting kind='single_select' and multi=true",
                    self.id
                ),
                (QuestionKind::MultiSelect, false) => bail!(
                    "question '{}' specifies conflicting kind='multi_select' and multi=false",
                    self.id
                ),
                (QuestionKind::FreeText, _) => bail!(
                    "question '{}' specifies kind='free_text' with multi={}",
                    self.id,
                    multi
                ),
                _ => kind,
            },
            (Some(kind), None) => kind,
            (None, Some(false)) => {
                if options.is_empty() {
                    QuestionKind::FreeText
                } else {
                    QuestionKind::SingleSelect
                }
            }
            (None, Some(true)) => {
                if options.is_empty() {
                    bail!(
                        "question '{}' has multi=true but provides no options",
                        self.id
                    );
                }
                QuestionKind::MultiSelect
            }
            (None, None) => {
                if options.is_empty() {
                    QuestionKind::FreeText
                } else {
                    QuestionKind::MultiSelect
                }
            }
        };

        let question = Question {
            id: self.id.trim().to_string(),
            label: trim_non_empty(self.label),
            prompt: self.prompt.trim().to_string(),
            context: trim_non_empty(self.context),
            kind,
            options,
        };
        question.validate()?;
        Ok(question)
    }
}

/// Top-level JSON input specification for `agent-question ask --input`.
#[derive(Debug, Clone, Deserialize)]
pub struct RequestInput {
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub context: Option<String>,
    pub questions: OneOrMany<QuestionInput>,
    #[serde(default = "default_metadata")]
    pub metadata: serde_json::Value,
}

/// Validated specification ready to be persisted as a [`QuestionRequest`].
#[derive(Debug, Clone)]
pub struct NewRequestSpec {
    pub subject: String,
    pub context: Option<String>,
    pub questions: Vec<Question>,
    pub metadata: serde_json::Value,
}

impl RequestInput {
    pub fn into_spec(self) -> Result<NewRequestSpec> {
        if !self.metadata.is_object() {
            bail!("metadata must be a JSON object");
        }
        let raw_questions = self.questions.into_vec();
        if raw_questions.is_empty() {
            bail!("at least one question is required");
        }
        let mut questions = Vec::with_capacity(raw_questions.len());
        let mut seen_ids = HashSet::new();
        for q_in in raw_questions {
            let question = q_in.into_question()?;
            if !seen_ids.insert(question.id.clone()) {
                bail!("duplicate question id '{}'", question.id);
            }
            questions.push(question);
        }

        let subject = trim_non_empty(self.subject).unwrap_or_else(|| derive_subject(&questions[0]));

        Ok(NewRequestSpec {
            subject,
            context: trim_non_empty(self.context),
            questions,
            metadata: self.metadata,
        })
    }
}

/// Derive a clean default subject from the first question when none was supplied.
pub fn derive_subject(first: &Question) -> String {
    let first_line = first
        .prompt
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(first.prompt.as_str())
        .trim();
    const MAX_CHARS: usize = 80;
    if first_line.chars().count() <= MAX_CHARS {
        return first_line.to_string();
    }
    let truncated: String = first_line.chars().take(MAX_CHARS - 1).collect();
    format!("{}…", truncated.trim_end())
}

/// Flexible answer JSON input allowing `selected` as either strings (`["fast"]`) or objects (`[{"value":"fast"}]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum SelectedInput {
    Value(String),
    Detailed {
        value: String,
        #[serde(default)]
        label: Option<String>,
    },
}

impl SelectedInput {
    fn into_selected(self) -> SelectedOption {
        match self {
            Self::Value(value) => SelectedOption {
                label: String::new(),
                value,
            },
            Self::Detailed { value, label } => SelectedOption {
                value,
                label: label.unwrap_or_default(),
            },
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct AnswerInput {
    pub question_id: String,
    #[serde(default)]
    pub selected: Vec<SelectedInput>,
    #[serde(default, alias = "guidance", alias = "note")]
    pub notes: Option<String>,
    #[serde(default)]
    pub skipped: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResponseInput {
    #[serde(default)]
    pub answers: Vec<AnswerInput>,
    #[serde(default, alias = "guidance", alias = "note")]
    pub notes: Option<String>,
    #[serde(default)]
    pub answered_by: Option<String>,
}

impl ResponseInput {
    pub fn into_response(self) -> Response {
        Response {
            answers: self
                .answers
                .into_iter()
                .map(|a| Answer {
                    question_id: a.question_id,
                    selected: a
                        .selected
                        .into_iter()
                        .map(SelectedInput::into_selected)
                        .collect(),
                    notes: a.notes,
                    skipped: a.skipped,
                })
                .collect(),
            notes: self.notes,
            answered_by: self.answered_by,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_request() -> QuestionRequest {
        let now = Utc::now();
        QuestionRequest {
            version: SCHEMA_VERSION,
            id: "01JQ0000000000000000000001".to_string(),
            status: RequestStatus::Pending,
            revision: 0,
            agent: AgentInfo {
                id: "peziza-humber-lighthouse".to_string(),
                session_id: Some("sess-1".to_string()),
                name: Some("Peziza Humber of Lighthouse".to_string()),
                slug: Some("peziza-humber-lighthouse".to_string()),
                session_file: None,
                cwd: None,
            },
            subject: "Deploy approach".to_string(),
            context: Some("Need to roll out v2.".to_string()),
            questions: vec![
                Question {
                    id: "strategy".to_string(),
                    label: Some("Strategy".to_string()),
                    prompt: "Which rollout strategy?".to_string(),
                    context: None,
                    kind: QuestionKind::SingleSelect,
                    options: vec![
                        QuestionOption {
                            value: "canary".to_string(),
                            label: "Canary".to_string(),
                            description: Some("5% traffic first".to_string()),
                            recommended: true,
                        },
                        QuestionOption {
                            value: "direct".to_string(),
                            label: "Direct".to_string(),
                            description: None,
                            recommended: false,
                        },
                    ],
                },
                Question {
                    id: "checks".to_string(),
                    label: Some("Checks".to_string()),
                    prompt: "Which checks should block release?".to_string(),
                    context: None,
                    kind: QuestionKind::MultiSelect,
                    options: vec![
                        QuestionOption {
                            value: "lint".to_string(),
                            label: "Lint".to_string(),
                            description: None,
                            recommended: false,
                        },
                        QuestionOption {
                            value: "e2e".to_string(),
                            label: "End-to-end".to_string(),
                            description: None,
                            recommended: true,
                        },
                    ],
                },
                Question {
                    id: "notes".to_string(),
                    label: Some("Notes".to_string()),
                    prompt: "Any release notes?".to_string(),
                    context: None,
                    kind: QuestionKind::FreeText,
                    options: vec![],
                },
            ],
            metadata: json!({"source": "test"}),
            response: None,
            created_at: now,
            updated_at: now,
            answered_at: None,
        }
    }

    #[test]
    fn single_select_allows_option_plus_notes() {
        let req = sample_request();
        let resp = Response {
            answers: vec![
                Answer {
                    question_id: "strategy".to_string(),
                    selected: vec![SelectedOption {
                        value: "canary".to_string(),
                        label: String::new(),
                    }],
                    notes: Some("Start at 1% instead of 5%".to_string()),
                    skipped: false,
                },
                Answer {
                    question_id: "checks".to_string(),
                    selected: vec![
                        SelectedOption {
                            value: "lint".to_string(),
                            label: String::new(),
                        },
                        SelectedOption {
                            value: "e2e".to_string(),
                            label: String::new(),
                        },
                    ],
                    notes: None,
                    skipped: false,
                },
                Answer {
                    question_id: "notes".to_string(),
                    selected: vec![],
                    notes: Some("Mention the XDG migration.".to_string()),
                    skipped: false,
                },
            ],
            notes: None,
            answered_by: Some("human".to_string()),
        };

        let validated = req.validate_response(&resp).unwrap();
        assert_eq!(validated.answers[0].selected[0].label, "Canary");
        assert_eq!(
            validated.answers[0].notes.as_deref(),
            Some("Start at 1% instead of 5%")
        );
        assert_eq!(validated.answers[1].selected.len(), 2);
        assert_eq!(validated.answers[1].selected[1].label, "End-to-end");
    }

    #[test]
    fn single_select_allows_notes_only_override() {
        let req = sample_request();
        let resp = Response {
            answers: vec![
                Answer {
                    question_id: "strategy".to_string(),
                    selected: vec![],
                    notes: Some("Neither — use blue/green instead.".to_string()),
                    skipped: false,
                },
                Answer {
                    question_id: "checks".to_string(),
                    selected: vec![],
                    notes: None,
                    skipped: true,
                },
                Answer {
                    question_id: "notes".to_string(),
                    selected: vec![],
                    notes: None,
                    skipped: true,
                },
            ],
            notes: None,
            answered_by: None,
        };

        let validated = req.validate_response(&resp).unwrap();
        assert!(validated.answers[0].selected.is_empty());
        assert_eq!(
            validated.answers[0].notes.as_deref(),
            Some("Neither — use blue/green instead.")
        );
        assert!(validated.answers[1].skipped);
    }

    #[test]
    fn single_select_rejects_multiple_selections() {
        let req = sample_request();
        let resp = Response {
            answers: vec![Answer {
                question_id: "strategy".to_string(),
                selected: vec![
                    SelectedOption {
                        value: "canary".to_string(),
                        label: String::new(),
                    },
                    SelectedOption {
                        value: "direct".to_string(),
                        label: String::new(),
                    },
                ],
                notes: None,
                skipped: false,
            }],
            notes: Some("overall".to_string()),
            answered_by: None,
        };

        let err = req.validate_response(&resp).unwrap_err();
        assert!(err.to_string().contains("at most one option"));
    }

    #[test]
    fn rejects_unknown_option_and_free_text_selection() {
        let req = sample_request();
        let bad_option = Response {
            answers: vec![Answer {
                question_id: "strategy".to_string(),
                selected: vec![SelectedOption {
                    value: "bogus".to_string(),
                    label: String::new(),
                }],
                notes: None,
                skipped: false,
            }],
            notes: Some("override".to_string()),
            answered_by: None,
        };
        assert!(req
            .validate_response(&bad_option)
            .unwrap_err()
            .to_string()
            .contains("unknown option 'bogus'"));

        let bad_free = Response {
            answers: vec![Answer {
                question_id: "notes".to_string(),
                selected: vec![SelectedOption {
                    value: "anything".to_string(),
                    label: String::new(),
                }],
                notes: None,
                skipped: false,
            }],
            notes: Some("override".to_string()),
            answered_by: None,
        };
        assert!(req
            .validate_response(&bad_free)
            .unwrap_err()
            .to_string()
            .contains("free_text"));
    }

    #[test]
    fn overall_notes_can_override_whole_request() {
        let req = sample_request();
        let resp = Response {
            answers: vec![],
            notes: Some("Hold off on deploying today; wait until Monday.".to_string()),
            answered_by: None,
        };
        let validated = req.validate_response(&resp).unwrap();
        assert!(validated.answers.is_empty());
        assert_eq!(
            validated.notes.as_deref(),
            Some("Hold off on deploying today; wait until Monday.")
        );
    }

    #[test]
    fn request_input_supports_pi_ask_shape() {
        let raw = json!({
            "questions": {
                "id": "color",
                "label": "Color",
                "question": "Pick a color",
                "multi": false,
                "options": [
                    "Red",
                    { "label": "Blue", "value": "blue", "description": "Calm", "recommended": true }
                ]
            }
        });
        let input: RequestInput = serde_json::from_value(raw).unwrap();
        let spec = input.into_spec().unwrap();
        assert_eq!(spec.subject, "Pick a color");
        assert_eq!(spec.questions.len(), 1);
        assert_eq!(spec.questions[0].kind, QuestionKind::SingleSelect);
        assert_eq!(spec.questions[0].options[0].value, "Red");
        assert_eq!(spec.questions[0].options[1].value, "blue");
        assert!(spec.questions[0].options[1].recommended);
    }
}

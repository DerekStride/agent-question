use std::collections::{HashMap, HashSet};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::{
    schema::{Answer, Question, QuestionKind, QuestionRequest, Response, SelectedOption},
    store::Store,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Active,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    List,
    Workspace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    EditingNotes { buffer: TextBuffer },
    EditingOverallNotes { buffer: TextBuffer },
    ConfirmDismiss { request_id: String, subject: String },
    Help,
}

/// UTF-8 safe text editor buffer with cursor navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextBuffer {
    chars: Vec<char>,
    cursor: usize,
}

impl TextBuffer {
    pub fn from_text(text: &str) -> Self {
        let chars: Vec<char> = text.chars().collect();
        let cursor = chars.len();
        Self { chars, cursor }
    }

    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        match (key.code, key.modifiers) {
            (KeyCode::Left, _) => {
                self.cursor = self.cursor.saturating_sub(1);
            }
            (KeyCode::Right, _) => {
                if self.cursor < self.chars.len() {
                    self.cursor += 1;
                }
            }
            (KeyCode::Home, _) | (KeyCode::Char('a'), KeyModifiers::CONTROL) => {
                self.cursor = 0;
            }
            (KeyCode::End, _) | (KeyCode::Char('e'), KeyModifiers::CONTROL) => {
                self.cursor = self.chars.len();
            }
            (KeyCode::Backspace, _) => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.chars.remove(self.cursor);
                }
            }
            (KeyCode::Delete, _) => {
                if self.cursor < self.chars.len() {
                    self.chars.remove(self.cursor);
                }
            }
            (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
                self.chars.drain(0..self.cursor);
                self.cursor = 0;
            }
            (KeyCode::Char('w'), KeyModifiers::CONTROL) => {
                let mut idx = self.cursor;
                while idx > 0 && self.chars[idx - 1].is_whitespace() {
                    idx -= 1;
                }
                while idx > 0 && !self.chars[idx - 1].is_whitespace() {
                    idx -= 1;
                }
                self.chars.drain(idx..self.cursor);
                self.cursor = idx;
            }
            (KeyCode::Char(c), mods)
                if !mods.contains(KeyModifiers::CONTROL) && !mods.contains(KeyModifiers::ALT) =>
            {
                self.chars.insert(self.cursor, c);
                self.cursor += 1;
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftAnswer {
    pub selected: Vec<String>,
    pub notes: String,
    pub skipped: bool,
    pub focused_row: usize,
}

impl DraftAnswer {
    fn for_question(question: &Question, existing: Option<&Answer>) -> Self {
        let initial_row = question.recommended_index().unwrap_or(0);
        if let Some(answer) = existing {
            Self {
                selected: answer.selected.iter().map(|s| s.value.clone()).collect(),
                notes: answer.notes.clone().unwrap_or_default(),
                skipped: answer.skipped,
                focused_row: initial_row,
            }
        } else {
            Self {
                selected: Vec::new(),
                notes: String::new(),
                skipped: false,
                focused_row: initial_row,
            }
        }
    }

    pub fn is_answered(&self) -> bool {
        !self.selected.is_empty() || !self.notes.trim().is_empty()
    }

    pub fn status_symbol(&self) -> &'static str {
        if self.skipped {
            "↷"
        } else if self.is_answered() {
            "✓"
        } else {
            "○"
        }
    }
}

#[derive(Debug, Clone)]
pub struct DraftRequest {
    pub revision: u64,
    /// `0..questions.len()` are individual question tabs; `questions.len()` is the Submit summary tab.
    pub active_tab: usize,
    pub answers: Vec<DraftAnswer>,
    pub overall_notes: String,
    pub dirty: bool,
}

impl DraftRequest {
    pub fn from_request(req: &QuestionRequest) -> Self {
        let existing_by_id: HashMap<&str, &Answer> = req
            .response
            .as_ref()
            .map(|r| {
                r.answers
                    .iter()
                    .map(|a| (a.question_id.as_str(), a))
                    .collect()
            })
            .unwrap_or_default();

        let answers = req
            .questions
            .iter()
            .map(|q| DraftAnswer::for_question(q, existing_by_id.get(q.id.as_str()).copied()))
            .collect();

        let overall_notes = req
            .response
            .as_ref()
            .and_then(|r| r.notes.clone())
            .unwrap_or_default();

        Self {
            revision: req.revision,
            active_tab: 0,
            answers,
            overall_notes,
            dirty: false,
        }
    }

    pub fn is_on_submit_tab(&self, req: &QuestionRequest) -> bool {
        self.active_tab >= req.questions.len()
    }

    pub fn first_unanswered_index(&self) -> Option<usize> {
        if !self.overall_notes.trim().is_empty() {
            return None;
        }
        self.answers
            .iter()
            .position(|a| !a.is_answered() && !a.skipped)
    }

    pub fn is_ready_to_submit(&self) -> bool {
        self.first_unanswered_index().is_none()
    }

    pub fn to_response(&self, req: &QuestionRequest) -> Response {
        let mut answers = Vec::new();
        for (question, draft) in req.questions.iter().zip(self.answers.iter()) {
            let notes = {
                let trimmed = draft.notes.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            };

            if draft.skipped {
                answers.push(Answer {
                    question_id: question.id.clone(),
                    selected: Vec::new(),
                    notes: None,
                    skipped: true,
                });
            } else if !draft.selected.is_empty() || notes.is_some() {
                answers.push(Answer {
                    question_id: question.id.clone(),
                    selected: draft
                        .selected
                        .iter()
                        .map(|value| SelectedOption {
                            value: value.clone(),
                            label: String::new(),
                        })
                        .collect(),
                    notes,
                    skipped: false,
                });
            }
        }

        let overall_notes = {
            let trimmed = self.overall_notes.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        };

        Response {
            answers,
            notes: overall_notes,
            answered_by: Some("human".to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub kind: ToastKind,
    pub message: String,
}

pub struct App {
    pub view: ViewMode,
    pub focus: FocusPane,
    pub input_mode: InputMode,
    pub active: Vec<QuestionRequest>,
    pub history: Vec<QuestionRequest>,
    pub selected_active_id: Option<String>,
    pub selected_history_id: Option<String>,
    pub drafts: HashMap<String, DraftRequest>,
    pub toast: Option<Toast>,
    pub should_quit: bool,
    pub state_dir_display: String,
}

impl App {
    /// Load queue state without starting a terminal, watcher or event loop.
    pub fn from_store(store: &Store, initial_view: ViewMode) -> anyhow::Result<Self> {
        let (active, history) = store.snapshot()?;
        Ok(Self::new(
            active,
            history,
            initial_view,
            super::display_path(store.dir()),
        ))
    }

    pub fn new(
        active: Vec<QuestionRequest>,
        history: Vec<QuestionRequest>,
        initial_view: ViewMode,
        state_dir_display: String,
    ) -> Self {
        let mut app = Self {
            view: initial_view,
            focus: FocusPane::Workspace,
            input_mode: InputMode::Normal,
            active: Vec::new(),
            history: Vec::new(),
            selected_active_id: None,
            selected_history_id: None,
            drafts: HashMap::new(),
            toast: None,
            should_quit: false,
            state_dir_display,
        };
        app.apply_snapshot(active, history, false);
        app
    }

    /// Replace snapshots after reading disk while preserving in-progress drafts for unchanged records.
    pub fn apply_snapshot(
        &mut self,
        active: Vec<QuestionRequest>,
        mut history: Vec<QuestionRequest>,
        external_reload: bool,
    ) {
        // Active stays FIFO (oldest first); History shows newest updated first.
        history.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.id.cmp(&a.id))
        });

        let mut all_revisions: HashMap<String, u64> = HashMap::new();
        for req in &active {
            all_revisions.insert(req.id.clone(), req.revision);
        }
        for req in &history {
            all_revisions.insert(req.id.clone(), req.revision);
        }

        let current_selected_id = self.selected_id().map(ToOwned::to_owned);
        let mut externally_changed_current = false;

        // Prune drafts for removed items or externally modified revisions.
        let mut to_remove = Vec::new();
        for (id, draft) in &self.drafts {
            match all_revisions.get(id) {
                Some(&rev) if rev == draft.revision => {}
                Some(_) => {
                    if current_selected_id.as_deref() == Some(id.as_str()) {
                        externally_changed_current = true;
                    }
                    to_remove.push(id.clone());
                }
                None => {
                    to_remove.push(id.clone());
                }
            }
        }
        for id in to_remove {
            self.drafts.remove(&id);
        }

        let prev_active_ids: HashSet<&str> = self.active.iter().map(|r| r.id.as_str()).collect();
        let new_pending_count = active
            .iter()
            .filter(|r| !prev_active_ids.contains(r.id.as_str()))
            .count();

        self.active = active;
        self.history = history;

        // Maintain selection if still present, otherwise pick first item.
        if self
            .selected_active_id
            .as_ref()
            .is_none_or(|id| !self.active.iter().any(|r| &r.id == id))
        {
            self.selected_active_id = self.active.first().map(|r| r.id.clone());
        }
        if self
            .selected_history_id
            .as_ref()
            .is_none_or(|id| !self.history.iter().any(|r| &r.id == id))
        {
            self.selected_history_id = self.history.first().map(|r| r.id.clone());
        }

        self.ensure_current_draft();

        if external_reload {
            if externally_changed_current {
                self.set_toast(
                    ToastKind::Info,
                    "Reloaded — selected item changed externally",
                );
                if matches!(
                    self.input_mode,
                    InputMode::EditingNotes { .. }
                        | InputMode::EditingOverallNotes { .. }
                        | InputMode::ConfirmDismiss { .. }
                ) {
                    self.input_mode = InputMode::Normal;
                }
            } else if new_pending_count > 0 {
                let noun = if new_pending_count == 1 {
                    "question"
                } else {
                    "questions"
                };
                self.set_toast(
                    ToastKind::Info,
                    format!("{new_pending_count} new {noun} arrived"),
                );
            }
        }
    }

    pub fn current_list(&self) -> &[QuestionRequest] {
        match self.view {
            ViewMode::Active => &self.active,
            ViewMode::History => &self.history,
        }
    }

    pub fn selected_id(&self) -> Option<&str> {
        match self.view {
            ViewMode::Active => self.selected_active_id.as_deref(),
            ViewMode::History => self.selected_history_id.as_deref(),
        }
    }

    pub fn selected_index(&self) -> Option<usize> {
        let id = self.selected_id()?;
        self.current_list().iter().position(|r| r.id == id)
    }

    pub fn selected_request(&self) -> Option<&QuestionRequest> {
        let idx = self.selected_index()?;
        self.current_list().get(idx)
    }

    pub fn current_draft(&self) -> Option<&DraftRequest> {
        let id = self.selected_id()?;
        self.drafts.get(id)
    }

    fn ensure_current_draft(&mut self) {
        if let Some(req) = self.selected_request().cloned() {
            self.drafts
                .entry(req.id.clone())
                .or_insert_with(|| DraftRequest::from_request(&req));
        }
    }

    fn set_selected_index(&mut self, index: usize) {
        let list = self.current_list();
        let next_id = list.get(index).map(|r| r.id.clone());
        match self.view {
            ViewMode::Active => self.selected_active_id = next_id,
            ViewMode::History => self.selected_history_id = next_id,
        }
        self.ensure_current_draft();
    }

    pub fn set_toast(&mut self, kind: ToastKind, message: impl Into<String>) {
        self.toast = Some(Toast {
            kind,
            message: message.into(),
        });
    }

    pub fn handle_key(&mut self, key: KeyEvent, store: &Store) {
        // Always allow Ctrl+C to quit immediately.
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.should_quit = true;
            return;
        }

        match &mut self.input_mode {
            InputMode::Help => {
                if matches!(
                    key.code,
                    KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter
                ) {
                    self.input_mode = InputMode::Normal;
                }
                return;
            }
            InputMode::ConfirmDismiss { request_id, .. } => {
                let target_id = request_id.clone();
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                        self.input_mode = InputMode::Normal;
                        self.perform_dismiss(&target_id, store);
                    }
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                        self.input_mode = InputMode::Normal;
                        self.set_toast(ToastKind::Info, "Dismiss cancelled");
                    }
                    _ => {}
                }
                return;
            }
            InputMode::EditingNotes { .. } => {
                self.handle_notes_edit_key(key, false);
                return;
            }
            InputMode::EditingOverallNotes { .. } => {
                self.handle_notes_edit_key(key, true);
                return;
            }
            InputMode::Normal => {}
        }

        // Clear stale toast on next action.
        self.toast = None;

        // Global keys in Normal mode (submitting only happens on the Submit screen).
        match (key.code, key.modifiers) {
            (KeyCode::Char('q'), KeyModifiers::NONE) => {
                self.should_quit = true;
                return;
            }
            (KeyCode::Char('?'), _) => {
                self.input_mode = InputMode::Help;
                return;
            }
            (KeyCode::Char('H'), _) => {
                self.toggle_view();
                return;
            }
            (KeyCode::Char('r'), KeyModifiers::NONE) => {
                self.reload_from_store(store, false);
                self.set_toast(ToastKind::Info, "Reloaded from disk");
                return;
            }
            (KeyCode::Char('J'), _) => {
                self.select_next_request();
                return;
            }
            (KeyCode::Char('K'), _) => {
                self.select_prev_request();
                return;
            }
            _ => {}
        }

        // If current view is empty, nothing else to act on.
        if self.current_list().is_empty() {
            return;
        }

        match self.focus {
            FocusPane::List => self.handle_list_key(key),
            FocusPane::Workspace => self.handle_workspace_key(key, store),
        }
    }

    fn handle_notes_edit_key(&mut self, key: KeyEvent, overall: bool) {
        // Both Enter and Esc save typed text to the draft and exit insert mode (Vim-friendly).
        match key.code {
            KeyCode::Enter | KeyCode::Esc => {
                let mode = std::mem::replace(&mut self.input_mode, InputMode::Normal);
                let text = match mode {
                    InputMode::EditingNotes { buffer }
                    | InputMode::EditingOverallNotes { buffer } => buffer.text(),
                    _ => return,
                };
                self.apply_edited_notes(text, overall);
            }
            _ => match &mut self.input_mode {
                InputMode::EditingNotes { buffer } | InputMode::EditingOverallNotes { buffer } => {
                    buffer.handle_key(key);
                }
                _ => {}
            },
        }
    }

    fn apply_edited_notes(&mut self, text: String, overall: bool) {
        let Some(id) = self.selected_id().map(ToOwned::to_owned) else {
            return;
        };
        let Some(draft) = self.drafts.get_mut(&id) else {
            return;
        };
        if overall {
            if draft.overall_notes != text {
                draft.overall_notes = text;
                draft.dirty = true;
            }
        } else if let Some(answer) = draft.answers.get_mut(draft.active_tab) {
            if answer.notes != text {
                answer.notes = text;
                if !answer.notes.trim().is_empty() {
                    answer.skipped = false;
                }
                draft.dirty = true;
            }
        }
    }

    fn handle_list_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.select_next_request(),
            KeyCode::Up | KeyCode::Char('k') => self.select_prev_request(),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => {
                self.focus = FocusPane::Workspace;
            }
            KeyCode::Char('d') if self.view == ViewMode::Active => {
                self.prompt_dismiss();
            }
            _ => {}
        }
    }

    fn handle_workspace_key(&mut self, key: KeyEvent, store: &Store) {
        let on_submit = self
            .selected_request()
            .zip(self.current_draft())
            .is_some_and(|(req, draft)| draft.is_on_submit_tab(req));

        if on_submit {
            self.handle_submit_tab_key(key, store);
            return;
        }

        match key.code {
            KeyCode::Esc => {
                self.focus = FocusPane::List;
            }
            KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab => self.prev_tab_or_list(),
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => self.next_tab(),
            KeyCode::Down | KeyCode::Char('j') => self.move_row(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_row(-1),
            KeyCode::Char(' ') | KeyCode::Enter => self.activate_focused_row(),
            KeyCode::Char('n') => self.start_editing_notes(false),
            KeyCode::Char('N') => self.start_editing_notes(true),
            KeyCode::Char('s') => self.toggle_skip_current_question(),
            KeyCode::Char('d') if self.view == ViewMode::Active => self.prompt_dismiss(),
            KeyCode::Char(c @ '1'..='9') => {
                let index = (c as usize) - ('1' as usize);
                self.toggle_option_by_index(index);
            }
            _ => {}
        }
    }

    fn handle_submit_tab_key(&mut self, key: KeyEvent, store: &Store) {
        match key.code {
            KeyCode::Esc => {
                self.focus = FocusPane::List;
            }
            KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab => self.prev_tab_or_list(),
            KeyCode::Enter | KeyCode::Char(' ') => self.submit_current(store),
            KeyCode::Char('n') | KeyCode::Char('N') => self.start_editing_notes(true),
            KeyCode::Char('d') if self.view == ViewMode::Active => self.prompt_dismiss(),
            KeyCode::Char(c @ '1'..='9') => {
                let index = (c as usize) - ('1' as usize);
                self.jump_to_question_tab(index);
            }
            _ => {}
        }
    }

    pub fn toggle_view(&mut self) {
        self.view = match self.view {
            ViewMode::Active => ViewMode::History,
            ViewMode::History => ViewMode::Active,
        };
        self.ensure_current_draft();
    }

    pub fn select_next_request(&mut self) {
        let len = self.current_list().len();
        if len == 0 {
            return;
        }
        let next = self.selected_index().map_or(0, |i| (i + 1) % len);
        self.set_selected_index(next);
    }

    pub fn select_prev_request(&mut self) {
        let len = self.current_list().len();
        if len == 0 {
            return;
        }
        let prev = self
            .selected_index()
            .map_or(0, |i| if i == 0 { len - 1 } else { i - 1 });
        self.set_selected_index(prev);
    }

    fn next_tab(&mut self) {
        let Some(req) = self.selected_request().cloned() else {
            return;
        };
        let submit_tab = req.questions.len();
        if let Some(draft) = self.drafts.get_mut(&req.id) {
            if draft.active_tab < submit_tab {
                draft.active_tab += 1;
            }
        }
    }

    fn prev_tab_or_list(&mut self) {
        let Some(req) = self.selected_request().cloned() else {
            return;
        };
        if let Some(draft) = self.drafts.get_mut(&req.id) {
            if draft.active_tab > 0 {
                draft.active_tab -= 1;
            } else {
                // Backing out past the first question returns to the queue list while preserving all progress.
                self.focus = FocusPane::List;
            }
        }
    }

    fn jump_to_question_tab(&mut self, index: usize) {
        let Some(req) = self.selected_request().cloned() else {
            return;
        };
        if index >= req.questions.len() {
            return;
        }
        if let Some(draft) = self.drafts.get_mut(&req.id) {
            draft.active_tab = index;
        }
    }

    /// Number of interactive rows on a question tab:
    /// `[0..options.len())` = predefined options, `options.len()` = notes / response row.
    pub fn row_count(question: &Question) -> usize {
        question.options.len() + 1
    }

    pub fn notes_row_index(question: &Question) -> usize {
        question.options.len()
    }

    fn move_row(&mut self, delta: isize) {
        let Some(req) = self.selected_request().cloned() else {
            return;
        };
        let Some(draft) = self.drafts.get_mut(&req.id) else {
            return;
        };
        let Some(question) = req.questions.get(draft.active_tab) else {
            return;
        };
        let total = Self::row_count(question) as isize;
        if let Some(answer) = draft.answers.get_mut(draft.active_tab) {
            let next = (answer.focused_row as isize + delta).rem_euclid(total);
            answer.focused_row = next as usize;
        }
    }

    fn activate_focused_row(&mut self) {
        let Some(req) = self.selected_request().cloned() else {
            return;
        };
        let Some((tab, focused_row)) = self.drafts.get(&req.id).and_then(|d| {
            d.answers
                .get(d.active_tab)
                .map(|a| (d.active_tab, a.focused_row))
        }) else {
            return;
        };
        let Some(question) = req.questions.get(tab) else {
            return;
        };

        if focused_row < question.options.len() {
            self.toggle_option_by_index(focused_row);
        } else if focused_row == Self::notes_row_index(question) {
            self.start_editing_notes(false);
        }
    }

    fn toggle_option_by_index(&mut self, index: usize) {
        let Some(req) = self.selected_request().cloned() else {
            return;
        };
        let Some(draft) = self.drafts.get_mut(&req.id) else {
            return;
        };
        let Some(question) = req.questions.get(draft.active_tab) else {
            return;
        };
        let Some(option) = question.options.get(index) else {
            return;
        };
        let Some(answer) = draft.answers.get_mut(draft.active_tab) else {
            return;
        };

        answer.focused_row = index;
        answer.skipped = false;

        match question.kind {
            QuestionKind::SingleSelect => {
                if answer.selected.len() == 1 && answer.selected[0] == option.value {
                    answer.selected.clear();
                } else {
                    answer.selected = vec![option.value.clone()];
                }
            }
            QuestionKind::MultiSelect => {
                if let Some(pos) = answer.selected.iter().position(|v| v == &option.value) {
                    answer.selected.remove(pos);
                } else {
                    answer.selected.push(option.value.clone());
                }
            }
            QuestionKind::FreeText => return,
        }
        draft.dirty = true;
    }

    fn toggle_skip_current_question(&mut self) {
        let Some(req) = self.selected_request().cloned() else {
            return;
        };
        let Some(draft) = self.drafts.get_mut(&req.id) else {
            return;
        };
        if let Some(answer) = draft.answers.get_mut(draft.active_tab) {
            answer.skipped = !answer.skipped;
            if answer.skipped {
                answer.selected.clear();
                answer.notes.clear();
            }
            draft.dirty = true;
        }
    }

    fn start_editing_notes(&mut self, overall: bool) {
        let Some(req) = self.selected_request().cloned() else {
            return;
        };
        self.ensure_current_draft();
        let Some(draft) = self.drafts.get(&req.id) else {
            return;
        };

        if overall {
            let current = draft.overall_notes.clone();
            self.input_mode = InputMode::EditingOverallNotes {
                buffer: TextBuffer::from_text(&current),
            };
        } else {
            let current = draft
                .answers
                .get(draft.active_tab)
                .map(|a| a.notes.clone())
                .unwrap_or_default();
            self.input_mode = InputMode::EditingNotes {
                buffer: TextBuffer::from_text(&current),
            };
        }
    }

    fn prompt_dismiss(&mut self) {
        let Some(req) = self.selected_request() else {
            return;
        };
        self.input_mode = InputMode::ConfirmDismiss {
            request_id: req.id.clone(),
            subject: req.subject.clone(),
        };
    }

    fn perform_dismiss(&mut self, id: &str, store: &Store) {
        match store.dismiss(id, None, Some("human".to_string())) {
            Ok(updated) => {
                self.drafts.remove(id);
                self.reload_from_store(store, false);
                self.set_toast(
                    ToastKind::Info,
                    format!("Dismissed {}", short_id(&updated.id)),
                );
            }
            Err(error) => {
                self.set_toast(ToastKind::Error, format!("Dismiss failed: {error}"));
            }
        }
    }

    fn submit_current(&mut self, store: &Store) {
        let Some(req) = self.selected_request().cloned() else {
            return;
        };
        self.ensure_current_draft();
        let Some(draft) = self.drafts.get(&req.id).cloned() else {
            return;
        };

        // Jump straight to the first unanswered question when no overall notes override it.
        if let Some(missing_idx) = draft.first_unanswered_index() {
            if let Some(live_draft) = self.drafts.get_mut(&req.id) {
                live_draft.active_tab = missing_idx;
            }
            let q = &req.questions[missing_idx];
            self.set_toast(
                ToastKind::Error,
                format!(
                    "'{}' needs an answer, notes (n), skip (s), or overall notes (N)",
                    q.short_label()
                ),
            );
            return;
        }

        let response = draft.to_response(&req);
        let was_history = self.view == ViewMode::History;

        match store.answer(&req.id, response) {
            Ok(updated) => {
                self.drafts.remove(&req.id);
                self.reload_from_store(store, false);
                if was_history {
                    self.selected_history_id = Some(updated.id.clone());
                    self.ensure_current_draft();
                    self.set_toast(
                        ToastKind::Success,
                        format!(
                            "Updated {} (rev {})",
                            short_id(&updated.id),
                            updated.revision
                        ),
                    );
                } else {
                    self.set_toast(
                        ToastKind::Success,
                        format!("Answered {}", short_id(&updated.id)),
                    );
                }
            }
            Err(error) => {
                self.set_toast(ToastKind::Error, format!("Cannot submit: {error}"));
            }
        }
    }

    /// Returns true only after applying a complete snapshot.
    pub fn reload_from_store(&mut self, store: &Store, external_reload: bool) -> bool {
        match store.snapshot() {
            Ok((active, history)) => {
                self.apply_snapshot(active, history, external_reload);
                true
            }
            Err(error) => {
                self.set_toast(ToastKind::Error, format!("Failed to reload: {error}"));
                false
            }
        }
    }
}

pub fn short_id(id: &str) -> &str {
    if id.len() > 10 {
        &id[..10]
    } else {
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{AgentInfo, NewRequestSpec, QuestionOption, RequestStatus};
    use serde_json::json;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    backend_specs!(super::Store::new, super::Store::sqlite;
        vim_hl_navigation_notes_and_submit_only_from_submit_screen,
        reload_preserves_in_progress_draft_when_new_question_arrives,
    );

    fn make_store(open: fn(std::path::PathBuf) -> Store) -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = open(dir.path().to_path_buf());
        (dir, store)
    }

    fn sample_agent() -> AgentInfo {
        AgentInfo {
            id: "peziza-humber-lighthouse".to_string(),
            session_id: Some("sess-1".to_string()),
            name: Some("Peziza Humber of Lighthouse".to_string()),
            slug: Some("peziza-humber-lighthouse".to_string()),
            session_file: None,
            cwd: Some("/tmp/repo".to_string()),
        }
    }

    fn create_sample(store: &Store, subject: &str) -> QuestionRequest {
        store
            .create(
                NewRequestSpec {
                    subject: subject.to_string(),
                    context: Some("Context text".to_string()),
                    questions: vec![
                        Question {
                            id: "mode".to_string(),
                            label: Some("Mode".to_string()),
                            prompt: "Which mode?".to_string(),
                            context: None,
                            kind: QuestionKind::SingleSelect,
                            options: vec![
                                QuestionOption {
                                    value: "fast".to_string(),
                                    label: "Fast".to_string(),
                                    description: Some("Quick path".to_string()),
                                    recommended: false,
                                },
                                QuestionOption {
                                    value: "safe".to_string(),
                                    label: "Safe".to_string(),
                                    description: Some("Careful path".to_string()),
                                    recommended: true,
                                },
                            ],
                        },
                        Question {
                            id: "tags".to_string(),
                            label: Some("Tags".to_string()),
                            prompt: "Which tags?".to_string(),
                            context: None,
                            kind: QuestionKind::MultiSelect,
                            options: vec![
                                QuestionOption {
                                    value: "ci".to_string(),
                                    label: "CI".to_string(),
                                    description: None,
                                    recommended: false,
                                },
                                QuestionOption {
                                    value: "docs".to_string(),
                                    label: "Docs".to_string(),
                                    description: None,
                                    recommended: false,
                                },
                            ],
                        },
                    ],
                    metadata: json!({}),
                },
                sample_agent(),
            )
            .unwrap()
    }

    fn vim_hl_navigation_notes_and_submit_only_from_submit_screen(
        open: fn(std::path::PathBuf) -> Store,
    ) {
        let (_dir, store) = make_store(open);
        let req1 = create_sample(&store, "Release plan");
        let _req2 = create_sample(&store, "Second request");
        let (active, history) = store.snapshot().unwrap();
        let mut app = App::new(active, history, ViewMode::Active, "~/.local/state".into());

        // Recommended option ("safe" at index 1) should be pre-focused on Q1.
        assert_eq!(app.current_draft().unwrap().answers[0].focused_row, 1);

        // Toggle recommended option with Space, then add notes with 'n' and exit with Esc (keeps text!).
        app.handle_key(key(KeyCode::Char(' ')), &store);
        assert_eq!(
            app.current_draft().unwrap().answers[0].selected,
            vec!["safe".to_string()]
        );

        app.handle_key(key(KeyCode::Char('n')), &store);
        for ch in "double check".chars() {
            app.handle_key(key(KeyCode::Char(ch)), &store);
        }
        app.handle_key(key(KeyCode::Esc), &store);
        assert_eq!(
            app.current_draft().unwrap().answers[0].notes,
            "double check"
        );

        // Press 'h' on tab 0 -> goes back to Queue List while preserving progress!
        app.handle_key(key(KeyCode::Char('h')), &store);
        assert_eq!(app.focus, FocusPane::List);

        // Move down to req2 and back up to req1, re-enter with 'l' -> Q1 progress still intact!
        app.handle_key(key(KeyCode::Char('j')), &store);
        app.handle_key(key(KeyCode::Char('k')), &store);
        app.handle_key(key(KeyCode::Char('l')), &store);
        assert_eq!(app.focus, FocusPane::Workspace);
        assert_eq!(
            app.current_draft().unwrap().answers[0].selected,
            vec!["safe".to_string()]
        );
        assert_eq!(
            app.current_draft().unwrap().answers[0].notes,
            "double check"
        );

        // Advance to Q2 with 'l', select both multi-select options.
        app.handle_key(key(KeyCode::Char('l')), &store);
        assert_eq!(app.current_draft().unwrap().active_tab, 1);
        app.handle_key(key(KeyCode::Char('1')), &store);
        app.handle_key(key(KeyCode::Char('2')), &store);

        // Ctrl+S does NOT submit away from Submit tab (no submit hotkey).
        app.handle_key(ctrl('s'), &store);
        assert_eq!(app.active.len(), 2);

        // Tab still works as complement to h/l.
        app.handle_key(key(KeyCode::Char('h')), &store);
        assert_eq!(app.current_draft().unwrap().active_tab, 0);
        app.handle_key(key(KeyCode::Tab), &store);
        assert_eq!(app.current_draft().unwrap().active_tab, 1);

        // Advance past last question with 'l' -> lands on Submit summary tab (index 2)!
        app.handle_key(key(KeyCode::Char('l')), &store);
        assert_eq!(app.current_draft().unwrap().active_tab, 2);
        assert!(app.current_draft().unwrap().is_on_submit_tab(&req1));

        // Submit from Submit tab with Enter -> moves req1 to history!
        app.handle_key(key(KeyCode::Enter), &store);
        assert_eq!(app.active.len(), 1);
        assert_eq!(app.history.len(), 1);
        assert_eq!(app.history[0].id, req1.id);
        assert_eq!(app.history[0].status, RequestStatus::Answered);
        assert_eq!(app.history[0].revision, 1);

        // Switch to History view with 'H', modify answer to notes-only override, navigate to Submit with 'l', press Enter -> rev 2!
        app.handle_key(key(KeyCode::Char('H')), &store);
        assert_eq!(app.view, ViewMode::History);
        app.handle_key(key(KeyCode::Char('2')), &store); // deselect 'safe'
        assert!(app.current_draft().unwrap().answers[0].selected.is_empty());
        app.handle_key(key(KeyCode::Char('l')), &store); // Q2
        app.handle_key(key(KeyCode::Char('l')), &store); // Submit tab
        app.handle_key(key(KeyCode::Enter), &store);

        let reloaded = store.list_history().unwrap();
        assert_eq!(reloaded[0].revision, 2);
        assert!(reloaded[0].response.as_ref().unwrap().answers[0]
            .selected
            .is_empty());
        assert_eq!(
            reloaded[0].response.as_ref().unwrap().answers[0]
                .notes
                .as_deref(),
            Some("double check")
        );
    }

    fn reload_preserves_in_progress_draft_when_new_question_arrives(
        open: fn(std::path::PathBuf) -> Store,
    ) {
        let (_dir, store) = make_store(open);
        let req1 = create_sample(&store, "First");
        let (active, history) = store.snapshot().unwrap();
        let mut app = App::new(active, history, ViewMode::Active, "~/.local/state".into());

        app.handle_key(key(KeyCode::Char('1')), &store);
        assert_eq!(
            app.current_draft().unwrap().answers[0].selected,
            vec!["fast".to_string()]
        );

        let _req2 = create_sample(&store, "Second");
        app.reload_from_store(&store, true);

        assert_eq!(app.active.len(), 2);
        assert_eq!(app.selected_id(), Some(req1.id.as_str()));
        assert_eq!(
            app.current_draft().unwrap().answers[0].selected,
            vec!["fast".to_string()]
        );
        assert!(app
            .toast
            .as_ref()
            .unwrap()
            .message
            .contains("1 new question"));
    }
}

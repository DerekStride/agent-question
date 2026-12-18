use chrono::{DateTime, Utc};
use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
    Frame,
};

use crate::{
    schema::{Question, QuestionKind, QuestionRequest, RequestStatus},
    tui::app::{short_id, App, DraftRequest, FocusPane, InputMode, ToastKind, ViewMode},
};

// High-contrast Dracula Alucard (light) color palette
const ALUCARD_WHITE: Color = Color::Rgb(0xff, 0xff, 0xff);
const ALUCARD_FG: Color = Color::Rgb(0x1f, 0x1f, 0x1f);
const ALUCARD_SUBTLE: Color = Color::Rgb(0x45, 0x45, 0x45);
const ALUCARD_SELECTION: Color = Color::Rgb(0xe4, 0xe2, 0xee);
const ALUCARD_BORDER: Color = Color::Rgb(0xb8, 0xb4, 0xa4);
const ALUCARD_COMMENT: Color = Color::Rgb(0x5c, 0x57, 0x42);
const ALUCARD_CYAN: Color = Color::Rgb(0x03, 0x6a, 0x96);
const ALUCARD_GREEN: Color = Color::Rgb(0x14, 0x71, 0x0a);
const ALUCARD_ORANGE: Color = Color::Rgb(0xa3, 0x4d, 0x14);
const ALUCARD_PINK: Color = Color::Rgb(0xa3, 0x14, 0x4d);
const ALUCARD_PURPLE: Color = Color::Rgb(0x64, 0x4a, 0xc9);
const ALUCARD_RED: Color = Color::Rgb(0xb5, 0x2b, 0x1d);
const ALUCARD_YELLOW: Color = Color::Rgb(0x7a, 0x60, 0x00);

pub fn render(frame: &mut Frame, app: &App, now: DateTime<Utc>) {
    let chunks = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(5),
        Constraint::Length(2),
    ])
    .split(frame.area());

    render_header(frame, app, chunks[0]);
    render_body(frame, app, now, chunks[1]);
    render_footer(frame, app, chunks[2]);

    match &app.input_mode {
        InputMode::Help => render_help_modal(frame),
        InputMode::ConfirmDismiss {
            request_id,
            subject,
        } => render_dismiss_modal(frame, request_id, subject),
        _ => {}
    }
}

fn render_header(frame: &mut Frame, app: &App, area: Rect) {
    let active_label = format!("Active ({})", app.active.len());
    let history_label = format!("History ({})", app.history.len());

    let active_style = if app.view == ViewMode::Active {
        Style::default()
            .fg(ALUCARD_PINK)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(ALUCARD_COMMENT)
    };
    let history_style = if app.view == ViewMode::History {
        Style::default()
            .fg(ALUCARD_CYAN)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(ALUCARD_COMMENT)
    };

    let mut spans = vec![
        Span::styled(
            " agent-question ",
            Style::default()
                .fg(ALUCARD_PURPLE)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("│ ", Style::default().fg(ALUCARD_BORDER)),
        Span::styled(
            if app.view == ViewMode::Active {
                format!("▸ {active_label}")
            } else {
                format!("  {active_label}")
            },
            active_style,
        ),
        Span::raw("   "),
        Span::styled(
            if app.view == ViewMode::History {
                format!("▸ {history_label}")
            } else {
                format!("  {history_label}")
            },
            history_style,
        ),
    ];

    if let Some(toast) = &app.toast {
        let color = match toast.kind {
            ToastKind::Info => ALUCARD_CYAN,
            ToastKind::Success => ALUCARD_GREEN,
            ToastKind::Error => ALUCARD_RED,
        };
        spans.push(Span::styled("   │ ", Style::default().fg(ALUCARD_BORDER)));
        spans.push(Span::styled(
            toast.message.clone(),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
    } else {
        spans.push(Span::styled("   │ ", Style::default().fg(ALUCARD_BORDER)));
        spans.push(Span::styled(
            format!("watching {}", app.state_dir_display),
            Style::default().fg(ALUCARD_COMMENT),
        ));
    }

    let header = Paragraph::new(Line::from(spans)).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(ALUCARD_BORDER)),
    );
    frame.render_widget(header, area);
}

fn render_body(frame: &mut Frame, app: &App, now: DateTime<Utc>, area: Rect) {
    if app.current_list().is_empty() {
        render_empty_state(frame, app, area);
        return;
    }

    // Two-pane layout on wide screens; single focused pane on narrow screens.
    if area.width >= 84 {
        let panes = Layout::horizontal([Constraint::Percentage(30), Constraint::Percentage(70)])
            .split(area);
        render_queue_list(frame, app, now, panes[0]);
        render_workspace(frame, app, now, panes[1]);
    } else if app.focus == FocusPane::List {
        render_queue_list(frame, app, now, area);
    } else {
        render_workspace(frame, app, now, area);
    }
}

fn render_empty_state(frame: &mut Frame, app: &App, area: Rect) {
    let lines = match app.view {
        ViewMode::Active => {
            let history_hint = if app.history.is_empty() {
                "History is empty.".to_string()
            } else {
                let noun = if app.history.len() == 1 {
                    "entry"
                } else {
                    "entries"
                };
                format!(
                    "Press H to browse or edit {} history {noun}.",
                    app.history.len()
                )
            };
            vec![
                Line::from(""),
                Line::from(Span::styled(
                    "All caught up",
                    Style::default()
                        .fg(ALUCARD_GREEN)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "No pending questions waiting for your attention.",
                    Style::default().fg(ALUCARD_FG),
                )),
                Line::from(Span::styled(
                    format!(
                        "Watching {}/active.jsonl for new questions…",
                        app.state_dir_display
                    ),
                    Style::default().fg(ALUCARD_COMMENT),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    history_hint,
                    Style::default().fg(ALUCARD_CYAN),
                )),
                Line::from(Span::styled(
                    "Press r to reload · ? for help · q to quit",
                    Style::default().fg(ALUCARD_COMMENT),
                )),
            ]
        }
        ViewMode::History => vec![
            Line::from(""),
            Line::from(Span::styled(
                "No history yet",
                Style::default()
                    .fg(ALUCARD_CYAN)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Answered and dismissed questions appear here so you can review or revise them.",
                Style::default().fg(ALUCARD_FG),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Press H to return to Active queue · q to quit",
                Style::default().fg(ALUCARD_COMMENT),
            )),
        ],
    };

    let vertical_pad = area.height.saturating_sub(lines.len() as u16 + 2) / 2;
    let centered = Layout::vertical([
        Constraint::Length(vertical_pad),
        Constraint::Min(lines.len() as u16 + 2),
    ])
    .split(area)[1];

    let empty = Paragraph::new(lines)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(ALUCARD_BORDER)),
        );
    frame.render_widget(empty, centered);
}

fn render_queue_list(frame: &mut Frame, app: &App, now: DateTime<Utc>, area: Rect) {
    let focused = app.focus == FocusPane::List;
    let border_color = if focused {
        ALUCARD_PINK
    } else {
        ALUCARD_BORDER
    };
    let title = match app.view {
        ViewMode::Active => " Pending Queue ",
        ViewMode::History => " History ",
    };

    let items: Vec<ListItem> = app
        .current_list()
        .iter()
        .map(|req| {
            let has_draft_progress = app
                .drafts
                .get(&req.id)
                .is_some_and(|d| d.dirty && req.status == RequestStatus::Pending);

            let status_span = match req.status {
                RequestStatus::Pending if has_draft_progress => {
                    Span::styled("◐ ", Style::default().fg(ALUCARD_PURPLE))
                }
                RequestStatus::Pending => Span::styled("● ", Style::default().fg(ALUCARD_YELLOW)),
                RequestStatus::Answered => Span::styled("✓ ", Style::default().fg(ALUCARD_GREEN)),
                RequestStatus::Dismissed => Span::styled("✕ ", Style::default().fg(ALUCARD_RED)),
            };

            let rev_text = if req.revision > 1 {
                format!(" r{}", req.revision)
            } else {
                String::new()
            };
            let q_count = format!("{}q", req.questions.len());
            let age = format_relative_age(now, req.updated_at);

            let line1 = Line::from(vec![
                status_span,
                Span::styled(
                    req.subject.clone(),
                    Style::default().fg(ALUCARD_FG).add_modifier(Modifier::BOLD),
                ),
            ]);
            let line2 = Line::from(vec![
                Span::raw("  "),
                Span::styled(req.agent.id.clone(), Style::default().fg(ALUCARD_CYAN)),
                Span::styled(
                    format!(" · {q_count}{rev_text} · {age}"),
                    Style::default().fg(ALUCARD_COMMENT),
                ),
            ]);
            ListItem::new(vec![line1, line2])
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .title(Span::styled(
                    title,
                    Style::default()
                        .fg(if focused {
                            ALUCARD_PINK
                        } else {
                            ALUCARD_SUBTLE
                        })
                        .add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(border_color)),
        )
        .highlight_style(
            Style::default()
                .bg(ALUCARD_SELECTION)
                .fg(ALUCARD_FG)
                .add_modifier(Modifier::BOLD),
        );

    let mut state = ListState::default();
    state.select(app.selected_index());
    frame.render_stateful_widget(list, area, &mut state);
}

fn render_workspace(frame: &mut Frame, app: &App, now: DateTime<Utc>, area: Rect) {
    let Some(req) = app.selected_request() else {
        return;
    };
    let Some(draft) = app.current_draft() else {
        return;
    };

    let focused = app.focus == FocusPane::Workspace;
    let border_color = if focused {
        if app.view == ViewMode::History {
            ALUCARD_CYAN
        } else {
            ALUCARD_PURPLE
        }
    } else {
        ALUCARD_BORDER
    };

    let title = if app.view == ViewMode::History {
        format!(
            " {} · {} · rev {} → {} ",
            short_id(&req.id),
            req.status.as_str(),
            req.revision,
            req.revision + 1
        )
    } else {
        format!(" {} · pending ", short_id(&req.id))
    };

    let outer = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(if focused {
                    border_color
                } else {
                    ALUCARD_SUBTLE
                })
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color));
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let has_context = req.context.is_some();
    let header_height = if has_context { 4 } else { 3 };
    let show_overall_bar = !draft.is_on_submit_tab(req)
        && (!draft.overall_notes.is_empty()
            || matches!(app.input_mode, InputMode::EditingOverallNotes { .. }));
    let overall_height = if show_overall_bar { 3 } else { 0 };

    let layout = Layout::vertical([
        Constraint::Length(header_height),
        Constraint::Length(2),
        Constraint::Min(6),
        Constraint::Length(overall_height),
    ])
    .split(inner);

    render_request_meta(frame, req, now, layout[0]);
    render_tabs(frame, req, draft, layout[1]);

    if draft.is_on_submit_tab(req) {
        render_submit_panel(frame, app, req, draft, layout[2]);
    } else if let Some(question) = req.questions.get(draft.active_tab) {
        render_question_panel(frame, app, draft, question, layout[2]);
    }

    if show_overall_bar {
        render_overall_notes(frame, app, draft, layout[3]);
    }
}

fn render_request_meta(frame: &mut Frame, req: &QuestionRequest, now: DateTime<Utc>, area: Rect) {
    let agent_label = req
        .agent
        .name
        .as_deref()
        .map(|name| format!("{name} ({})", req.agent.id))
        .unwrap_or_else(|| req.agent.id.clone());

    let mut meta_spans = vec![
        Span::styled("Agent: ", Style::default().fg(ALUCARD_COMMENT)),
        Span::styled(agent_label, Style::default().fg(ALUCARD_CYAN)),
        Span::styled(
            format!(" · {}", format_relative_age(now, req.created_at)),
            Style::default().fg(ALUCARD_COMMENT),
        ),
    ];
    if let Some(cwd) = &req.agent.cwd {
        meta_spans.push(Span::styled(" · ", Style::default().fg(ALUCARD_COMMENT)));
        meta_spans.push(Span::styled(
            shorten_path(cwd),
            Style::default().fg(ALUCARD_COMMENT),
        ));
    }

    let mut lines = vec![
        Line::from(Span::styled(
            req.subject.clone(),
            Style::default().fg(ALUCARD_FG).add_modifier(Modifier::BOLD),
        )),
        Line::from(meta_spans),
    ];
    if let Some(ctx) = &req.context {
        lines.push(Line::from(vec![
            Span::styled("Context: ", Style::default().fg(ALUCARD_COMMENT)),
            Span::styled(ctx.clone(), Style::default().fg(ALUCARD_SUBTLE)),
        ]));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
}

fn render_tabs(frame: &mut Frame, req: &QuestionRequest, draft: &DraftRequest, area: Rect) {
    let mut spans = Vec::new();
    for (idx, (q, ans)) in req.questions.iter().zip(draft.answers.iter()).enumerate() {
        if idx > 0 {
            spans.push(Span::raw(" "));
        }
        let symbol = ans.status_symbol();
        let sym_color = if ans.skipped {
            ALUCARD_ORANGE
        } else if ans.is_answered() {
            ALUCARD_GREEN
        } else {
            ALUCARD_COMMENT
        };
        let label = format!(" {} {} ", symbol, q.short_label());
        let style = if idx == draft.active_tab {
            Style::default()
                .bg(ALUCARD_SELECTION)
                .fg(ALUCARD_PINK)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(sym_color)
        };
        spans.push(Span::styled(label, style));
    }

    // Final Submit summary tab.
    spans.push(Span::raw(" "));
    let submit_tab_idx = req.questions.len();
    let ready = draft.is_ready_to_submit();
    let submit_label = if ready {
        " ✓ Submit "
    } else {
        " → Submit "
    };
    let submit_style = if draft.active_tab == submit_tab_idx {
        Style::default()
            .bg(if ready { ALUCARD_GREEN } else { ALUCARD_PURPLE })
            .fg(ALUCARD_WHITE)
            .add_modifier(Modifier::BOLD)
    } else if ready {
        Style::default()
            .fg(ALUCARD_GREEN)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(ALUCARD_COMMENT)
    };
    spans.push(Span::styled(submit_label, submit_style));

    let tabs = Paragraph::new(Line::from(spans)).block(
        Block::default()
            .borders(Borders::BOTTOM)
            .border_style(Style::default().fg(ALUCARD_BORDER)),
    );
    frame.render_widget(tabs, area);
}

fn render_question_panel(
    frame: &mut Frame,
    app: &App,
    draft: &DraftRequest,
    question: &Question,
    area: Rect,
) {
    let Some(answer) = draft.answers.get(draft.active_tab) else {
        return;
    };

    let mut lines: Vec<Line> = Vec::new();

    let kind_badge = match question.kind {
        QuestionKind::SingleSelect => "single choice · Space pick · n notes · l next",
        QuestionKind::MultiSelect => "multiple choice · Space toggle · n notes · l next",
        QuestionKind::FreeText => "free text · n or Enter to write · l next",
    };

    lines.push(Line::from(Span::styled(
        question.prompt.clone(),
        Style::default().fg(ALUCARD_FG).add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(Span::styled(
        kind_badge,
        Style::default().fg(ALUCARD_COMMENT),
    )));
    if let Some(ctx) = &question.context {
        lines.push(Line::from(Span::styled(
            ctx.clone(),
            Style::default().fg(ALUCARD_SUBTLE),
        )));
    }
    if answer.skipped {
        lines.push(Line::from(Span::styled(
            "↷ Skipped — press s to unskip, or pick an option / add notes",
            Style::default()
                .fg(ALUCARD_ORANGE)
                .add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::from(""));

    // Options list
    for (idx, opt) in question.options.iter().enumerate() {
        let is_selected = answer.selected.iter().any(|v| v == &opt.value);
        let is_focused = app.focus == FocusPane::Workspace
            && matches!(app.input_mode, InputMode::Normal)
            && answer.focused_row == idx;

        let marker = match question.kind {
            QuestionKind::SingleSelect => {
                if is_selected {
                    "◉"
                } else {
                    "○"
                }
            }
            QuestionKind::MultiSelect => {
                if is_selected {
                    "[x]"
                } else {
                    "[ ]"
                }
            }
            QuestionKind::FreeText => "",
        };

        let num = if idx < 9 {
            format!("{}. ", idx + 1)
        } else {
            "   ".to_string()
        };

        let mut spans = vec![
            Span::styled(
                if is_focused { "▸ " } else { "  " },
                Style::default()
                    .fg(ALUCARD_PINK)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(num, Style::default().fg(ALUCARD_COMMENT)),
            Span::styled(
                format!("{marker} "),
                Style::default().fg(if is_selected {
                    ALUCARD_GREEN
                } else {
                    ALUCARD_SUBTLE
                }),
            ),
            Span::styled(
                opt.label.clone(),
                if is_selected {
                    Style::default()
                        .fg(ALUCARD_GREEN)
                        .add_modifier(Modifier::BOLD)
                } else if is_focused {
                    Style::default().fg(ALUCARD_FG).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(ALUCARD_FG)
                },
            ),
        ];

        if opt.value != opt.label {
            spans.push(Span::styled(
                format!(" ({})", opt.value),
                Style::default().fg(ALUCARD_COMMENT),
            ));
        }

        if opt.recommended {
            spans.push(Span::styled(
                " ★ recommended",
                Style::default()
                    .fg(ALUCARD_YELLOW)
                    .add_modifier(Modifier::BOLD),
            ));
        }

        let mut line = Line::from(spans);
        if is_focused {
            line = line.style(Style::default().bg(ALUCARD_SELECTION));
        }
        lines.push(line);

        if let Some(desc) = &opt.description {
            let desc_color = if is_focused {
                ALUCARD_CYAN
            } else {
                ALUCARD_COMMENT
            };
            lines.push(Line::from(vec![
                Span::raw("       "),
                Span::styled(desc.clone(), Style::default().fg(desc_color)),
            ]));
        }
    }

    if !question.options.is_empty() {
        lines.push(Line::from(""));
    }

    // Notes / custom response row
    let notes_row = App::notes_row_index(question);
    let notes_focused = app.focus == FocusPane::Workspace
        && matches!(app.input_mode, InputMode::Normal)
        && answer.focused_row == notes_row;

    let notes_label = match question.kind {
        QuestionKind::FreeText => "Response: ",
        QuestionKind::SingleSelect | QuestionKind::MultiSelect => "Notes: ",
    };

    match &app.input_mode {
        InputMode::EditingNotes { buffer } => {
            lines.push(render_editing_line(notes_label, buffer));
            lines.push(Line::from(Span::styled(
                "  Enter / Esc save & exit · Ctrl+U clear · Ctrl+W delete word",
                Style::default().fg(ALUCARD_COMMENT),
            )));
        }
        _ => {
            let value_span = if answer.notes.trim().is_empty() {
                Span::styled(
                    "press n or Enter to add notes or a custom answer",
                    Style::default().fg(ALUCARD_COMMENT),
                )
            } else {
                Span::styled(answer.notes.clone(), Style::default().fg(ALUCARD_CYAN))
            };

            let mut line = Line::from(vec![
                Span::styled(
                    if notes_focused { "▸ " } else { "  " },
                    Style::default()
                        .fg(ALUCARD_PINK)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    notes_label,
                    Style::default()
                        .fg(ALUCARD_PURPLE)
                        .add_modifier(Modifier::BOLD),
                ),
                value_span,
            ]);
            if notes_focused {
                line = line.style(Style::default().bg(ALUCARD_SELECTION));
            }
            lines.push(line);
        }
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn render_submit_panel(
    frame: &mut Frame,
    app: &App,
    req: &QuestionRequest,
    draft: &DraftRequest,
    area: Rect,
) {
    let mut lines: Vec<Line> = Vec::new();
    let ready = draft.is_ready_to_submit();

    lines.push(Line::from(Span::styled(
        if app.view == ViewMode::History {
            format!("Review & Save Revision {}", req.revision + 1)
        } else {
            "Review & Submit Answers".to_string()
        },
        Style::default()
            .fg(ALUCARD_PURPLE)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(Span::styled(
        "h back · 1-9 jump to question · n overall notes",
        Style::default().fg(ALUCARD_COMMENT),
    )));
    lines.push(Line::from(""));

    for (idx, (q, ans)) in req.questions.iter().zip(draft.answers.iter()).enumerate() {
        let sym = ans.status_symbol();
        let sym_color = if ans.skipped {
            ALUCARD_ORANGE
        } else if ans.is_answered() {
            ALUCARD_GREEN
        } else if !draft.overall_notes.trim().is_empty() {
            ALUCARD_COMMENT
        } else {
            ALUCARD_RED
        };

        lines.push(Line::from(vec![
            Span::styled(
                format!("{}. {sym} ", idx + 1),
                Style::default().fg(sym_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                q.short_label().to_string(),
                Style::default().fg(ALUCARD_FG).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" — {}", q.prompt),
                Style::default().fg(ALUCARD_SUBTLE),
            ),
        ]));

        if ans.skipped {
            lines.push(Line::from(vec![
                Span::raw("     "),
                Span::styled("Skipped", Style::default().fg(ALUCARD_ORANGE)),
            ]));
        } else {
            if !ans.selected.is_empty() {
                let labels: Vec<String> = ans
                    .selected
                    .iter()
                    .map(|val| {
                        q.options
                            .iter()
                            .find(|o| &o.value == val)
                            .map(|o| {
                                if o.label != o.value {
                                    format!("{} ({})", o.label, o.value)
                                } else {
                                    o.label.clone()
                                }
                            })
                            .unwrap_or_else(|| val.clone())
                    })
                    .collect();
                lines.push(Line::from(vec![
                    Span::raw("     "),
                    Span::styled("Selected: ", Style::default().fg(ALUCARD_COMMENT)),
                    Span::styled(
                        labels.join(", "),
                        Style::default()
                            .fg(ALUCARD_GREEN)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]));
            }
            if !ans.notes.trim().is_empty() {
                let n_label = if !ans.selected.is_empty() {
                    "Notes: "
                } else if q.kind != QuestionKind::FreeText {
                    "Notes (override): "
                } else {
                    "Answer: "
                };
                lines.push(Line::from(vec![
                    Span::raw("     "),
                    Span::styled(n_label, Style::default().fg(ALUCARD_COMMENT)),
                    Span::styled(ans.notes.clone(), Style::default().fg(ALUCARD_CYAN)),
                ]));
            }
            if ans.selected.is_empty() && ans.notes.trim().is_empty() {
                let msg = if !draft.overall_notes.trim().is_empty() {
                    "covered by overall notes"
                } else {
                    "Unanswered — press h or its number to answer or skip"
                };
                let color = if !draft.overall_notes.trim().is_empty() {
                    ALUCARD_COMMENT
                } else {
                    ALUCARD_RED
                };
                lines.push(Line::from(vec![
                    Span::raw("     "),
                    Span::styled(msg, Style::default().fg(color)),
                ]));
            }
        }
        lines.push(Line::from(""));
    }

    // Overall notes editor / preview
    match &app.input_mode {
        InputMode::EditingOverallNotes { buffer } => {
            lines.push(render_editing_line("Overall notes: ", buffer));
            lines.push(Line::from(Span::styled(
                "  Enter / Esc save & exit · Ctrl+U clear",
                Style::default().fg(ALUCARD_COMMENT),
            )));
            lines.push(Line::from(""));
        }
        _ => {
            if !draft.overall_notes.trim().is_empty() {
                lines.push(Line::from(vec![
                    Span::styled(
                        "Overall notes: ",
                        Style::default()
                            .fg(ALUCARD_PURPLE)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        draft.overall_notes.clone(),
                        Style::default().fg(ALUCARD_CYAN),
                    ),
                ]));
                lines.push(Line::from(""));
            }
        }
    }

    // Primary Submit CTA
    let button_text = if !ready {
        " Enter · Jump to first unanswered question ".to_string()
    } else if app.view == ViewMode::History {
        format!(" Enter · Save Modified Answer (rev {}) ", req.revision + 1)
    } else {
        " Enter · Submit Answer ".to_string()
    };

    let button_style = if ready {
        Style::default()
            .bg(ALUCARD_GREEN)
            .fg(ALUCARD_WHITE)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .bg(ALUCARD_ORANGE)
            .fg(ALUCARD_WHITE)
            .add_modifier(Modifier::BOLD)
    };
    lines.push(Line::from(Span::styled(button_text, button_style)));

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn render_overall_notes(frame: &mut Frame, app: &App, draft: &DraftRequest, area: Rect) {
    let line = match &app.input_mode {
        InputMode::EditingOverallNotes { buffer } => render_editing_line("Overall notes: ", buffer),
        _ => Line::from(vec![
            Span::styled(
                "Overall notes: ",
                Style::default()
                    .fg(ALUCARD_PURPLE)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                draft.overall_notes.clone(),
                Style::default().fg(ALUCARD_CYAN),
            ),
        ]),
    };

    let widget = Paragraph::new(line).wrap(Wrap { trim: false }).block(
        Block::default()
            .borders(Borders::TOP)
            .border_style(Style::default().fg(ALUCARD_BORDER)),
    );
    frame.render_widget(widget, area);
}

fn render_editing_line(label: &str, buffer: &crate::tui::app::TextBuffer) -> Line<'static> {
    let text = buffer.text();
    let chars: Vec<char> = text.chars().collect();
    let cursor = buffer.cursor().min(chars.len());
    let before: String = chars[..cursor].iter().collect();
    let at_cursor = chars.get(cursor).copied().unwrap_or(' ');
    let after: String = if cursor < chars.len() {
        chars[cursor + 1..].iter().collect()
    } else {
        String::new()
    };

    Line::from(vec![
        Span::styled("✎ ", Style::default().fg(ALUCARD_PINK)),
        Span::styled(
            label.to_string(),
            Style::default()
                .fg(ALUCARD_PINK)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(before, Style::default().fg(ALUCARD_FG)),
        Span::styled(
            at_cursor.to_string(),
            Style::default().bg(ALUCARD_FG).fg(ALUCARD_WHITE),
        ),
        Span::styled(after, Style::default().fg(ALUCARD_FG)),
    ])
}

fn render_footer(frame: &mut Frame, app: &App, area: Rect) {
    let on_submit = app
        .selected_request()
        .zip(app.current_draft())
        .is_some_and(|(req, draft)| draft.is_on_submit_tab(req));

    let hint = match &app.input_mode {
        InputMode::EditingNotes { .. } | InputMode::EditingOverallNotes { .. } => {
            "Enter/Esc save · ←/→ move · Ctrl+U clear · Ctrl+W delete word"
        }
        InputMode::ConfirmDismiss { .. } => "y confirm dismiss · n cancel",
        InputMode::Help => "Esc/? close help",
        InputMode::Normal => {
            if app.current_list().is_empty() {
                "H history · r reload · ? help · q quit"
            } else if app.focus == FocusPane::List {
                "j/k select · l open · d dismiss · H history · r reload · ? help · q quit"
            } else if on_submit {
                "Enter submit · h back · 1-9 jump · n notes · H history · ? help · q quit"
            } else {
                "j/k move · Space toggle · h/l prev/next · n notes · s skip · H history · ? help · q quit"
            }
        }
    };

    let footer = Paragraph::new(Line::from(Span::styled(
        format!(" {hint}"),
        Style::default().fg(ALUCARD_COMMENT),
    )))
    .block(
        Block::default()
            .borders(Borders::TOP)
            .border_style(Style::default().fg(ALUCARD_BORDER)),
    );
    frame.render_widget(footer, area);
}

fn render_dismiss_modal(frame: &mut Frame, request_id: &str, subject: &str) {
    let area = centered_rect(60, 7, frame.area());
    frame.render_widget(Clear, area);

    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled("Dismiss pending question ", Style::default().fg(ALUCARD_FG)),
            Span::styled(
                short_id(request_id).to_string(),
                Style::default()
                    .fg(ALUCARD_YELLOW)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("?", Style::default().fg(ALUCARD_FG)),
        ]),
        Line::from(Span::styled(
            format!("\"{subject}\""),
            Style::default().fg(ALUCARD_SUBTLE),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "Press y / Enter to dismiss, or n / Esc to cancel.",
            Style::default().fg(ALUCARD_CYAN),
        )),
    ];

    let modal = Paragraph::new(lines)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .title(" Confirm Dismiss ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(ALUCARD_RED)),
        );
    frame.render_widget(modal, area);
}

fn render_help_modal(frame: &mut Frame) {
    let area = centered_rect(76, 17, frame.area());
    frame.render_widget(Clear, area);

    let rows = vec![
        (
            "j / k  or  ↓ / ↑",
            "Move options (Workspace) or requests (Queue List)",
        ),
        (
            "l / →  or  Tab",
            "Next question tab → advances to Submit summary screen",
        ),
        (
            "h / ←  or  Shift+Tab",
            "Previous question tab (at Q1, returns to Queue List, saving progress)",
        ),
        (
            "Space  or  1–9",
            "Toggle option (on Submit tab, 1–9 jumps to that question)",
        ),
        (
            "n",
            "Edit notes / custom answer (Enter or Esc saves & exits)",
        ),
        (
            "N",
            "Edit top-level overall notes covering the whole request",
        ),
        ("s", "Skip / unskip current question"),
        (
            "Enter (on Submit tab)",
            "Submit answer (Active) or save new revision (History)",
        ),
        (
            "Esc  /  J / K",
            "Return to Queue List / jump next or previous request",
        ),
        ("d", "Dismiss active request without answering"),
        ("H", "Toggle Active queue ↔ History log"),
        ("r  /  ?  /  q", "Reload from disk / Toggle help / Quit"),
    ];

    let mut lines = vec![Line::from("")];
    for (keys, desc) in rows {
        lines.push(Line::from(vec![
            Span::styled(
                format!("  {keys:<28}"),
                Style::default()
                    .fg(ALUCARD_PINK)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(desc, Style::default().fg(ALUCARD_FG)),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  Press Esc or ? to close",
        Style::default().fg(ALUCARD_COMMENT),
    )));

    let modal = Paragraph::new(lines).block(
        Block::default()
            .title(" Keybindings ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(ALUCARD_PURPLE)),
    );
    frame.render_widget(modal, area);
}

fn centered_rect(percent_x: u16, height: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(area.height.saturating_sub(height) / 2),
            Constraint::Length(height.min(area.height)),
            Constraint::Min(0),
        ])
        .split(area);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

fn format_relative_age(now: DateTime<Utc>, then: DateTime<Utc>) -> String {
    let secs = (now - then).num_seconds().max(0);
    if secs < 60 {
        "just now".to_string()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

fn shorten_path(path: &str) -> String {
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            if let Some(rest) = path.strip_prefix(&home) {
                return format!("~{rest}");
            }
        }
    }
    path.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{AgentInfo, QuestionOption, SCHEMA_VERSION};
    use ratatui::{backend::TestBackend, Terminal};
    use serde_json::json;

    fn sample_req(now: DateTime<Utc>) -> QuestionRequest {
        QuestionRequest {
            version: SCHEMA_VERSION,
            id: "01JQ0000000000000000000099".to_string(),
            status: RequestStatus::Pending,
            revision: 0,
            agent: AgentInfo {
                id: "peziza-humber-lighthouse".to_string(),
                session_id: Some("sess-99".to_string()),
                name: Some("Peziza Humber of Lighthouse".to_string()),
                slug: Some("peziza-humber-lighthouse".to_string()),
                session_file: None,
                cwd: None,
            },
            subject: "Choose DB index".to_string(),
            context: Some("Hot query on orders table".to_string()),
            questions: vec![Question {
                id: "idx".to_string(),
                label: Some("Index".to_string()),
                prompt: "Hash or range sharding?".to_string(),
                context: None,
                kind: QuestionKind::SingleSelect,
                options: vec![
                    QuestionOption {
                        value: "hash".to_string(),
                        label: "Hash".to_string(),
                        description: Some("Even distribution".to_string()),
                        recommended: true,
                    },
                    QuestionOption {
                        value: "range".to_string(),
                        label: "Range".to_string(),
                        description: Some("Ordered scans".to_string()),
                        recommended: false,
                    },
                ],
            }],
            metadata: json!({}),
            response: None,
            created_at: now,
            updated_at: now,
            answered_at: None,
        }
    }

    #[test]
    fn renders_empty_state_cleanly() {
        let app = App::new(
            vec![],
            vec![],
            ViewMode::Active,
            "~/.local/state/agent-question".to_string(),
        );
        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| render(frame, &app, Utc::now()))
            .unwrap();

        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("All caught up"));
        assert!(rendered.contains("Active (0)"));
    }

    #[test]
    fn renders_question_tab_and_submit_summary_tab() {
        let now = Utc::now();
        let req = sample_req(now);
        let mut app = App::new(
            vec![req.clone()],
            vec![],
            ViewMode::Active,
            "~/.local/state/agent-question".to_string(),
        );

        let backend = TestBackend::new(110, 28);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| render(frame, &app, now)).unwrap();

        let q_rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(q_rendered.contains("Choose DB index"));
        assert!(q_rendered.contains("Hash or range sharding?"));
        assert!(q_rendered.contains("Submit"));
        assert!(!q_rendered.contains("(or Tab)"));

        // Navigate to Submit tab and verify summary screen renders.
        app.drafts.get_mut(&req.id).unwrap().active_tab = 1;
        terminal.draw(|frame| render(frame, &app, now)).unwrap();
        let submit_rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(submit_rendered.contains("Review & Submit Answers"));
        assert!(submit_rendered.contains("Hash or range sharding?"));
    }
}

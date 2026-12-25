//! Ranking for the slash/@ menu, usable without a window: the desktop popover and
//! the phone both ask the same function, so a suggestion never means two things.
use monocode_core::{
    composer::{self, Token, Trigger},
    files::ProjectFile,
    notes::Note,
    provider::{Kind, NativeCommand},
    skills::DiscoveredSkill,
    store::Session,
};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CompletionKind {
    Command,
    Skill,
    File,
    Session,
    Note,
}

impl CompletionKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::Skill => "skill",
            Self::File => "file",
            Self::Session => "session",
            Self::Note => "note",
        }
    }
}

#[derive(Clone)]
pub(crate) struct CompletionItem {
    pub kind: CompletionKind,
    pub label: String,
    pub detail: String,
    /// What replaces the token, without the trailing space.
    pub insertion: String,
    /// The built-in command this item stands for, for icons and mode handling.
    pub builtin: Option<&'static str>,
    pub mode: Option<&'static str>,
    pub file: bool,
}

impl CompletionItem {
    /// The text the phone splices in: the insertion plus the space that ends the
    /// token, exactly as the desktop popover does.
    pub(crate) fn typed(&self) -> String {
        match self.mode {
            Some(mode) => format!("/{mode} "),
            None => format!("{} ", self.insertion),
        }
    }
}

/// Everything the ranking reads. Built by the desktop popover from its live
/// bindings and by the phone's `composer.completions` from the store and project.
pub(crate) struct CompletionSources {
    pub provider: Kind,
    pub skills: Vec<DiscoveredSkill>,
    pub native_commands: Vec<NativeCommand>,
    pub notes: Vec<Note>,
    pub sessions: Vec<Session>,
    pub files: Vec<ProjectFile>,
    pub short_mentions: HashMap<String, String>,
    /// The phone cannot open the desktop's folder picker or MCP picker.
    pub phone: bool,
}

/// Composer.tsx's `buildMentionIndex`: a name is a label only when it is unique
/// and needs no quoting.
pub(crate) fn short_mentions(files: &[ProjectFile]) -> HashMap<String, String> {
    let mut counts = HashMap::<&str, usize>::new();
    for file in files {
        *counts.entry(file.name.as_str()).or_default() += 1;
    }
    files
        .iter()
        .filter(|file| {
            file.name != file.relative
                && counts[file.name.as_str()] == 1
                && !file.name.chars().any(char::is_whitespace)
        })
        .map(|file| {
            (
                composer::mention_text(&file.name),
                composer::mention_text(&file.relative),
            )
        })
        .collect()
}

pub(crate) fn mention_label(
    short_mentions: &HashMap<String, String>,
    file: &ProjectFile,
) -> String {
    let full = composer::mention_text(&file.relative);
    let short = composer::mention_text(&file.name);
    if short_mentions.get(&short) == Some(&full) {
        short
    } else {
        full
    }
}

fn user_commands(sources: &CompletionSources) -> HashSet<String> {
    sources
        .skills
        .iter()
        .map(|skill| skill.name.trim_start_matches('/').to_ascii_lowercase())
        .chain(sources.native_commands.iter().map(|command| {
            command
                .invocation
                .trim_start_matches('/')
                .to_ascii_lowercase()
        }))
        .collect()
}

const RESERVED_SKILLS: &[&str] = &[
    "plan",
    "compact",
    "retry",
    "goal",
    "mcp",
    "operator",
    "orchestrator",
    "add-to-folder",
    "draft",
    "btw",
    "mono",
    "monocode",
];

/// Commands that run something on the desktop rather than starting a turn keep no
/// mode of their own.
fn builtin_mode(id: &'static str) -> Option<&'static str> {
    (!matches!(
        id,
        "compact" | "retry" | "goal" | "btw" | "stage" | "commit" | "visualize"
    ))
    .then_some(id)
}

/// Returns suggestions in rank order. The caller can limit slash results.
pub(crate) fn complete(
    token: &Token,
    sources: &CompletionSources,
    limit: usize,
) -> Vec<CompletionItem> {
    if token.trigger == Trigger::Mention {
        complete_mentions(token, sources)
    } else {
        complete_commands(token, sources, limit)
    }
}

fn complete_mentions(token: &Token, sources: &CompletionSources) -> Vec<CompletionItem> {
    let mut items: Vec<CompletionItem> = composer::rank_files(&sources.files, &token.query, 60)
        .into_iter()
        .map(|file| CompletionItem {
            kind: CompletionKind::File,
            label: file.name.clone(),
            detail: file.relative.clone(),
            insertion: mention_label(&sources.short_mentions, file),
            builtin: None,
            mode: None,
            file: true,
        })
        .collect();
    let session_query = token.query.strip_prefix("session/").unwrap_or(&token.query);
    if token.query.starts_with("session/") {
        items.clear();
    }
    items.extend(
        sources
            .sessions
            .iter()
            .filter(|session| {
                composer::score(session_query, &format!("{} {}", session.id, session.title))
                    .is_some()
            })
            .take(12)
            .map(|session| CompletionItem {
                kind: CompletionKind::Session,
                label: session.title.clone(),
                detail: format!("session/{} · {}", session.id, session.provider),
                insertion: format!("@session/{}", session.id),
                builtin: None,
                mode: None,
                file: false,
            }),
    );
    let query = token
        .query
        .strip_prefix("note/")
        .unwrap_or(&token.query)
        .trim_end_matches('/');
    let mut notes: Vec<_> = sources
        .notes
        .iter()
        .filter_map(|note| {
            let title = composer::score(query, &note.title).map(|score| score + 400);
            let slug = composer::score(query, &note.slug);
            let tag = note
                .tags
                .iter()
                .filter_map(|tag| composer::score(query.trim_start_matches('#'), tag))
                .max()
                .map(|score| score + 200);
            title.or(slug).or(tag).map(|score| (score, note))
        })
        .collect();
    notes.sort_by(|(a_score, a), (b_score, b)| {
        b_score.cmp(a_score).then(a.updated_at.cmp(&b.updated_at))
    });
    if token.query.starts_with("note/") {
        items.clear();
    }
    items.extend(notes.into_iter().take(8).map(|(_, note)| CompletionItem {
        kind: CompletionKind::Note,
        label: note.title.clone(),
        detail: format!("note/{}", note.slug),
        insertion: format!("@note/{}", note.slug),
        builtin: None,
        mode: None,
        file: false,
    }));
    items
}

fn complete_commands(
    token: &Token,
    sources: &CompletionSources,
    limit: usize,
) -> Vec<CompletionItem> {
    let commands = user_commands(sources);
    let mut choices = Vec::new();
    for (order, (id, label, detail)) in [
        (
            "draft",
            "Draft",
            "Save this message without starting the agent",
        ),
        (
            "orchestrator",
            "Orchestrator",
            "Plan and coordinate agent work",
        ),
        (
            "operator",
            "Operator",
            "Give this thread access to MonoCode",
        ),
        ("plan", "Plan mode", "Review a plan before building"),
        (
            "btw",
            "Side question",
            "Ask a read-only side question about the current turn",
        ),
        (
            "compact",
            "Compact context",
            "Summarize older conversation context to free space",
        ),
        (
            "goal",
            "Goal mode",
            "Run a persistent objective · add --check \"cmd\" to decide when it is done · pause, resume, status, clear",
        ),
        (
            "retry",
            "Retry last turn",
            "Retry the original request through backend history rewind",
        ),
        (
            "add-to-folder",
            "Add to folder",
            "Place this session in an existing or new sidebar folder",
        ),
        ("mcp", "MCP server", "Find an MCP server for this message"),
        ("stage", "Stage", "Stage only this session's changes"),
        (
            "commit",
            "Commit",
            "Stage and commit this session's changes",
        ),
        (
            "visualize",
            "Visualize",
            "Create an inline visual of this topic or a specific request",
        ),
        (
            "export",
            "Export conversation",
            "Save a redacted Markdown + JSON copy under .monocode/exports/",
        ),
        (
            "delegate",
            "Delegate task",
            "Run a subtask on another provider/model: /delegate <provider> <model> <task> or /delegate @preset [model] <task>",
        ),
        (
            "review",
            "Review changes",
            "Fresh read-only review by another provider: /review <provider> <model> [request]",
        ),
        (
            "add-tasks",
            "Add project tasks",
            "Turn lines into project beads instantly: /add-tasks then one task per line",
        ),
        (
            "promote-queue",
            "Promote queue to tasks",
            "Convert all queued messages into project tasks: /promote-queue [--delegate] spawns a worker per task",
        ),
        (
            "add-agent",
            "Add room agent",
            "Add an agent to this room: /add-agent <provider> [model]",
        ),
        (
            "captain",
            "Captain orchestrator",
            "Start a coordinator session for a goal: /captain <goal> — it plans tasks and dispatches specialist agents",
        ),
        (
            "send-at",
            "Send later",
            "Queue this message for later: /send-at +30m <message>, /send-at 18:30 <message>, or /send-at 2026-01-02 09:00 <message>",
        ),
        (
            "send-list",
            "List scheduled",
            "Show messages scheduled with /send-at for this session",
        ),
        (
            "send-cancel",
            "Cancel scheduled",
            "Cancel a scheduled message by id prefix: /send-cancel <id>",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        if matches!(id, "stage" | "commit") && commands.contains(id) {
            continue;
        }
        if sources.phone && matches!(id, "add-to-folder" | "mcp") {
            continue;
        }
        if id == "btw"
            && matches!(
                sources.provider,
                Kind::Fx | Kind::Hermes | Kind::Antigravity
            )
        {
            continue;
        }
        if let Some(score) = composer::score(&token.query, &format!("{id} {label}")) {
            // Only the bare slash menu uses the fixed command order.
            let priority = if token.query.is_empty() {
                100 - order as i64
            } else {
                100
            };
            choices.push((
                score + priority,
                CompletionItem {
                    kind: CompletionKind::Command,
                    label: label.into(),
                    detail: detail.into(),
                    insertion: format!("/{id}"),
                    builtin: Some(id),
                    mode: builtin_mode(id),
                    file: false,
                },
            ));
        }
    }
    for command in &sources.native_commands {
        if let Some(score) = composer::score(
            &token.query,
            &format!(
                "{} {} {}",
                command.invocation,
                command.description,
                command.aliases.join(" ")
            ),
        ) {
            choices.push((
                score,
                CompletionItem {
                    kind: CompletionKind::Command,
                    label: command.invocation.trim_start_matches('/').into(),
                    detail: {
                        let hint = command.input_hint.clone().unwrap_or_else(|| {
                            command
                                .subcommands
                                .iter()
                                .map(|subcommand| {
                                    subcommand.usage.as_deref().unwrap_or(&subcommand.name)
                                })
                                .collect::<Vec<_>>()
                                .join(" · ")
                        });
                        [command.description.clone(), hint]
                            .into_iter()
                            .filter(|part| !part.is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ")
                    },
                    insertion: format!("/{}", command.invocation),
                    builtin: None,
                    mode: None,
                    file: false,
                },
            ));
        }
    }
    for skill in &sources.skills {
        if RESERVED_SKILLS.contains(&skill.name.as_str()) {
            continue;
        }
        if let Some(score) = composer::score(
            &token.query,
            &format!("{} {}", skill.name, skill.description),
        ) {
            choices.push((
                score,
                CompletionItem {
                    kind: CompletionKind::Skill,
                    label: skill.name.trim_start_matches('/').into(),
                    detail: if skill.description.is_empty() {
                        if skill.scope == monocode_core::skills::GLOBAL_SCOPE {
                            "Monocode library".into()
                        } else {
                            format!("{} · {}", skill.scope, skill.source)
                        }
                    } else {
                        skill.description.clone()
                    },
                    insertion: format!("/{}", skill.name),
                    builtin: None,
                    mode: None,
                    file: false,
                },
            ));
        }
    }
    choices.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.label.cmp(&y.label)));
    choices
        .into_iter()
        .take(limit)
        .map(|(_, choice)| choice)
        .collect()
}

//! What an open tool card is made of, as paragraphs of its row's selection:
//! the one enumeration drawing the card and searching it both go by, so the
//! keys they number its text with can't drift apart.

use super::*;

/// The text of a card's header, each part `None` where the card leaves it
/// out. Its name is paragraph 0 of the row's first body and its argument
/// paragraph 1.
pub(in crate::chat::rows) struct CardHeader {
    pub title: Option<String>,
    pub arg: Option<String>,
}

/// What a card shows below its header: its input, whose paragraphs are
/// numbered from 2, then its output from `output_at`.
pub(in crate::chat::rows) struct CardBody {
    pub input: Option<InputWell>,
    pub output_at: usize,
    /// `None` where the card draws no output, as where a diff is the result.
    pub output: Option<OutputText>,
}

/// The input well of a card, by what it holds.
pub(in crate::chat::rows) enum InputWell {
    /// A patch's changes, as text.
    Patch(String),
    /// An edit drawn as a diff, which numbers its own `rows` paragraphs.
    Diff {
        rows: usize,
    },
    /// A command, as it is shown.
    Command(String),
    Questions(Vec<ToolQuestion>),
    Fields(Vec<(String, String)>),
    Json(String),
}

impl InputWell {
    /// How many paragraph keys the well takes up.
    pub(in crate::chat::rows) fn keys(&self) -> usize {
        match self {
            Self::Patch(_) | Self::Command(_) | Self::Json(_) => 1,
            Self::Diff { rows } => *rows,
            Self::Questions(questions) => 2 * questions.len(),
            Self::Fields(fields) => 2 * fields.len(),
        }
    }
}

/// Whether a card's header shows its name and its argument. A run's own row
/// already names an MCP tool, and a command it opens.
pub(in crate::chat::rows) fn header_shows(
    tool: ToolKind,
    under_run: bool,
    open: bool,
    patch: bool,
) -> (bool, bool) {
    let name = patch || !(under_run && tool == ToolKind::Mcp);
    // A patch's name is its summary, and its changes are below.
    let arg = !patch && !(under_run && open && tool == ToolKind::Bash);
    (name, arg)
}

impl ChatView {
    /// The text of `edit`'s card header.
    pub(in crate::chat::rows) fn card_header(
        &self,
        edit: &Edit,
        name: &str,
        patch: Option<&Patch>,
        state: ToolState,
        under_run: bool,
        open: bool,
    ) -> CardHeader {
        let (shows_name, shows_arg) = header_shows(edit.tool, under_run, open, patch.is_some());
        let title = shows_name.then(|| match patch {
            Some(patch) => patch.summary(state),
            None => tool_call_title(edit.tool, name),
        });
        let arg = shows_arg.then(|| tool_arg(edit.tool, edit.input, &self.dirs()));
        CardHeader { title, arg }
    }

    /// What `edit`'s open card shows below its header.
    pub(in crate::chat::rows) fn card_body(
        &mut self,
        edit: &Edit,
        name: &str,
        patch: Option<&Patch>,
        state: ToolState,
        live: Option<&str>,
    ) -> CardBody {
        let (tool, input) = (edit.tool, edit.input);
        let dirs = self.dirs();
        // An edit is drawn as a diff if it has one; one with nothing to
        // diff, as a notebook edit, shows its input and output instead.
        let diffed =
            matches!(tool, ToolKind::Edit | ToolKind::Write) && self.diffs.counts(edit).is_some();
        let input_well = if let Some(patch) = patch {
            Some(InputWell::Patch(patch.text(&dirs)))
        } else if diffed {
            Some(InputWell::Diff {
                rows: self.diffs.row_count(edit),
            })
        } else if tool == ToolKind::Bash {
            // The whole command, as the header only has its first line. A
            // command with nothing to open has no card, and no well.
            input
                .get("command")
                .and_then(|c| c.as_str())
                .filter(|command| opens(tool, state, edit.result) && !command.trim().is_empty())
                .map(|command| {
                    InputWell::Command(crate::paths::tilde_in(&shown_command(command, &dirs)))
                })
        } else if input_well_shown(tool, name, input)
            || (self.harness() == chasm_model::Harness::OpenCode
                && tool == ToolKind::Read
                && input["path"].is_string())
        {
            Some(match tool_questions(input) {
                Some(questions) => InputWell::Questions(questions),
                None => match input_fields(input) {
                    Some(fields) => InputWell::Fields(fields),
                    None => InputWell::Json(input_json(input)),
                },
            })
        } else {
            None
        };
        let output_at = 2 + input_well.as_ref().map_or(0, InputWell::keys);
        // A successful edit's diff is its result.
        let output = (!(diffed && state == ToolState::Done)).then(|| {
            let live = live.filter(|_| state == ToolState::Running);
            self.output_text(edit, live, patch)
        });
        CardBody {
            input: input_well,
            output_at,
            output,
        }
    }
}

/// The card's selectable text: each paragraph's key, the well it is in and
/// its text. Paragraphs without text keep their keys and are left out.
pub(in crate::chat::rows) fn card_paragraphs(
    header: CardHeader,
    body: CardBody,
) -> impl Iterator<Item = (usize, Option<Well>, String)> {
    let input = |at: usize, text: String| (at, Some(Well::Input), text);
    let mut paras = Vec::new();
    paras.extend(header.title.map(|title| (0, None, title)));
    paras.extend(header.arg.map(|arg| (1, None, arg)));
    match body.input {
        Some(InputWell::Patch(text) | InputWell::Command(text) | InputWell::Json(text)) => {
            paras.push(input(2, text));
        }
        Some(InputWell::Diff { .. }) | None => {}
        Some(InputWell::Questions(questions)) => {
            for (i, (text, options)) in question_lines(&questions).enumerate() {
                paras.push(input(2 + 2 * i, text));
                paras.push(input(2 + 2 * i + 1, options));
            }
        }
        Some(InputWell::Fields(fields)) => {
            for (i, (key, value)) in fields.into_iter().enumerate() {
                paras.push(input(2 + 2 * i, key));
                paras.push(input(2 + 2 * i + 1, value));
            }
        }
    }
    paras.extend(
        body.output
            .map(|output| (body.output_at, Some(Well::Output), output.text)),
    );
    paras.into_iter().filter(|(_, _, text)| !text.is_empty())
}

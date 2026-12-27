use super::*;
use chasm_model::{ALLOWED_FOR_SESSION, AlwaysOffer, SessionGrant};

/// A request the agent made that Chasm doesn't serve, and answered with an
/// error unseen, as a dashed line (`.refused`).
pub(in crate::chat::rows) fn refused_row(
    req: &Request,
    harness: chasm_model::Harness,
) -> Stateful<Div> {
    let method = match req {
        Request::Unsupported { subtype, .. } => subtype.clone(),
        Request::Approval { tool, .. } => tool.clone(),
        Request::Interactive {} => "Private request".to_owned(),
        Request::Question { .. } => "question".to_owned(),
    };
    let what = match method.as_str() {
        "fs/read_text_file" => "asked Chasm to read a file for it",
        "fs/write_text_file" => "asked Chasm to write a file for it",
        m if m.starts_with("terminal/") => "asked Chasm to run a terminal for it",
        _ => "asked Chasm for something it doesn't serve",
    };
    div()
        .id(SharedString::from(format!("refused-{method}")))
        .flex()
        .items_center()
        .gap_2()
        .h(style::r(28.))
        .px(style::r(10.))
        .border_1()
        .border_dashed()
        .border_color(style::edge())
        .rounded(style::radius::R8)
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .child(icon(Icon::Info, style::icon::I13).text_color(style::faint()))
        .child(ellipsis(format!("{} {what}", harness.as_str())))
        .child(
            div()
                .flex_none()
                .px(style::r(5.))
                .rounded(style::radius::R4)
                .bg(style::panel2())
                .ty(style::ty::CAPTION.mono())
                .text_color(style::soft())
                .child(SharedString::from(method.clone())),
        )
        .child(div().flex_1())
        .child(
            div()
                .id("refused-why")
                .flex_none()
                .text_color(style::faint())
                .tooltip_beside(|_, cx| {
                    crate::tooltip::text(
                        "Chasm answers requests it doesn't serve with an error, and the agent \
                         carries on",
                        cx,
                    )
                })
                .child("Refused automatically"),
        )
}

impl ChatView {
    /// A request's row: its line, and under it, once opened, the whole of
    /// a detail too long for the line.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::chat::rows) fn request_row(
        &mut self,
        key: &RowKey,
        req: &Request,
        resolution: Option<&Resolution>,
        asker: Option<String>,
        open: bool,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let details: Vec<Detail> = (asked::receipts(req, resolution).into_iter())
            .filter_map(|receipt| receipt.asked.detail)
            .collect();
        let folds = details.iter().any(Detail::folds);
        let fold = folds.then(|| {
            ui::text_button(
                "request-details",
                if open { "Hide" } else { "Details" },
                true,
            )
            .debug_selector(|| "request-details".into())
            .on_click(cx.listener(toggle(key)))
            .into_any_element()
        });
        let line = request_line(
            req,
            resolution,
            asker,
            self.select_at(ix, 0),
            self.is_claude(),
            fold,
        );
        if !(folds && open) {
            return line.into_any_element();
        }
        let scroll = (self.wells.entry((key.clone(), Well::Detail)))
            .or_default()
            .clone();
        // The line's own selectable text is paragraph 0.
        let mut paragraph = 1;
        let details = details.iter().map(|detail| {
            let select = self.select_at(ix, paragraph);
            match detail.fields() {
                Ok(fields) => {
                    paragraph += 2 * fields.len();
                    fields_list(&fields, &select)
                }
                Err(text) => {
                    paragraph += 1;
                    pre(text.to_owned(), select).text_color(style::soft())
                }
            }
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(line)
            .child(
                div()
                    .id("request-detail")
                    .debug_selector(|| "request-detail".into())
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    // Under the line's words, past its glyph.
                    .ml(style::space::S2 + style::icon::I13 + style::space::S8)
                    .px(style::space::S10)
                    .py(style::space::S8)
                    .rounded(style::radius::R8)
                    .border_1()
                    .border_color(style::border())
                    .bg(style::panel())
                    .flex()
                    .flex_col()
                    .gap(style::space::S10)
                    .children(details)
                    .child(
                        chasm_ui::scroll_edges::scroll_edges("chat-rows-details-edges", &scroll)
                            .rounded(style::radius::R8),
                    ),
            )
            .into_any_element()
    }
}

/// How a plan the agent asked to carry out was answered, `None` while
/// open, as its card's status: a glyph, its tone and a label.
pub(in crate::chat::rows) fn plan_status(
    answer: Option<&Resolution>,
) -> (AnyElement, Rgba, &'static str) {
    let glyph = |glyph, tone| {
        icon(glyph, style::icon::I13)
            .text_color(tone)
            .into_any_element()
    };
    match answer {
        None => (
            glyph(Icon::StatusApproval, style::wait()),
            style::wait(),
            "Waiting for approval",
        ),
        Some(Resolution::Approved {
            mode: Some(chasm_model::AgentMode::AcceptEdits),
            ..
        }) => (
            glyph(Icon::Check, style::run()),
            style::run(),
            "Approved, auto-accepting edits",
        ),
        Some(Resolution::Approved {
            mode: None | Some(chasm_model::AgentMode::Default),
            ..
        }) => (
            glyph(Icon::Check, style::run()),
            style::run(),
            "Approved, asking for edits",
        ),
        Some(Resolution::Approved { .. }) => {
            (glyph(Icon::Check, style::run()), style::run(), "Approved")
        }
        Some(Resolution::Denied { .. }) => (
            glyph(Icon::X, style::soft()),
            style::soft(),
            "Kept planning",
        ),
        Some(Resolution::Cancelled {}) => {
            (glyph(Icon::X, style::faint()), style::faint(), "Withdrawn")
        }
        Some(_) => (glyph(Icon::X, style::faint()), style::faint(), "Unanswered"),
    }
}

/// What a request's line is about.
pub(in crate::chat::rows) enum What {
    /// A command, a path or a tool, in code type.
    Code(String),
    /// A question, with what was answered where that is known.
    Asked(asked::Receipt),
}

/// A request's line in the transcript: waiting, or how it was answered,
/// a line for each question answered. The card to answer it is in the
/// dock while it is open.
/// A request and how it was answered; a denial's message is selectable as
/// `select`. `asker` names the subagent that asks, where one does. A
/// question reads as its heading, then the option picked where the answer
/// says, then one line of its detail; `fold` opens the rest of the detail.
pub(in crate::chat::rows) fn request_line(
    req: &Request,
    resolution: Option<&Resolution>,
    asker: Option<String>,
    select: Select,
    claude: bool,
    fold: Option<AnyElement>,
) -> Div {
    let what = match req {
        Request::Approval { tool, input, .. } if claude && tool == "ExitPlanMode" => input
            .get("planFilePath")
            .and_then(|path| path.as_str())
            .filter(|path| !path.trim().is_empty())
            .map_or_else(|| "Plan".to_owned(), |path| format!("Plan {path}")),
        Request::Approval { tool, input, .. } => {
            let arg = input
                .get("command")
                .or_else(|| input.get("file_path"))
                .and_then(|v| v.as_str())
                .map(|s| s.lines().next().unwrap_or("").to_owned());
            let title = tool_title(tool);
            if let Some(a) = arg {
                format!("{title} {a}")
            } else {
                title
            }
        }
        Request::Question { .. } => String::new(),
        Request::Interactive {} => "Private request".to_owned(),
        Request::Unsupported { subtype, .. } => subtype.clone(),
    };
    // An answer that allowed calls like it from then on: what it granted,
    // under the name its option goes by.
    let always = match (req, resolution) {
        (Request::Approval { .. }, Some(how @ Resolution::Approved { always: true, .. })) => {
            Some(always_receipt(req, how))
        }
        _ => None,
    };
    let mut receipts = asked::receipts(req, resolution);
    let answered = matches!(resolution, Some(Resolution::Answered { .. }));
    let whats: Vec<What> = match (&always, receipts.len()) {
        (Some(receipt), _) => vec![What::Code(receipt.granted.clone().unwrap_or(what))],
        (None, 0) => vec![What::Code(what)],
        // Several questions still open, or over unanswered, are one line.
        (None, 2..) if !answered => {
            let headings = receipts.iter().map(|r| r.asked.heading.as_str());
            let heading = questions_summary(headings);
            receipts.truncate(1);
            receipts[0].asked = asked::Asked {
                heading,
                detail: None,
            };
            receipts.into_iter().map(What::Asked).collect()
        }
        (None, _) => receipts.into_iter().map(What::Asked).collect(),
    };
    let question = matches!(req, Request::Question { .. } | Request::Interactive {});
    let glyph = |declined: bool| -> (AnyElement, _) {
        match resolution {
            None => {
                let (glyph, tone, label) = match (question, &asker) {
                    (true, _) => (
                        Icon::StatusAsk,
                        style::ask(),
                        "Waiting for an answer".into(),
                    ),
                    (false, Some(asker)) => (
                        Icon::StatusApproval,
                        style::wait(),
                        format!("{asker} waiting for approval"),
                    ),
                    (false, None) => (
                        Icon::StatusApproval,
                        style::wait(),
                        "Waiting for approval".into(),
                    ),
                };
                (
                    icon(glyph, style::icon::I13)
                        .text_color(tone)
                        .into_any_element(),
                    SharedString::from(label),
                )
            }
            Some(r) => {
                let (glyph, tone, label) = match r {
                    Resolution::Approved { .. } => (
                        Icon::Shield,
                        style::run(),
                        always
                            .as_ref()
                            .map_or(SharedString::from("Allowed"), |receipt| {
                                receipt.label.clone().into()
                            }),
                    ),
                    Resolution::Denied {
                        sent_back: true, ..
                    } => (
                        Icon::Shield,
                        style::faint(),
                        match claude {
                            true => "Sent back to Claude".into(),
                            false => "Sent back to the agent".into(),
                        },
                    ),
                    Resolution::Denied { .. } => (Icon::ShieldX, style::fail(), "Denied".into()),
                    Resolution::Answered { .. } if declined => {
                        (Icon::X, style::fail(), "Answered".into())
                    }
                    Resolution::Answered { .. } => (Icon::Check, style::run(), "Answered".into()),
                    Resolution::Cancelled {} => (Icon::X, style::faint(), "Withdrawn".into()),
                    Resolution::Expired {} => (
                        Icon::X,
                        style::faint(),
                        "Unanswered when the run ended".into(),
                    ),
                    Resolution::Refused {} => {
                        (Icon::X, style::faint(), "Refused automatically".into())
                    }
                };
                (
                    icon(glyph, style::icon::I13)
                        .text_color(tone)
                        .into_any_element(),
                    label,
                )
            }
        }
    };
    let message = match resolution {
        // What chasm told the agent shows in the call's own result.
        Some(Resolution::Denied {
            message: Some(m),
            sent_back: false,
            ..
        }) => Some(m.clone()),
        _ => None,
    };
    // In a form answered in part, a question left blank reads as skipped.
    let skipped = |answer: &Option<String>| {
        answered
            && answer.is_none()
            && whats
                .iter()
                .any(|w| matches!(w, What::Asked(r) if r.answer.is_some()))
    };
    let skipped: Vec<bool> = (whats.iter())
        .map(|w| matches!(w, What::Asked(r) if skipped(&r.answer)))
        .collect();
    let tip = always.as_ref().and_then(|receipt| receipt.tip.clone());
    // A line, and for an answered question, the answer under it.
    let line = |n: usize, what: What, skipped: bool| -> (Div, Option<Div>) {
        let declined = matches!(&what, What::Asked(receipt) if receipt.declined);
        let (glyph, label) = glyph(declined);
        // A long subagent name gives way before the line's subject does.
        let label = ellipsis(label)
            .flex_none()
            .max_w(relative(0.6))
            .text_color(style::faint());
        let row = div().flex().items_center().gap_2().min_w_0().child(glyph);
        match what {
            What::Code(what) => (
                row.child(label).child(
                    div()
                        .id("request-what")
                        .min_w_0()
                        .child(
                            ellipsis(what)
                                .text_color(style::soft())
                                .beside(style::ty::CAPTION.mono(), style::ty::LABEL),
                        )
                        .when_some(tip.clone(), |d, tip| {
                            d.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                        }),
                ),
                None,
            ),
            What::Asked(receipt) => {
                let asked::Receipt { asked, answer, .. } = receipt;
                // A heading of several lines reads on as one.
                let heading = asked.heading.lines().collect::<Vec<_>>().join(" ");
                let answer = match answer {
                    Some(answer) => answer,
                    None if skipped => String::new(),
                    None => {
                        let heading = ellipsis(heading).text_color(style::soft());
                        let row = row.child(label).child(heading);
                        return (row.children(asked.detail.as_ref().map(detail_line)), None);
                    }
                };
                // The question on its line, the rest of it after its
                // heading and fainter, cut short before the heading is.
                let mut text = heading.clone();
                let mut highlights = Vec::new();
                if let Some(detail) = &asked.detail {
                    let start = text.len();
                    text.push_str(DOT);
                    text.push_str(&detail.line().0);
                    let faint = HighlightStyle {
                        color: Some(style::faint().into()),
                        ..Default::default()
                    };
                    highlights.push((start..text.len(), faint));
                }
                let question = div()
                    .id(SharedString::from(format!("asked-{}", asked.heading)))
                    .debug_selector(move || format!("asked-heading-{n}"))
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(StyledText::new(text).with_highlights(highlights))
                    .tooltip_beside({
                        let question = SharedString::from(asked.heading.clone());
                        move |_, cx| crate::tooltip::text(question.clone(), cx)
                    });
                // Under the question's words, past its glyph, a few lines
                // of the answer before it is cut short.
                let under = div().min_w_0().line_clamp(3);
                let answer = if answer.is_empty() {
                    under
                        .text_color(style::faint())
                        .debug_selector(move || format!("asked-skipped-{n}"))
                        .child("Skipped")
                } else {
                    under
                        .text_color(style::text())
                        .debug_selector(move || format!("asked-answer-{n}"))
                        .child(answer.lines().collect::<Vec<_>>().join(" "))
                };
                let answer =
                    (div().min_w_0().pl(style::icon::I13 + style::space::S8)).child(answer);
                (row.child(question), Some(answer))
            }
        }
    };
    let mut lines: Vec<(Div, Option<Div>)> = (whats.into_iter().zip(skipped).enumerate())
        .map(|(n, (what, skipped))| line(n, what, skipped))
        .collect();
    if let Some(m) = message
        && let Some((last, _)) = lines.last_mut()
    {
        // Clipped rather than ellipsized, as selectable text is.
        *last = std::mem::replace(last, div()).child(
            div()
                .min_w_0()
                .flex()
                .gap(style::space::S4)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_color(style::faint())
                .child(div().flex_none().child("·"))
                .child(plain(m).selectable(Some(select))),
        );
    }
    // Details opens what every question's line cuts, so it ends the first.
    if let Some(fold) = fold
        && let Some((first, _)) = lines.first_mut()
    {
        *first = std::mem::replace(first, div())
            .child(div().flex_1())
            .child(fold);
    }
    // Questions over their answers stand apart from one another.
    let gap = if lines.iter().any(|(_, answer)| answer.is_some()) {
        style::space::S10
    } else {
        style::space::S4
    };
    let lines = lines.into_iter().map(|(line, answer)| match answer {
        None => line,
        Some(answer) => div()
            .flex()
            .flex_col()
            .gap(style::space::S2)
            .min_w_0()
            .child(line)
            .child(answer),
    });
    div()
        .flex()
        .flex_col()
        .gap(gap)
        .min_w_0()
        .pl(style::space::S2)
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .children(lines)
        .when(
            matches!(
                (req, resolution),
                (
                    Request::Approval { .. },
                    Some(Resolution::Denied {
                        sent_back: false,
                        ..
                    })
                )
            ),
            |d| d.children(crate::dev_control::maybe_target(|| "approval-denied")),
        )
}

/// One line of a question's detail, in code type: each argument's key
/// fainter than its value.
pub(in crate::chat::rows) fn detail_line(detail: &Detail) -> chasm_ui::beside::Beside {
    let (line, keys) = detail.line();
    let faint = HighlightStyle {
        color: Some(style::faint().into()),
        ..Default::default()
    };
    div()
        .min_w_0()
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
        .text_color(style::muted())
        .child(StyledText::new(line).with_highlights(keys.into_iter().map(|key| (key, faint))))
        .beside(style::ty::CAPTION.mono(), style::ty::LABEL)
}

pub(in crate::chat::rows) const ALWAYS: &str = "Always allow";

/// A provider option is a complete action. Only a label that starts
/// with "Always allow" has a grant to set separately in code type.
pub(in crate::chat) fn always_option_label(label: &str) -> (&str, Option<String>) {
    match label.strip_prefix(ALWAYS) {
        Some(rest) => {
            let grant = rest.replace('`', "");
            (
                ALWAYS,
                Some(grant.trim().to_owned()).filter(|s| !s.is_empty()),
            )
        }
        None if label.trim().is_empty() => (ALWAYS, None),
        None => (label, None),
    }
}

/// How an answer that allowed calls like it from then on reads.
pub(in crate::chat::rows) struct AlwaysReceipt {
    label: String,
    /// What it granted; with none named, the line names the request.
    granted: Option<String>,
    /// The same in words, and for how long.
    tip: Option<SharedString>,
}

/// The receipt of `how`, which allowed `req` for more than one call: what
/// the session was granted, or an agent's own option by its label.
pub(in crate::chat::rows) fn always_receipt(req: &Request, how: &Resolution) -> AlwaysReceipt {
    if let Some(grant) = SessionGrant::answered(req, how) {
        return AlwaysReceipt {
            label: ALLOWED_FOR_SESSION.to_owned(),
            granted: grant.code.then(|| grant.names()),
            tip: Some(grant.tip().into()),
        };
    }
    let (label, granted) = match req {
        Request::Approval {
            always: Some(AlwaysOffer::Option {
                option_id, label, ..
            }),
            ..
        } if option_id != chasm_model::CODEX_ACCEPT_FOR_SESSION => always_option_label(label),
        _ => ("Allowed", None),
    };
    AlwaysReceipt {
        label: label.to_owned(),
        granted,
        tip: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_receipt_names_what_the_answer_granted() {
        let rule = |tool: &str, content: Option<&str>| chasm_model::PermissionRule {
            tool: tool.into(),
            content: content.map(Into::into),
        };
        let option = |id: &str, label: &str| AlwaysOffer::Option {
            option_id: id.into(),
            label: label.into(),
            warning: None,
        };
        let receipt = |always: Option<AlwaysOffer>, rules: &[chasm_model::PermissionRule]| {
            let req = Request::Approval {
                tool: "Bash".into(),
                input: serde_json::json!({"command": "ls"}),
                item: None,
                always,
                options: None,
                subagent: None,
                flagged: None,
            };
            let how = Resolution::Approved {
                action: None,
                always: true,
                rules: rules.to_vec(),
                mode: None,
            };
            let receipt = always_receipt(&req, &how);
            (receipt.label, receipt.granted.unwrap_or_default())
        };
        let s = |label: &str, granted: &str| (label.to_owned(), granted.to_owned());
        // What the answer added wins over what was offered.
        let offer = |content| AlwaysOffer::Rules {
            rules: vec![rule("Bash", Some(content))],
        };
        assert_eq!(
            receipt(
                Some(offer("ls")),
                &[rule("Bash", Some("git *")), rule("Read", None)]
            ),
            s("Allowed for session", "git …, any Read")
        );
        assert_eq!(
            receipt(Some(offer("cargo test")), &[]),
            s("Allowed for session", "cargo test")
        );
        // Codex's is for the request itself, which the line names.
        assert_eq!(
            receipt(
                Some(option(
                    chasm_model::CODEX_ACCEPT_FOR_SESSION,
                    "Allow for this session"
                )),
                &[]
            ),
            s("Allowed for session", "")
        );
        // An agent's own option keeps its words.
        assert_eq!(
            receipt(Some(option("o", "Always allow `git` commands")), &[]),
            s("Always allow", "git commands")
        );
        assert_eq!(
            receipt(Some(option("o", "Allow for this session")), &[]),
            s("Allow for this session", "")
        );
        assert_eq!(receipt(None, &[]), s("Allowed", ""));
    }
}

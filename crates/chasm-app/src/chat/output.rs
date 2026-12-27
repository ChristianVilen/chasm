//! A tool call's whole output, read from chasmd in chunks once the user asks
//! for it, where the card's preview was cut short.

use std::collections::HashMap;

use chasm_model::{ItemId, RequestId, RunSeq, SpoolFile, SpoolPos};
use chasm_protocol::{FetchBody, FetchError, FetchId, FetchReq};
use std::time::{Duration, Instant};

use gpui::{ClipboardItem, Context};

use super::ChatView;

/// The most bytes asked of chasmd at once.
pub(super) const CHUNK: u32 = 256 * 1024;

/// The key for reading the whole text of an item whose row carries only a
/// preview of it, `total` bytes long. It names no spool line; a text that
/// grew has another key, so it is read again.
pub(super) fn whole_text(total: u64) -> SpoolPos {
    SpoolPos {
        run: RunSeq(0),
        file: SpoolFile::Out,
        offset: 0,
        len: total,
    }
}

/// What reading an item's output needs next.
#[derive(Debug, PartialEq)]
pub(super) enum Step {
    /// Not an answer to a read of this chat's.
    Unrelated,
    /// Ask for the chunk of `item` starting at `offset`.
    More { item: ItemId, offset: u64 },
    /// The item's output is read, or the read failed.
    Settled,
}

#[derive(Debug, PartialEq)]
pub(super) enum Output<'a> {
    Loading,
    Failed,
    Loaded(&'a str),
}

#[derive(Debug)]
enum State {
    /// The chunk asked as `req` is awaited; `text` is what came before.
    Loading {
        req: FetchId,
        text: String,
    },
    Loaded(String),
    Failed,
}

/// The outputs read or being read, by item. Each is of one result's
/// `full`: an item whose result changed reads as not asked.
#[derive(Default)]
pub(super) struct Outputs {
    by_item: HashMap<ItemId, (SpoolPos, State)>,
}

impl Outputs {
    /// The Markdown to draw and, for a cut reply, its length and loading and failure flags.
    pub fn reply_text<'a>(
        &'a self,
        item: &ItemId,
        preview: &'a str,
        total: Option<u64>,
    ) -> (&'a str, Option<(u64, bool, bool)>) {
        let Some(total) = total else {
            return (preview, None);
        };
        match self.get(item, &whole_text(total)) {
            Some(Output::Loaded(text)) => (text, None),
            Some(Output::Loading) => (preview, Some((total, true, false))),
            Some(Output::Failed) => (preview, Some((total, false, true))),
            None => (preview, Some((total, false, false))),
        }
    }

    /// The state of reading `item`'s output at `full`.
    pub fn get(&self, item: &ItemId, full: &SpoolPos) -> Option<Output<'_>> {
        let (pos, state) = self.by_item.get(item)?;
        if pos != full {
            return None;
        }
        Some(match state {
            State::Loading { .. } => Output::Loading,
            State::Failed => Output::Failed,
            State::Loaded(text) => Output::Loaded(text),
        })
    }

    /// Whether `item`'s whole text was asked for as another length than
    /// `full` stands for: the text it was read as has since changed.
    pub fn stale_text(&self, item: &ItemId, full: &SpoolPos) -> bool {
        self.by_item
            .get(item)
            .is_some_and(|(pos, _)| pos != full && pos.run == RunSeq(0))
    }

    /// Whether a read of `item`'s output at `full` is under way.
    pub fn loading(&self, item: &ItemId, full: &SpoolPos) -> bool {
        self.get(item, full) == Some(Output::Loading)
    }

    /// Starts reading `item`'s output at `full`, its first chunk asked as
    /// `req`, over whatever was read of it before.
    pub fn start(&mut self, item: ItemId, full: SpoolPos, req: FetchId) {
        let state = State::Loading {
            req,
            text: String::new(),
        };
        self.by_item.insert(item, (full, state));
    }

    /// The next chunk of `item` was asked as `req`.
    pub fn asked(&mut self, item: &ItemId, req: FetchId) {
        if let Some((_, State::Loading { req: r, .. })) = self.by_item.get_mut(item) {
            *r = req;
        }
    }

    /// Takes the answer to a chunk asked, if it is one.
    pub fn answered(&mut self, req: FetchId, body: &Result<FetchBody, FetchError>) -> Step {
        let Some((item, (_, state))) = self
            .by_item
            .iter_mut()
            .find(|(_, (_, s))| matches!(s, State::Loading { req: r, .. } if *r == req))
        else {
            return Step::Unrelated;
        };
        let item = item.clone();
        let State::Loading { text, .. } = state else {
            return Step::Unrelated;
        };
        let (chunk, offset, total) = match body {
            Ok(FetchBody::ItemContent {
                text,
                offset,
                total,
            }) => (text, *offset, *total),
            _ => {
                *state = State::Failed;
                return Step::Settled;
            }
        };
        // A chunk out of place means the content moved under the read.
        if offset != text.len() as u64 {
            *state = State::Failed;
            return Step::Settled;
        }
        text.push_str(chunk);
        let read = text.len() as u64;
        if chunk.is_empty() || read >= total {
            let State::Loading { text, .. } = std::mem::replace(state, State::Failed) else {
                unreachable!()
            };
            *state = State::Loaded(text);
            return Step::Settled;
        }
        Step::More { item, offset: read }
    }

    /// The chunk of `item` awaited, if one is.
    #[cfg(test)]
    pub fn awaited(&self, item: &ItemId) -> Option<FetchId> {
        match self.by_item.get(item) {
            Some((_, State::Loading { req, .. })) => Some(*req),
            _ => None,
        }
    }

    /// Drops what was read of items not in `keep`.
    pub fn retain(&mut self, keep: impl Fn(&ItemId) -> bool) {
        self.by_item.retain(|item, _| keep(item));
    }
}

/// What a copy button copies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CopyOf {
    /// The whole output of the call.
    Output(ItemId),
    /// A command call's command.
    Command(ItemId),
    /// A call's input, as JSON.
    Input(ItemId),
    /// A reply's Markdown source.
    Reply(ItemId),
    /// The Markdown source of a plan in the transcript.
    Plan(ItemId),
    /// The Markdown source of the plan a request asks to carry out, on its
    /// card.
    ProposedPlan(RequestId),
    /// A prompt as it was typed.
    Prompt(ItemId),
    /// The layout sent with a browser note's crop, as JSON, by the
    /// image's number.
    Layout(ItemId, usize),
    /// The path of a file its turn's files card lists.
    Path(chasm_model::TurnId, String),
    /// A pasted text, whole.
    Pasted(chasm_model::BlobId),
    /// A turn's error message, whole.
    Error(ItemId),
    /// The unified diff of a turn's files card.
    Diff(chasm_model::TurnId),
}

/// How the last copy asked went, shown on its button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Copying {
    /// The whole output, at this `full`, is being read to be copied.
    Loading(SpoolPos),
    Copied,
    Failed,
}

/// How long a copy button says how its copy went.
const COPIED_SHOWN: Duration = Duration::from_millis(1000);
const FAILED_SHOWN: Duration = Duration::from_secs(4);

impl ChatView {
    /// How the last copy of `of` went, while its button says so.
    pub(super) fn copying(&self, of: &CopyOf) -> Option<&Copying> {
        self.copy.as_ref().filter(|(o, _)| o == of).map(|(_, c)| c)
    }

    /// Whether the button of `of` says it copied, and since when that last
    /// changed, for a crossfade.
    pub(super) fn copy_glyph(&self, of: &CopyOf) -> (bool, Option<Instant>) {
        let copied = self.copying(of) == Some(&Copying::Copied);
        let since = self
            .copy_edge
            .as_ref()
            .filter(|(o, _)| o == of)
            .map(|(_, at)| *at);
        (copied, since)
    }

    /// Copies the whole output of `item`: its `preview` if that is all of
    /// it, else what was read of its `full` output, reading it first if it
    /// hasn't been.
    pub(super) fn copy_output(
        &mut self,
        item: ItemId,
        full: Option<SpoolPos>,
        preview: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(full) = full else {
            return self.copied(CopyOf::Output(item), preview.to_owned(), cx);
        };
        if let Some(Output::Loaded(text)) = self.outputs.get(&item, &full) {
            let text = text.to_owned();
            return self.copied(CopyOf::Output(item), text, cx);
        }
        self.load_output(item.clone(), full.clone(), cx);
        self.copy = Some((CopyOf::Output(item), Copying::Loading(full)));
        self.copy_timer = None;
        cx.notify();
    }

    /// Puts `text` on the clipboard, and says so on the button of `of`:
    /// an output without the newlines it ends in, a command as it is.
    pub(super) fn copied(&mut self, of: CopyOf, text: String, cx: &mut Context<Self>) {
        let text = match of {
            CopyOf::Output(_) => text.trim_end_matches('\n').to_owned(),
            CopyOf::Command(_)
            | CopyOf::Input(_)
            | CopyOf::Reply(_)
            | CopyOf::Plan(_)
            | CopyOf::ProposedPlan(_)
            | CopyOf::Prompt(_)
            | CopyOf::Layout(..)
            | CopyOf::Path(..)
            | CopyOf::Pasted(_)
            | CopyOf::Diff(_)
            | CopyOf::Error(_) => text,
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.settle_copy(of, Copying::Copied, COPIED_SHOWN, cx);
    }

    /// Says on the button of `of` that its copy failed.
    pub(super) fn copy_failed(&mut self, of: CopyOf, cx: &mut Context<Self>) {
        self.settle_copy(of, Copying::Failed, FAILED_SHOWN, cx);
    }

    /// Shows `state` on the button of `of` for `shown`.
    fn settle_copy(&mut self, of: CopyOf, state: Copying, shown: Duration, cx: &mut Context<Self>) {
        if state == Copying::Copied && self.copying(&of) != Some(&Copying::Copied) {
            self.copy_edge = Some((of.clone(), Instant::now()));
        }
        self.copy = Some((of.clone(), state.clone()));
        self.copy_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(shown).await;
            this.update(cx, |this, cx| {
                if this.copy.as_ref() == Some(&(of.clone(), state.clone())) {
                    if state == Copying::Copied {
                        this.copy_edge = Some((of, Instant::now()));
                    }
                    this.copy = None;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    /// Copies the output a copy waits for, once it is read.
    fn copy_read(&mut self, cx: &mut Context<Self>) {
        let Some((CopyOf::Output(item), Copying::Loading(full))) = &self.copy else {
            return;
        };
        let (item, read) = match self.outputs.get(item, full) {
            Some(Output::Loading) => return,
            Some(Output::Loaded(text)) => (item.clone(), Some(text.to_owned())),
            Some(Output::Failed) | None => (item.clone(), None),
        };
        match read {
            Some(text) => self.copied(CopyOf::Output(item), text, cx),
            None => self.settle_copy(CopyOf::Output(item), Copying::Failed, FAILED_SHOWN, cx),
        }
    }

    /// Reads the whole output of `item`, whose result's `full` is `full`,
    /// unless that is already under way.
    pub(super) fn load_output(&mut self, item: ItemId, full: SpoolPos, cx: &mut Context<Self>) {
        if self.outputs.loading(&item, &full) {
            return;
        }
        let req = self.ask_output(&item, 0, cx);
        self.outputs.start(item, full, req);
        cx.notify();
    }

    fn ask_output(&self, item: &ItemId, offset: u64, cx: &mut Context<Self>) -> FetchId {
        let what = FetchReq::ItemContent {
            session: self.session,
            item: item.clone(),
            offset,
            max: CHUNK,
        };
        let me = cx.weak_entity();
        self.hub
            .update(cx, |hub, _| hub.fetch_to(what, me, Self::output_fetched))
    }

    /// Takes a chunk of an output being read, and asks the next.
    pub(super) fn output_fetched(
        &mut self,
        fetched: &crate::sync::Fetched,
        cx: &mut Context<Self>,
    ) {
        match self.outputs.answered(fetched.req, &fetched.body) {
            Step::Unrelated => return,
            Step::More { item, offset } => {
                let req = self.ask_output(&item, offset, cx);
                self.outputs.asked(&item, req);
            }
            Step::Settled => self.copy_read(cx),
        }
        cx.notify();
        self.invalidate(cx);
    }
}

#[cfg(test)]
mod tests {
    use chasm_model::{RunSeq, SpoolFile};

    use super::*;

    fn pos(offset: u64) -> SpoolPos {
        SpoolPos {
            run: RunSeq(1),
            file: SpoolFile::Out,
            offset,
            len: 10,
        }
    }

    fn item() -> ItemId {
        ItemId::tool(RunSeq(1), "t")
    }

    #[test]
    fn reply_parts_borrow_the_loaded_text_only_for_the_current_length() {
        let mut outputs = Outputs::default();
        let id = item();
        let full = "a".repeat(100_000) + "\n\n";
        let full = full.repeat(10);
        let len = full.len() as u64;
        let check_preview = |outputs: &Outputs, loading, failed| {
            assert_eq!(
                outputs.reply_text(&id, "a", Some(len)),
                ("a", Some((len, loading, failed)))
            );
        };
        check_preview(&outputs, false, false);
        outputs.start(id.clone(), whole_text(len), FetchId(1));
        check_preview(&outputs, true, false);
        outputs.answered(FetchId(1), &Err(FetchError::NotFound {}));
        check_preview(&outputs, false, true);

        outputs.start(id.clone(), whole_text(len), FetchId(2));
        outputs.answered(FetchId(2), &chunk(&full, 0, len));
        let Some(Output::Loaded(cached)) = outputs.get(&id, &whole_text(len)) else {
            panic!("expected the whole reply");
        };
        for _ in 0..10 {
            let (text, cut) = outputs.reply_text(&id, "a", Some(len));
            assert!(std::ptr::eq(text, cached));
            assert_eq!(cut, None);
        }
        assert_eq!(
            outputs.reply_text(&id, "a", Some(len + 1)),
            ("a", Some((len + 1, false, false)))
        );
        assert_eq!(outputs.reply_text(&id, "a", None), ("a", None));
    }

    fn chunk(text: &str, offset: u64, total: u64) -> Result<FetchBody, FetchError> {
        Ok(FetchBody::ItemContent {
            text: text.to_owned(),
            offset,
            total,
        })
    }

    #[test]
    fn chunks_join_in_order() {
        let mut outputs = Outputs::default();
        outputs.start(item(), pos(0), FetchId(1));
        assert!(outputs.loading(&item(), &pos(0)));
        let step = outputs.answered(FetchId(1), &chunk("héllo ", 0, 11));
        assert_eq!(
            step,
            Step::More {
                item: item(),
                offset: 7
            }
        );
        outputs.asked(&item(), FetchId(2));
        let step = outputs.answered(FetchId(2), &chunk("wor", 7, 11));
        assert_eq!(
            step,
            Step::More {
                item: item(),
                offset: 10
            }
        );
        outputs.asked(&item(), FetchId(3));
        assert_eq!(
            outputs.answered(FetchId(3), &chunk("d", 10, 11)),
            Step::Settled
        );
        assert_eq!(
            outputs.get(&item(), &pos(0)),
            Some(Output::Loaded("héllo word"))
        );
    }

    #[test]
    fn a_misplaced_chunk_fails_the_read() {
        let mut outputs = Outputs::default();
        outputs.start(item(), pos(0), FetchId(1));
        assert_eq!(
            outputs.answered(FetchId(1), &chunk("x", 5, 9)),
            Step::Settled
        );
        assert_eq!(outputs.get(&item(), &pos(0)), Some(Output::Failed));
    }

    #[test]
    fn an_empty_chunk_ends_a_short_read() {
        let mut outputs = Outputs::default();
        outputs.start(item(), pos(0), FetchId(1));
        assert_eq!(
            outputs.answered(FetchId(1), &chunk("", 0, 9)),
            Step::Settled
        );
        assert_eq!(outputs.get(&item(), &pos(0)), Some(Output::Loaded("")));
    }

    #[test]
    fn an_error_fails_the_read_and_a_new_result_reads_as_not_asked() {
        let mut outputs = Outputs::default();
        outputs.start(item(), pos(0), FetchId(1));
        let err = Err(FetchError::NotFound {});
        assert_eq!(outputs.answered(FetchId(1), &err), Step::Settled);
        assert_eq!(outputs.get(&item(), &pos(0)), Some(Output::Failed));
        assert_eq!(outputs.get(&item(), &pos(4)), None);
        assert_eq!(outputs.answered(FetchId(9), &err), Step::Unrelated);
    }
}

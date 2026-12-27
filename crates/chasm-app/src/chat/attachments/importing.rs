//! Files on their way into a composer: read into the attachment store off
//! the main thread, and added in the order they came, each once those
//! before it are.
//!
//! Until then the composer shows an empty tile in the place each will have
//! ([`Imports::waiting`]), so that it takes its height once. Files read
//! within [`GRACE`] show no empty tile at all.
//!
//! In a chat on a server, each file read goes on to the server, showing how
//! far it is, and is added once it is there.

use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chasm_core::channel::ChannelPaths;
use chasm_model::{Attachment, MAX_ATTACHMENTS};
use futures_lite::{Stream, StreamExt as _, future, stream};
use gpui::{App, AppContext as _, Context, Task};

use super::{Pending, images, open_text_read};
use crate::hosts::HostId;
use crate::remote_files::{self, Upload};

/// How long files may take before their empty tiles show: about two frames.
pub(crate) const GRACE: Duration = Duration::from_millis(32);

/// The longest an attachment is held back for what its tile shows of it.
const PREVIEW_WAIT: Duration = Duration::from_millis(250);

/// The files of one paste or drop as each is read, in order.
pub(crate) type Files = Pin<Box<dyn Stream<Item = Result<Attachment, String>>>>;

/// Reads `files` into the attachment store off the main thread.
pub(crate) fn read(paths: ChannelPaths, files: Vec<Pending>, cx: &App) -> Files {
    let (made, reads) = async_channel::unbounded();
    cx.background_spawn(async move {
        for file in files {
            if made.send(super::import(&paths, file)).await.is_err() {
                break;
            }
        }
    })
    .detach();
    Box::pin(reads)
}

/// The files that `task` makes all at once.
pub(crate) fn made_by(task: Task<Vec<Result<Attachment, String>>>) -> Files {
    Box::pin(stream::once_future(task).flat_map(stream::iter))
}

/// What happens to the files of a batch.
pub(crate) enum Step {
    /// The file at this index was read, and is on its way to the server.
    Arriving(usize, Upload),
    /// How far the files on their way are may have changed.
    Progress,
    /// The file at this index can be attached, or couldn't be read or sent.
    Read(usize, Result<Attachment, String>),
    /// [`GRACE`] is over.
    Due,
    /// Every file was read. Those on their way to a server still come.
    End,
}

impl Step {
    /// Ends the upload it is about, for a file nobody wants any more.
    pub fn cancel(self) {
        if let Self::Arriving(_, upload) = self {
            upload.cancel();
        }
    }
}

/// Follows `files`, telling `step` what happens to them, and puts them
/// where the agents of `host` get them if it is a server. An attachment
/// comes with what its tile shows of it read too, unless that takes long.
pub(crate) fn follow<T: 'static>(
    mut files: Files,
    host: HostId,
    cx: &mut Context<T>,
    step: impl Fn(&mut T, Step, &mut Context<T>) + Clone + 'static,
) {
    cx.spawn({
        let step = step.clone();
        async move |this, cx| {
            cx.background_executor().timer(GRACE).await;
            this.update(cx, |this, cx| step(this, Step::Due, cx)).ok();
        }
    })
    .detach();
    let uploads = (!host.is_local()).then(|| {
        let (uploads, sending) = async_channel::unbounded::<(usize, Upload)>();
        let step = step.clone();
        cx.spawn(async move |this, cx| {
            while let Ok((ix, upload)) = sending.recv().await {
                let sent = cx.update(|cx| remote_files::upload_to(&host, vec![upload], cx));
                let mut made = remote_files::with_progress(sent, cx, |cx| {
                    this.update(cx, |this, cx| step(this, Step::Progress, cx))
                        .ok();
                })
                .await;
                let made = Step::Read(ix, made.remove(0));
                if this.update(cx, |this, cx| step(this, made, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        uploads
    });
    cx.spawn(async move |this, cx| {
        let mut ix = 0;
        while let Some(made) = files.next().await {
            if let Ok(made) = &made
                && let Some(preview) = cx.update(|cx| preview(made, cx))
            {
                let late = cx.background_executor().timer(PREVIEW_WAIT);
                future::or(preview, late).await;
            }
            let read = match (&uploads, made) {
                (Some(uploads), Ok(made)) => {
                    let upload = Upload::new(made);
                    let _ = uploads.try_send((ix, upload.clone()));
                    Step::Arriving(ix, upload)
                }
                (_, made) => Step::Read(ix, made),
            };
            if this.update(cx, |this, cx| step(this, read, cx)).is_err() {
                return;
            }
            ix += 1;
        }
        this.update(cx, |this, cx| step(this, Step::End, cx)).ok();
    })
    .detach();
}

/// Reads what `made`'s tile shows of it, if that isn't there yet.
pub(crate) fn preview(made: &Attachment, cx: &mut App) -> Option<Task<()>> {
    match made {
        Attachment::Image { .. } => images::prepare(made, cx),
        Attachment::Video { poster, .. } => {
            images::prepare(&super::video::poster_image(poster.as_ref()?), cx)
        }
        Attachment::Text { blob, .. } => {
            let (text, read) = open_text_read(blob, cx);
            let read = read?;
            Some(cx.spawn(async move |_| {
                read.await;
                drop(text);
            }))
        }
        Attachment::File { .. } => None,
    }
}

/// A file on its way in, among those of its composer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    batch: u64,
    ix: usize,
}

/// A file on its way in, as its tile shows it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Waiting {
    pub key: Key,
    /// The attachment, if only those before it hold it back or it is on its
    /// way to the server.
    pub made: Option<Attachment>,
    /// Whether it is on its way to the server.
    pub arriving: bool,
    /// How much of it is there, for one that takes long.
    pub percent: Option<u8>,
}

#[derive(Clone, Debug, PartialEq)]
enum File {
    Reading,
    /// Read, and on its way to the server.
    Arriving(Upload),
    Read(Result<Attachment, String>),
    /// Added to the composer, or removed by the user.
    Gone,
}

/// The files of one paste or drop.
#[derive(Clone, Debug, PartialEq)]
struct Batch {
    id: u64,
    files: Vec<File>,
    /// Why files so far couldn't be attached, to say once all are read.
    failed: Vec<String>,
    /// [`GRACE`] is over.
    due: bool,
    /// Every file was read.
    ended: bool,
}

/// What [`Imports::take`] gives.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Taken {
    pub made: Vec<Attachment>,
    pub failed: Vec<String>,
}

/// A composer's files on their way in, in the order they came.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Imports(Vec<Batch>);

impl Imports {
    /// Makes room for `files` files, whose [`Step`]s go to the batch this
    /// returns.
    pub fn begin(&mut self, files: usize) -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        self.0.push(Batch {
            id,
            files: vec![File::Reading; files],
            failed: Vec::new(),
            due: false,
            ended: false,
        });
        id
    }

    /// Whether `batch` is among these.
    pub fn has(&self, batch: u64) -> bool {
        self.0.iter().any(|b| b.id == batch)
    }

    pub fn step(&mut self, batch: u64, step: Step) {
        let Some(batch) = self.0.iter_mut().find(|b| b.id == batch) else {
            return step.cancel();
        };
        match step {
            Step::Arriving(ix, upload) => {
                // It takes a while, whatever the others do.
                batch.due = true;
                match batch.files.get_mut(ix) {
                    Some(file @ File::Reading) => *file = File::Arriving(upload),
                    Some(_) => upload.cancel(),
                    None => batch.files.push(File::Arriving(upload)),
                }
            }
            Step::Progress => {}
            Step::Read(ix, made) => match batch.files.get_mut(ix) {
                Some(file @ (File::Reading | File::Arriving(_))) => *file = File::Read(made),
                Some(_) => {}
                None => batch.files.push(File::Read(made)),
            },
            Step::Due => batch.due = true,
            Step::End => {
                batch.ended = true;
                for file in &mut batch.files {
                    if *file == File::Reading {
                        *file = File::Gone;
                    }
                }
            }
        }
    }

    /// Drops the file `key`, which the user removed, and ends its upload.
    pub fn remove(&mut self, key: Key) {
        let batch = self.0.iter_mut().find(|b| b.id == key.batch);
        if let Some(file) = batch.and_then(|b| b.files.get_mut(key.ix))
            && let File::Arriving(upload) = std::mem::replace(file, File::Gone)
        {
            upload.cancel();
        }
    }

    /// Ends the uploads of all of them, which nobody wants any more.
    pub fn cancel(self) {
        for file in self.0.into_iter().flat_map(|b| b.files) {
            if let File::Arriving(upload) = file {
                upload.cancel();
            }
        }
    }

    /// Takes the attachments whose turn it is, at most `room`. Those read
    /// before their batch is due wait for the rest of it, so that all of it
    /// shows at once; if `whole`, they always do.
    pub fn take(&mut self, room: usize, whole: bool) -> Taken {
        let mut taken = Taken::default();
        // One whose files were all removed holds nothing back.
        for batch in self.0.iter_mut().filter(|b| b.waits()) {
            if (whole && !batch.is_over()) || (!batch.ended && !batch.due) {
                break;
            }
            // What failed holds nothing back.
            for file in &mut batch.files {
                if let File::Read(Err(why)) = file {
                    batch.failed.push(std::mem::take(why));
                    *file = File::Gone;
                }
            }
            for file in &mut batch.files {
                if matches!(file, File::Reading | File::Arriving(_)) {
                    break;
                }
                match std::mem::replace(file, File::Gone) {
                    File::Read(Ok(made)) if taken.made.len() < room => taken.made.push(made),
                    File::Read(Ok(_)) => batch.failed.push(format!(
                        "a prompt takes at most {MAX_ATTACHMENTS} attachments"
                    )),
                    _ => {}
                }
            }
            if !batch.ended {
                break;
            }
            taken.failed.append(&mut batch.failed);
            if !batch.is_over() {
                break;
            }
        }
        self.0.retain(|b| !b.ended || b.waits());
        taken.failed.dedup();
        taken
    }

    /// Every attachment read and not yet taken.
    pub fn into_made(self) -> impl Iterator<Item = Attachment> {
        (self.0.into_iter().flat_map(|b| b.files)).filter_map(|file| match file {
            File::Read(made) => made.ok(),
            File::Reading | File::Arriving(_) | File::Gone => None,
        })
    }

    /// The files whose tiles show.
    pub fn waiting(&self) -> Vec<Waiting> {
        let mut waiting = Vec::new();
        for batch in self.0.iter().filter(|b| b.due) {
            for (ix, file) in batch.files.iter().enumerate() {
                let (made, percent) = match file {
                    File::Reading => (None, None),
                    File::Arriving(upload) => (Some(upload.file.clone()), upload.percent()),
                    File::Read(Ok(made)) => (Some(made.clone()), None),
                    File::Read(Err(_)) | File::Gone => continue,
                };
                let key = Key {
                    batch: batch.id,
                    ix,
                };
                waiting.push(Waiting {
                    key,
                    made,
                    arriving: matches!(file, File::Arriving(_)),
                    percent,
                });
            }
        }
        waiting
    }

    /// Shows the tiles of every file not yet read.
    #[cfg(test)]
    pub fn show(&mut self) {
        self.0.iter_mut().for_each(|b| b.due = true);
    }

    /// Whether a file is on its way to the server.
    pub fn is_arriving(&self) -> bool {
        (self.0.iter().flat_map(|b| &b.files)).any(|f| matches!(f, File::Arriving(_)))
    }

    /// Whether nothing is on its way in.
    pub fn is_empty(&self) -> bool {
        !self.0.iter().any(Batch::waits)
    }
}

impl Batch {
    /// Whether every file was read and none is on its way to the server.
    fn is_over(&self) -> bool {
        self.ended && !(self.files.iter()).any(|f| matches!(f, File::Arriving(_)))
    }

    /// Whether a file, or why one failed, is still to come of it.
    fn waits(&self) -> bool {
        !self.failed.is_empty() || self.files.iter().any(|f| *f != File::Gone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(n: u8) -> Attachment {
        Attachment::Text {
            blob: format!("{n:064x}").parse().unwrap(),
            bytes: 1,
            lines: 1,
            terminal: None,
        }
    }

    fn take(imports: &mut Imports) -> Vec<Attachment> {
        imports.take(MAX_ATTACHMENTS, false).made
    }

    #[test]
    fn files_are_taken_in_the_order_they_came() {
        let mut imports = Imports::default();
        let (first, second) = (imports.begin(2), imports.begin(1));
        for batch in [first, second] {
            imports.step(batch, Step::Due);
        }
        imports.step(second, Step::Read(0, Ok(text(3))));
        imports.step(second, Step::End);
        assert_eq!(take(&mut imports), []);
        let made: Vec<_> = imports.waiting().into_iter().map(|w| w.made).collect();
        assert_eq!(made, [None, None, Some(text(3))]);
        imports.step(first, Step::Read(0, Ok(text(1))));
        assert_eq!(take(&mut imports), [text(1)]);
        imports.step(first, Step::Read(1, Ok(text(2))));
        imports.step(first, Step::End);
        assert_eq!(take(&mut imports), [text(2), text(3)]);
        assert!(imports.is_empty() && imports.waiting().is_empty());
    }

    #[test]
    fn a_batch_read_before_it_is_due_shows_no_empty_tile() {
        let mut imports = Imports::default();
        let batch = imports.begin(2);
        imports.step(batch, Step::Read(0, Ok(text(1))));
        assert_eq!(take(&mut imports), [], "the rest may come in time");
        assert!(imports.waiting().is_empty() && !imports.is_empty());
        imports.step(batch, Step::Read(1, Ok(text(2))));
        imports.step(batch, Step::End);
        assert_eq!(take(&mut imports), [text(1), text(2)]);
        assert!(imports.is_empty());
    }

    #[test]
    fn a_failed_file_goes_and_is_told_of_once_all_are_read() {
        let mut imports = Imports::default();
        let batch = imports.begin(2);
        imports.step(batch, Step::Due);
        imports.step(batch, Step::Read(0, Err("broken".into())));
        assert_eq!(imports.take(9, false), Taken::default());
        assert_eq!(imports.waiting().len(), 1);
        imports.step(batch, Step::Read(1, Ok(text(1))));
        imports.step(batch, Step::End);
        let taken = imports.take(9, false);
        assert_eq!(taken.made, [text(1)]);
        assert_eq!(taken.failed, ["broken"]);
        assert!(imports.is_empty());
    }

    #[test]
    fn a_removed_file_never_comes() {
        let mut imports = Imports::default();
        let (first, second) = (imports.begin(1), imports.begin(1));
        for batch in [first, second] {
            imports.step(batch, Step::Due);
        }
        let key = imports.waiting()[0].key;
        imports.remove(key);
        assert_eq!(imports.waiting().len(), 1);
        imports.step(second, Step::Read(0, Ok(text(2))));
        imports.step(second, Step::End);
        assert_eq!(take(&mut imports), [text(2)], "it holds nothing back");
        imports.step(first, Step::Read(0, Ok(text(1))));
        imports.step(first, Step::End);
        assert_eq!(take(&mut imports), []);
        assert!(imports.is_empty());
    }

    #[test]
    fn a_file_on_its_way_to_the_server_waits_but_a_failure_is_told() {
        let mut imports = Imports::default();
        let batch = imports.begin(3);
        let uploads = [Upload::new(text(1)), Upload::new(text(2))];
        for (ix, upload) in uploads.iter().enumerate() {
            imports.step(batch, Step::Arriving(ix, upload.clone()));
        }
        imports.step(batch, Step::Read(2, Err("broken".into())));
        imports.step(batch, Step::End);
        let taken = imports.take(9, false);
        assert_eq!((taken.made.len(), taken.failed), (0, vec!["broken".into()]));
        let waiting = imports.waiting();
        assert_eq!(waiting.len(), 2);
        assert!(waiting[0].arriving && waiting[0].made == Some(text(1)));
        // The second is there first, and one behind it waits too.
        imports.step(batch, Step::Read(1, Ok(text(2))));
        let next = imports.begin(1);
        imports.step(next, Step::Read(0, Ok(text(3))));
        imports.step(next, Step::End);
        assert_eq!(take(&mut imports), []);
        imports.remove(waiting[0].key);
        assert!(uploads[0].is_canceled() && !uploads[1].is_canceled());
        assert_eq!(take(&mut imports), [text(2), text(3)]);
        assert!(imports.is_empty());
    }

    #[test]
    fn what_there_is_no_room_for_fails() {
        let mut imports = Imports::default();
        let batch = imports.begin(2);
        for n in 0..2 {
            imports.step(batch, Step::Read(n, Ok(text(n as u8))));
        }
        imports.step(batch, Step::End);
        let taken = imports.take(1, false);
        assert_eq!((taken.made.len(), taken.failed.len()), (1, 1));
    }
}

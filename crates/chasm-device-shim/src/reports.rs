//! What a backend tells the shim, queued so that telling never waits: a
//! backend may report from inside a call the shim made.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};

use chasm_device_protocol::journal::{Crash, DeviceEntry, LogLine, MediaEntry};
use chasm_device_protocol::{AppOutput, FrameService, UiTree};

use crate::backend::Media;
use crate::clock::lock;
use crate::secrets::Secrets;

/// Log lines that may wait. More are dropped and counted; nothing else is.
const MAX_LINES: usize = 10_000;

#[derive(Debug)]
pub(crate) enum Report {
    Device(Box<DeviceEntry>),
    Frames(Option<FrameService>),
    Output(AppOutput),
    Tree(Box<UiTree>),
    Log(LogLine),
    LogsDropped(u64),
    Crash(Crash),
    Media(MediaEntry),
    Gone,
}

#[derive(Default)]
pub(crate) struct Reports {
    queue: Mutex<Queue>,
    changed: Condvar,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Report>,
    lines: usize,
    dropped: u64,
    /// How many were ever queued and how many are dealt with.
    pushed: u64,
    done: u64,
}

impl Reports {
    fn push(&self, report: Report) {
        let mut queue = lock(&self.queue);
        if matches!(report, Report::Log(_)) {
            if queue.lines >= MAX_LINES {
                queue.dropped += 1;
                return;
            }
            queue.lines += 1;
        }
        queue.waiting.push_back(report);
        queue.pushed += 1;
        self.changed.notify_all();
    }

    /// Hands reports to `handle` in order, forever.
    pub fn serve(&self, mut handle: impl FnMut(Report)) -> ! {
        loop {
            let (report, dropped) = {
                let mut queue = self
                    .changed
                    .wait_while(lock(&self.queue), |q| q.waiting.is_empty())
                    .unwrap_or_else(|e| e.into_inner());
                let report = queue.waiting.pop_front().expect("waited for one");
                if matches!(report, Report::Log(_)) {
                    queue.lines -= 1;
                }
                (report, std::mem::take(&mut queue.dropped))
            };
            if dropped > 0 {
                handle(Report::LogsDropped(dropped));
            }
            handle(report);
            lock(&self.queue).done += 1;
            self.changed.notify_all();
        }
    }

    /// Waits until everything reported so far is dealt with. Not to be
    /// called with a lock that handling a report takes.
    pub fn settle(&self) {
        let queue = lock(&self.queue);
        let target = queue.pushed;
        drop(
            self.changed
                .wait_while(queue, |q| q.done < target)
                .unwrap_or_else(|e| e.into_inner()),
        );
    }
}

/// Where a backend reports. No call waits for anything.
#[derive(Clone)]
pub struct Host {
    pub(crate) reports: Arc<Reports>,
    pub(crate) media: Media,
    pub(crate) secrets: Secrets,
}

impl Host {
    /// What the device is now. The first report, and one on every change.
    pub fn device(&self, device: DeviceEntry) {
        self.reports.push(Report::Device(Box::new(device)));
    }

    /// Where viewers get the picture from now on, or that they can't.
    pub fn frames(&self, service: Option<FrameService>) {
        self.reports.push(Report::Frames(service));
    }

    /// Where apps are to print to from now on.
    pub fn output(&self, output: AppOutput) {
        self.reports.push(Report::Output(output));
    }

    /// The interface, when the backend read it for its own purposes and it
    /// had changed.
    pub fn tree(&self, tree: UiTree) {
        self.reports.push(Report::Tree(Box::new(tree)));
    }

    pub fn log(&self, line: LogLine) {
        self.reports.push(Report::Log(line));
    }

    pub fn crash(&self, crash: Crash) {
        self.reports.push(Report::Crash(crash));
    }

    /// A video in [`Host::media`] began or ended.
    pub fn video(&self, entry: MediaEntry) {
        self.reports.push(Report::Media(entry));
    }

    /// The device was deleted. Ends the run.
    pub fn gone(&self) {
        self.reports.push(Report::Gone);
    }

    pub fn media(&self) -> &Media {
        &self.media
    }

    /// The secrets that were entered, which an app may show.
    pub fn secrets(&self) -> &Secrets {
        &self.secrets
    }
}

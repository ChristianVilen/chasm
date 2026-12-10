use crate::{CanonicalEvent, RunSeq};

/// A mapper's run: its sequence number, and the provider session it last
/// reported, so `RunStarted` is emitted once and again only when the
/// provider names a different session.
#[derive(Debug)]
pub struct RunTracker {
    pub seq: RunSeq,
    started: bool,
    session: Option<String>,
}

impl RunTracker {
    pub fn new(seq: RunSeq) -> Self {
        Self {
            seq,
            started: false,
            session: None,
        }
    }

    /// The provider session last reported in `RunStarted`.
    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    /// Emits `RunStarted` for the run's first evidence, and again for each
    /// new non-empty provider session.
    pub fn ensure(&mut self, session: Option<&str>, out: &mut Vec<CanonicalEvent>) {
        let session = session.filter(|s| !s.is_empty() && self.session.as_deref() != Some(*s));
        if self.started && session.is_none() {
            return;
        }
        self.started = true;
        if let Some(session) = session {
            self.session = Some(session.to_owned());
        }
        out.push(CanonicalEvent::RunStarted {
            run: self.seq,
            provider_session: session.map(str::to_owned),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_started_once_and_on_each_session_change() {
        let mut run = RunTracker::new(RunSeq(2));
        let mut out = Vec::new();
        let mut ensure = |run: &mut RunTracker, session| {
            out.clear();
            run.ensure(session, &mut out);
            out.iter()
                .map(|ev| match ev {
                    CanonicalEvent::RunStarted {
                        run,
                        provider_session,
                    } => (*run, provider_session.clone()),
                    other => panic!("{other:?}"),
                })
                .collect::<Vec<_>>()
        };
        let started = |s: Option<&str>| vec![(RunSeq(2), s.map(str::to_owned))];

        assert_eq!(ensure(&mut run, None), started(None));
        assert_eq!(ensure(&mut run, None), vec![]);
        assert_eq!(ensure(&mut run, Some("")), vec![]);
        assert_eq!(ensure(&mut run, Some("a")), started(Some("a")));
        assert_eq!(ensure(&mut run, Some("a")), vec![]);
        assert_eq!(ensure(&mut run, Some("b")), started(Some("b")));
        assert_eq!(ensure(&mut run, Some("a")), started(Some("a")));
        assert_eq!(run.session(), Some("a"));

        let mut fresh = RunTracker::new(RunSeq(2));
        assert_eq!(ensure(&mut fresh, Some("")), started(None));
        assert_eq!(fresh.session(), None);
    }
}

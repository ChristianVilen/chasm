//! State and Git helpers for the Changes panel's `Since departure` view.
//!
//! Enforces mutual exclusion between resolving the worktree's hex `HEAD` OID
//! and fetching the `SinceDeparture` endpoint-tree diff, and centralizes
//! epoch-based stale-response rejection so worktree/scope switches and reloads
//! cannot leave stale request IDs behind.

use std::path::{Path, PathBuf};
use std::process::Command;

use chasm_protocol::{
    FetchBody, FetchError, FetchId, FetchReq, ProjectId, ProjectKind, Row, SinceDepartureDiff,
    TransferFetch, TransferFetchBody, TransferId, TransferMode, WorktreeRef,
};
use gpui::App;

use crate::hosts::HostRegistry;
use crate::sheet::fetch_error;
use crate::transfer::TransferOrigin;

/// Mutually exclusive state of the `Since departure` endpoint-tree comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ComparisonState {
    Idle,
    ResolvingHead(FetchId),
    FetchingDiff(FetchId),
    Available(SinceDepartureDiff),
    Unavailable(String),
}

/// Manages `Since departure` provenance, tab activation, monotonic epoch
/// guarding, and in-flight request state for [`super::ChangesView`].
#[derive(Clone, Debug)]
pub(super) struct DepartureComparison {
    origin: Option<TransferOrigin>,
    active: bool,
    epoch: u64,
    state: ComparisonState,
    local_divergence: Option<String>,
}

impl Default for DepartureComparison {
    fn default() -> Self {
        Self::new()
    }
}

impl DepartureComparison {
    pub(super) fn new() -> Self {
        Self {
            origin: None,
            active: false,
            epoch: 0,
            state: ComparisonState::Idle,
            local_divergence: None,
        }
    }

    pub(super) fn has_origin(&self) -> bool {
        self.origin.is_some()
    }

    pub(super) fn is_active(&self) -> bool {
        self.active
    }

    pub(super) fn origin(&self) -> Option<&TransferOrigin> {
        self.origin.as_ref()
    }

    pub(super) fn state(&self) -> &ComparisonState {
        &self.state
    }

    pub(super) fn local_divergence(&self) -> Option<&str> {
        self.local_divergence.as_deref()
    }

    /// Replaces the worktree's provenance and resets any in-flight comparison.
    /// Returns whether `Since departure` should be activated immediately.
    pub(super) fn set_origin(&mut self, origin: Option<TransferOrigin>) -> bool {
        self.origin = origin;
        self.epoch += 1;
        self.local_divergence = None;
        self.state = ComparisonState::Idle;
        self.active = self.origin.is_some();
        self.active
    }

    /// Deactivates `Since departure` (for switching to `Full branch` or a
    /// standard scope), invalidating any in-flight HEAD, diff, or divergence
    /// checks.
    pub(super) fn deactivate(&mut self) {
        self.active = false;
        self.epoch += 1;
        self.state = ComparisonState::Idle;
    }

    /// Explicitly activates or deactivates `Since departure` when provenance
    /// exists. Returns `false` if no provenance is recorded.
    pub(super) fn set_active(&mut self, on: bool) -> bool {
        if self.origin.is_none() {
            return false;
        }
        self.active = on;
        self.epoch += 1;
        self.state = ComparisonState::Idle;
        true
    }

    /// Begins a new comparison fetch cycle, returning the monotonic epoch that
    /// async divergence checks must match before landing.
    pub(super) fn begin_fetch(&mut self) -> u64 {
        self.epoch += 1;
        self.state = ComparisonState::Idle;
        self.epoch
    }

    pub(super) fn set_local_divergence_immediate(&mut self, message: Option<String>) {
        self.local_divergence = message;
    }

    /// Applies a background divergence check result only if `epoch` is still
    /// current. Returns `true` if the message was stored.
    pub(super) fn apply_local_divergence(&mut self, epoch: u64, message: String) -> bool {
        if epoch != self.epoch {
            return false;
        }
        self.local_divergence = Some(message);
        true
    }

    pub(super) fn set_unavailable(&mut self, reason: impl Into<String>) {
        self.state = ComparisonState::Unavailable(reason.into());
    }

    /// Builds the `TransferFetch::Preview` request used to resolve a worktree's
    /// exact hex `HEAD` OID when no immutable `return_transport_tip` exists.
    pub(super) fn resolve_target_tip(wt: &WorktreeRef) -> FetchReq {
        FetchReq::Transfer {
            query: Box::new(TransferFetch::Preview {
                project: wt.project.clone(),
                worktree: wt.path.clone(),
                mode: TransferMode::CommittedOnly {},
                base: None,
            }),
        }
    }

    /// Single constructor for `TransferFetch::SinceDeparture` requests.
    pub(super) fn since_departure_request(
        project: ProjectId,
        transfer_id: TransferId,
        target_tip: String,
    ) -> FetchReq {
        FetchReq::Transfer {
            query: Box::new(TransferFetch::SinceDeparture {
                project,
                transfer_id,
                target_tip,
            }),
        }
    }

    pub(super) fn start_resolving_head(&mut self, req_id: FetchId) {
        self.state = ComparisonState::ResolvingHead(req_id);
    }

    pub(super) fn start_fetching_diff(&mut self, req_id: FetchId) {
        self.state = ComparisonState::FetchingDiff(req_id);
    }

    #[cfg(test)]
    pub(super) fn head_req_id(&self) -> Option<FetchId> {
        match self.state {
            ComparisonState::ResolvingHead(id) => Some(id),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn diff_req_id(&self) -> Option<FetchId> {
        match self.state {
            ComparisonState::FetchingDiff(id) => Some(id),
            _ => None,
        }
    }

    /// Consumes a reply matching an in-flight HEAD preview lookup.
    ///
    /// Returns:
    /// - `None` if `req_id` does not match the active HEAD lookup (or the view
    ///   is no longer showing `Since departure`).
    /// - `Some(Ok(head_oid))` when ready to issue `since_departure_request`.
    /// - `Some(Err(()))` when the lookup failed and state transitioned to
    ///   [`ComparisonState::Unavailable`].
    pub(super) fn handle_head_reply(
        &mut self,
        req_id: FetchId,
        body: Result<&FetchBody, &FetchError>,
    ) -> Option<Result<String, ()>> {
        if !matches!(self.state, ComparisonState::ResolvingHead(id) if id == req_id) {
            return None;
        }
        if !self.active {
            self.state = ComparisonState::Idle;
            return None;
        }
        match body {
            Ok(FetchBody::Transfer { body }) => match body.as_ref() {
                TransferFetchBody::Preview { preview } => Some(Ok(preview.token.head.clone())),
                other => {
                    self.state = ComparisonState::Unavailable(format!(
                        "Unexpected transfer preview response: {other:?}"
                    ));
                    Some(Err(()))
                }
            },
            Ok(other) => {
                self.state = ComparisonState::Unavailable(format!(
                    "Unexpected response resolving HEAD: {other:?}"
                ));
                Some(Err(()))
            }
            Err(e) => {
                self.state = ComparisonState::Unavailable(fetch_error(e));
                Some(Err(()))
            }
        }
    }

    /// Consumes a reply matching an in-flight `SinceDeparture` diff fetch.
    /// Returns `true` when `req_id` matched (whether landed or dropped as
    /// inactive).
    pub(super) fn handle_diff_reply(
        &mut self,
        req_id: FetchId,
        body: Result<&FetchBody, &FetchError>,
    ) -> bool {
        if !matches!(self.state, ComparisonState::FetchingDiff(id) if id == req_id) {
            return false;
        }
        if !self.active {
            self.state = ComparisonState::Idle;
            return true;
        }
        self.state = match body {
            Ok(FetchBody::Transfer { body }) => match body.as_ref() {
                TransferFetchBody::SinceDeparture { diff } => match diff {
                    avail @ SinceDepartureDiff::Available { .. } => {
                        ComparisonState::Available(avail.clone())
                    }
                    SinceDepartureDiff::Unavailable { reason } => {
                        ComparisonState::Unavailable(reason.clone())
                    }
                },
                other => ComparisonState::Unavailable(format!(
                    "Unexpected Since departure response: {other:?}"
                )),
            },
            Ok(other) => ComparisonState::Unavailable(format!("Unexpected response: {other:?}")),
            Err(e) => ComparisonState::Unavailable(fetch_error(e)),
        };
        true
    }
}

/// Resolves the local repository root recorded in `origin.local_project` from
/// the local host's index (never a remote host).
pub(super) fn local_repo_root_for_origin(origin: &TransferOrigin, cx: &App) -> Option<PathBuf> {
    let local_project = origin.local_project.as_ref()?;
    let reg = HostRegistry::try_global(cx)?;
    let local_index = reg.read(cx).local().hub().read(cx).index()?;
    local_index.values().find_map(|r| match r {
        Row::Project(p) if p.id == *local_project && p.kind == ProjectKind::Git => {
            Some(PathBuf::from(&p.root))
        }
        _ => None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BranchDivergence {
    InvalidCommitId,
    MissingDepartureCommit,
    MissingBranch(String),
    UnresolvedRef,
    GitCheckFailed,
    UnexpectedOutput,
    InSync,
    Diverged {
        current_oid: String,
        ahead: u64,
        behind: u64,
    },
}

fn query_local_branch_divergence(
    repo_root: &Path,
    branch: Option<&str>,
    departure_head: &str,
) -> BranchDivergence {
    let is_hex = (departure_head.len() == 40 || departure_head.len() == 64)
        && departure_head.bytes().all(|b| b.is_ascii_hexdigit());
    if !is_hex {
        return BranchDivergence::InvalidCommitId;
    }
    let git_out = |args: &[&str]| -> Option<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo_root)
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    if git_out(&["cat-file", "-e", &format!("{departure_head}^{{commit}}")]).is_none() {
        return BranchDivergence::MissingDepartureCommit;
    }
    let target_oid = match branch.filter(|b| !b.is_empty() && !b.starts_with('-')) {
        Some(b) => {
            let r = format!("refs/heads/{b}");
            match git_out(&["rev-parse", "--verify", "--quiet", &r]) {
                Some(oid) => oid,
                None => return BranchDivergence::MissingBranch(b.to_owned()),
            }
        }
        None => match git_out(&["rev-parse", "--verify", "--quiet", "HEAD"]) {
            Some(oid) => oid,
            None => return BranchDivergence::UnresolvedRef,
        },
    };
    let range = format!("{departure_head}...{target_oid}");
    let Some(counts) = git_out(&["rev-list", "--left-right", "--count", &range]) else {
        return BranchDivergence::GitCheckFailed;
    };
    let mut parts = counts.split_whitespace();
    let (Some(behind), Some(ahead)) = (
        parts.next().and_then(|s| s.parse::<u64>().ok()),
        parts.next().and_then(|s| s.parse::<u64>().ok()),
    ) else {
        return BranchDivergence::UnexpectedOutput;
    };
    if behind == 0 && ahead == 0 {
        BranchDivergence::InSync
    } else {
        BranchDivergence::Diverged {
            current_oid: target_oid,
            ahead,
            behind,
        }
    }
}

fn format_branch_divergence(label: &str, departure_head: &str, result: BranchDivergence) -> String {
    let short: String = departure_head.chars().take(8).collect();
    match result {
        BranchDivergence::InvalidCommitId => format!(
            "Departed from {label} at {short} (local branch divergence unavailable: invalid commit id)."
        ),
        BranchDivergence::MissingDepartureCommit => format!(
            "Departed from {label} at {short} (local branch divergence unavailable: departure commit not found locally)."
        ),
        BranchDivergence::MissingBranch(b) => format!(
            "Departed from {b} at {short} (local branch divergence unavailable: local branch {b} no longer exists)."
        ),
        BranchDivergence::UnresolvedRef => format!(
            "Departed from {label} at {short} (local branch divergence unavailable: could not resolve {label})."
        ),
        BranchDivergence::GitCheckFailed => format!(
            "Departed from {label} at {short} (local branch divergence unavailable: git check failed)."
        ),
        BranchDivergence::UnexpectedOutput => format!(
            "Departed from {label} at {short} (local branch divergence unavailable: unexpected git output)."
        ),
        BranchDivergence::InSync => {
            format!("Local {label} is still at {short} (no divergence since departure).")
        }
        BranchDivergence::Diverged {
            current_oid,
            ahead,
            behind,
        } => {
            let cur_short: String = current_oid.chars().take(8).collect();
            let commit_word = if ahead == 1 { "commit" } else { "commits" };
            let at_suffix = if cur_short.is_empty() {
                String::new()
            } else {
                format!(" ({cur_short})")
            };
            format!(
                "Local {label}{at_suffix} is {ahead} {commit_word} ahead and {behind} behind departure {short}."
            )
        }
    }
}

/// Computes actual ahead/behind divergence between `departure_head` and the
/// local repository's current branch (or `HEAD` when no branch is recorded).
pub(super) fn local_branch_divergence(
    repo_root: &Path,
    branch: Option<&str>,
    departure_head: &str,
) -> String {
    let label = branch.unwrap_or("HEAD");
    let result = query_local_branch_divergence(repo_root, branch, departure_head);
    format_branch_divergence(label, departure_head, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_protocol::TransferPreview;

    fn sample_origin(return_transport_tip: Option<&str>) -> TransferOrigin {
        TransferOrigin {
            transfer_id: TransferId("tr-1".into()),
            departure_transfer_id: None,
            departure_tip: Some("deadbeef".into()),
            local_project: Some(ProjectId("p-local".into())),
            local_branch: Some("main".into()),
            local_head_at_departure: Some("cafebabe".into()),
            return_transport_tip: return_transport_tip.map(str::to_owned),
        }
    }

    fn preview_body(head: &str) -> FetchBody {
        FetchBody::Transfer {
            body: Box::new(TransferFetchBody::Preview {
                preview: TransferPreview {
                    token: chasm_protocol::TransferPreviewToken {
                        worktree_top: "/w".into(),
                        head: head.into(),
                        index_tree: "idx".into(),
                        work_tree: "wt".into(),
                        mode: TransferMode::CommittedOnly {},
                        object_format: "sha1".into(),
                    },
                    files: Vec::new(),
                    omitted_files: 0,
                    total_bytes: 0,
                    tracked_changes: 0,
                    deletions: 0,
                    untracked_count: 0,
                    ignored_count: 0,
                    sensitive_paths: Vec::new(),
                    committed: None,
                },
            }),
        }
    }

    #[test]
    fn state_transitions_enforce_mutual_exclusion_and_drop_stale_replies() {
        let mut cmp = DepartureComparison::new();
        assert!(!cmp.is_active());
        assert_eq!(cmp.state(), &ComparisonState::Idle);

        // set_origin activates and starts idle.
        assert!(cmp.set_origin(Some(sample_origin(None))));
        assert!(cmp.is_active());
        let epoch1 = cmp.begin_fetch();

        // Resolving HEAD stores only the HEAD request ID.
        cmp.start_resolving_head(FetchId(10));
        assert_eq!(cmp.head_req_id(), Some(FetchId(10)));
        assert_eq!(cmp.diff_req_id(), None);

        // Wrong request ID is ignored.
        assert_eq!(
            cmp.handle_head_reply(FetchId(99), Ok(&preview_body("11223344"))),
            None
        );
        assert_eq!(cmp.head_req_id(), Some(FetchId(10)));

        // Matching HEAD reply returns resolved tip; starting diff replaces HEAD ID.
        assert_eq!(
            cmp.handle_head_reply(FetchId(10), Ok(&preview_body("11223344"))),
            Some(Ok("11223344".to_owned()))
        );
        cmp.start_fetching_diff(FetchId(11));
        assert_eq!(cmp.head_req_id(), None);
        assert_eq!(cmp.diff_req_id(), Some(FetchId(11)));

        // New fetch cycle bumps epoch and invalidates old divergence results.
        let epoch2 = cmp.begin_fetch();
        assert!(epoch2 > epoch1);
        assert!(!cmp.apply_local_divergence(epoch1, "stale".into()));
        assert!(cmp.local_divergence().is_none());
        assert!(cmp.apply_local_divergence(epoch2, "fresh".into()));
        assert_eq!(cmp.local_divergence(), Some("fresh"));

        // Deactivating drops in-flight diff replies and resets state to Idle.
        cmp.start_fetching_diff(FetchId(12));
        cmp.deactivate();
        assert!(!cmp.is_active());
        assert_eq!(cmp.state(), &ComparisonState::Idle);
        let diff_body = FetchBody::Transfer {
            body: Box::new(TransferFetchBody::SinceDeparture {
                diff: SinceDepartureDiff::Available {
                    departure_tip: "deadbeef".into(),
                    target_tip: "11223344".into(),
                    files: vec![('M', "lib.rs".into())],
                },
            }),
        };
        assert!(!cmp.handle_diff_reply(FetchId(12), Ok(&diff_body)));
        assert_eq!(cmp.state(), &ComparisonState::Idle);

        // Re-activating and landing a diff moves cleanly to Available.
        assert!(cmp.set_active(true));
        cmp.start_fetching_diff(FetchId(13));
        assert!(cmp.handle_diff_reply(FetchId(13), Ok(&diff_body)));
        assert_eq!(
            cmp.state(),
            &ComparisonState::Available(SinceDepartureDiff::Available {
                departure_tip: "deadbeef".into(),
                target_tip: "11223344".into(),
                files: vec![('M', "lib.rs".into())],
            })
        );

        // SinceDepartureDiff::Unavailable maps to ComparisonState::Unavailable.
        cmp.start_fetching_diff(FetchId(14));
        let unavail_body = FetchBody::Transfer {
            body: Box::new(TransferFetchBody::SinceDeparture {
                diff: SinceDepartureDiff::Unavailable {
                    reason: "baseline missing".into(),
                },
            }),
        };
        assert!(cmp.handle_diff_reply(FetchId(14), Ok(&unavail_body)));
        assert_eq!(
            cmp.state(),
            &ComparisonState::Unavailable("baseline missing".into())
        );
    }

    #[test]
    fn request_helpers_build_expected_transfer_queries() {
        let wt = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w".into(),
        };
        assert!(matches!(
            DepartureComparison::resolve_target_tip(&wt),
            FetchReq::Transfer { query } if matches!(
                query.as_ref(),
                TransferFetch::Preview {
                    project,
                    worktree,
                    mode: TransferMode::CommittedOnly {},
                    base: None,
                } if project.0 == "p" && worktree == "/w"
            )
        ));
        assert!(matches!(
            DepartureComparison::since_departure_request(
                ProjectId("p".into()),
                TransferId("tr-9".into()),
                "wip99999".into(),
            ),
            FetchReq::Transfer { query } if matches!(
                query.as_ref(),
                TransferFetch::SinceDeparture {
                    project,
                    transfer_id,
                    target_tip,
                } if project.0 == "p" && transfer_id.0 == "tr-9" && target_tip == "wip99999"
            )
        ));
    }
}

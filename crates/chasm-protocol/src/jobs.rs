//! The `Jobs` topic: what the processes chasm started, and those working in
//! its worktrees, use.

use serde::{Deserialize, Serialize};

use crate::{RunSeq, SessionId, TerminalId, WorktreeRef};

/// Every job chasmd found at its latest sample, and the host's memory.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobsSnapshot {
    /// When the newest numbers were read, in milliseconds since the epoch.
    pub sampled_at_ms: i64,
    pub host: Host,
    /// chasmd's own physical footprint in bytes (resident memory on Linux).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_footprint: Option<u64>,
    /// Agents' jobs and terminals' jobs in no particular order, then
    /// strays.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<Job>,
    /// The removed worktrees some stray still works in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<GoneWorktree>,
}

/// A worktree chasm removed, as its snapshot names it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GoneWorktree {
    pub worktree: WorktreeRef,
    /// The branch it had checked out, if it had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// The Mac's capacity and how much of its memory is in use.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Host {
    /// Logical CPUs; 0 if unknown.
    pub cpus: u32,
    /// Physical memory in bytes; 0 if unknown.
    pub memory: u64,
    /// Memory in use in bytes, as Activity Monitor's Memory Used; `None`
    /// if unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<u64>,
    /// How short of memory macOS reports it is; `None` if unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressure: Option<MemoryPressure>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemoryPressure {
    Normal {},
    /// macOS warns of memory pressure.
    Elevated {},
    Critical {},
}

/// What chasm can name and stop as one thing: an agent's runtime, a command
/// an agent started, a shell or its foreground job, or a stray. Its numbers
/// are its processes' sum.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub owner: JobOwner,
    /// The worktree it belongs to: its owner's, or for a stray the one it
    /// works in, which may be one of the snapshot's `removed`. `None` for
    /// an agent or terminal outside every worktree chasm knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeRef>,
    pub role: JobRole,
    /// For an agent's job, the run of the agent it belongs to: what a
    /// stop of the agent the job shows names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunSeq>,
    /// The process that names the job: the agent's CLI, the shell, or the
    /// leader of the command, foreground job or stray.
    pub pid: i32,
    /// When that process started, in microseconds since the epoch; with
    /// `pid`, identifies the job across samples.
    pub start_us: u64,
    /// That process's group.
    pub pgid: i32,
    /// The command it runs, as the user would type it.
    pub command: String,
    /// Its processes, the naming one first.
    pub procs: Vec<JobProc>,
    /// CPU use as a share of one core, so 400 is four cores, over the
    /// latest interval sampled; `None` before a second sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<f32>,
    /// CPU use averaged over the last five minutes; `None` until the job
    /// was sampled for that long.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu5: Option<f32>,
    /// Physical footprint in bytes.
    pub footprint: u64,
    /// Its footprint grew steadily over the last five minutes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub growing: bool,
    /// Why it counts as running away, if it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runaway: Option<Runaway>,
    /// The user asked not to flag it while it runs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dismissed: bool,
    /// The TCP ports its processes listen on, bound to a loopback or
    /// wildcard address, each once: web pages first, then by number. An
    /// agent's runtime has none listed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<Port>,
}

/// A port a job listens on, which a browser reaches as `localhost`.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Port {
    pub port: u16,
    /// What a `GET /` to it found: a web page, or not; `None` until it
    /// answered or if it never did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web: Option<bool>,
    /// Advertised HTTP origin. Consumers should use [`Self::named_origin`]
    /// and fall back to localhost on the original port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named_url: Option<String>,
}

impl std::fmt::Debug for Port {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Port")
            .field("port", &self.port)
            .field("web", &self.web)
            .field("named_url", &self.named_url.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl Port {
    /// A well-formed origin for this web listener, if advertised.
    /// This does not guarantee loopback resolution in an embedded browser.
    pub fn named_origin(&self) -> Option<&str> {
        let origin = self.named_url.as_deref()?;
        (self.web == Some(true) && crate::BrowserUrl::named_origin_port(origin) == Some(self.port))
            .then_some(origin)
    }
}

/// Who started a job.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum JobOwner {
    Agent {
        session: SessionId,
    },
    Terminal {
        terminal: TerminalId,
    },
    /// Nothing chasm started: found by its working directory.
    Stray {},
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum JobRole {
    /// The agent's CLI and the helpers and MCP servers it keeps.
    Runtime {},
    /// Started by an agent's tool call or background shell, or a shell's
    /// background job.
    Command {},
    /// A shell's foreground job.
    Foreground {},
    /// The shell itself.
    Shell {},
    Stray {},
}

/// One process of a job.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobProc {
    pub pid: i32,
    /// The kernel's short name for it.
    pub name: String,
    /// Physical footprint in bytes.
    pub footprint: u64,
}

/// A job using more than a job should for long.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Runaway {
    pub kind: RunawayKind,
    /// When it crossed the threshold, in milliseconds since the epoch.
    pub since_ms: i64,
    /// How far over the threshold it is: 1.5 is half again as much.
    pub over: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunawayKind {
    /// Its five-minute CPU average.
    Cpu {},
    /// Its footprint: high, or growing.
    Memory {},
}

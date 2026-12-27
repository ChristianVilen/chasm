use super::*;

/// Whether `action` is a create whose branch is named from its prompt
/// while it is planned.
pub(super) fn named_on_plan(action: &Action) -> bool {
    matches!(
        action,
        Action::CreateWorktree { name, pr: None, prompt: Some(prompt), .. }
            if name.trim().is_empty() && !prompt.trim().is_empty()
    )
}

/// What naming a branch before planning it came to.
pub(super) enum Named {
    /// `StopWorktreeOp` stopped it.
    Stopped,
    Name(String),
    /// No name in [`NAMING_WAIT`], or none could be found: the asking,
    /// still going or failed, for the naming step.
    Later(Namer),
}

/// Asks for a name for the branch of the create `action_id` from
/// `prompt`, and waits for it for at most [`NAMING_WAIT`] or until a
/// `StopWorktreeOp` for the action.
pub(super) fn name_first(
    shared: &Shared,
    action_id: ActionId,
    profile: &Profile,
    prompt: &str,
) -> Named {
    let (prompt, dir, profile) = (
        prompt.to_owned(),
        shared.paths.data_dir.join("naming"),
        profile.clone(),
    );
    let titles = shared.settings.config().titles.clone();
    let namer = Namer::spawn(move || ask_name(profile, &titles, &prompt, &dir));
    let wait = crate::test_time::or_env("CHASM_TEST_NAMING_WAIT_MS", NAMING_WAIT);
    wait_first(&shared.worktree_ops.naming, action_id, namer, wait)
}

/// Waits up to `wait` for `namer`, registering a stop handle under `action_id`
/// in `naming` while waiting.
pub(super) fn wait_first(
    naming: &Mutex<HashMap<ActionId, Arc<Stop>>>,
    action_id: ActionId,
    namer: Namer,
    wait: Duration,
) -> Named {
    if let Namer::Ready(res) = namer {
        return match res {
            Ok(name) => Named::Name(name),
            Err(e) => Named::Later(Namer::Ready(Err(e))),
        };
    }
    let stop = Stop::new();
    naming.lock().unwrap().insert(action_id, Arc::clone(&stop));
    let outcome = namer.wait_until(&stop, Instant::now() + wait);
    // Under the lock, so a stop that found the entry is seen here.
    let stopped = {
        let mut naming = naming.lock().unwrap();
        if naming
            .get(&action_id)
            .is_some_and(|s| Arc::ptr_eq(s, &stop))
        {
            naming.remove(&action_id);
        }
        stop.is_stopped()
    };
    if stopped {
        return Named::Stopped;
    }
    match outcome {
        WaitOutcome::Stopped => Named::Stopped,
        WaitOutcome::TimedOut => Named::Later(namer),
        WaitOutcome::Ready(Ok(name)) => Named::Name(name),
        WaitOutcome::Ready(Err(e)) => Named::Later(Namer::Ready(Err(e))),
    }
}

/// Shared state between a naming worker thread and its waiter.
pub(super) struct NamingState {
    result: Mutex<Option<Result<String, String>>>,
    ready: Condvar,
}

impl NamingState {
    pub(super) fn new() -> Self {
        Self {
            result: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    pub(super) fn finish(&self, res: Result<String, String>) {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(res);
            self.ready.notify_all();
        }
    }

    pub(super) fn wake(&self) {
        let _guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        self.ready.notify_all();
    }

    pub(super) fn wait(self: &Arc<Self>, stop: &Stop, deadline: Option<Instant>) -> WaitOutcome {
        let _attached = stop.attach(Arc::clone(self));
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if stop.is_stopped() {
                return WaitOutcome::Stopped;
            }
            if let Some(res) = guard.as_ref() {
                return WaitOutcome::Ready(res.clone());
            }
            match deadline {
                Some(deadline) => {
                    let Some(rem) = deadline
                        .checked_duration_since(Instant::now())
                        .filter(|d| !d.is_zero())
                    else {
                        return WaitOutcome::TimedOut;
                    };
                    let (g, _) = self
                        .ready
                        .wait_timeout(guard, rem)
                        .unwrap_or_else(|e| e.into_inner());
                    guard = g;
                }
                None => {
                    guard = self.ready.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
            }
        }
    }
}

/// Delivers a naming worker's result, or records a deterministic error if the
/// worker panics or drops without producing one.
pub(super) struct NamingProducer {
    state: Arc<NamingState>,
    completed: bool,
}

impl NamingProducer {
    pub(super) fn new(state: Arc<NamingState>) -> Self {
        Self {
            state,
            completed: false,
        }
    }

    fn run<F>(mut self, work: F)
    where
        F: FnOnce() -> Result<String, String>,
    {
        let res = work();
        self.completed = true;
        self.state.finish(res);
    }
}

impl Drop for NamingProducer {
    fn drop(&mut self) {
        if !self.completed {
            let message = if thread::panicking() {
                "naming panicked"
            } else {
                "naming ended without a result"
            };
            self.state.finish(Err(message.into()));
        }
    }
}

/// Outcome of waiting on a [`Namer`].
pub(super) enum WaitOutcome {
    Ready(Result<String, String>),
    TimedOut,
    Stopped,
}

/// A branch name being asked for, or an already-known naming result.
#[derive(Clone)]
pub(super) enum Namer {
    Pending(Arc<NamingState>),
    Ready(Result<String, String>),
}

impl Namer {
    pub(super) fn spawn<F>(work: F) -> Self
    where
        F: FnOnce() -> Result<String, String> + Send + 'static,
    {
        Self::spawn_with(work, |task| {
            thread::Builder::new()
                .name("chasmd-naming".into())
                .spawn(task)
        })
    }

    pub(super) fn spawn_with<F, S>(work: F, spawner: S) -> Self
    where
        F: FnOnce() -> Result<String, String> + Send + 'static,
        S: FnOnce(Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<thread::JoinHandle<()>>,
    {
        let state = Arc::new(NamingState::new());
        let producer = NamingProducer::new(Arc::clone(&state));
        let task: Box<dyn FnOnce() + Send + 'static> = Box::new(move || producer.run(work));
        match spawner(task) {
            Ok(_) => Self::Pending(state),
            Err(e) => Self::Ready(Err(format!("cannot start naming: {e}"))),
        }
    }

    pub(super) fn wait_until(&self, stop: &Stop, deadline: Instant) -> WaitOutcome {
        self.wait_inner(stop, Some(deadline))
    }

    pub(super) fn wait(&self, stop: &Stop) -> Option<Result<String, String>> {
        match self.wait_inner(stop, None) {
            WaitOutcome::Ready(res) => Some(res),
            WaitOutcome::Stopped | WaitOutcome::TimedOut => None,
        }
    }

    pub(super) fn wait_inner(&self, stop: &Stop, deadline: Option<Instant>) -> WaitOutcome {
        if stop.is_stopped() {
            return WaitOutcome::Stopped;
        }
        match self {
            Self::Ready(res) => WaitOutcome::Ready(res.clone()),
            Self::Pending(state) => state.wait(stop, deadline),
        }
    }
}

/// Starts naming `op`'s branch from its prompt, if it is a create with
/// its naming step still to run.
pub(super) fn namer(shared: &Shared, op: &Op) -> Option<Namer> {
    let Plan::Create(plan) = &op.plan else {
        return None;
    };
    if !plan.steps[op.from.min(plan.steps.len())..].contains(&chasm_worktree::Step::Name) {
        return None;
    }
    let prompt = op.request.prompt.as_deref()?;
    Some(start_namer(shared, op, prompt))
}

/// Starts a naming worker for `op` and `prompt`, or returns a ready error
/// without spawning if the project profile cannot be resolved or spawning fails.
pub(super) fn start_namer(shared: &Shared, op: &Op, prompt: &str) -> Namer {
    let profile = match crate::profile::of_project(shared, &op.project) {
        Ok(profile) => profile,
        Err(e) => return Namer::Ready(Err(e)),
    };
    let (prompt, dir) = (prompt.to_owned(), shared.paths.data_dir.join("naming"));
    let titles = shared.settings.config().titles.clone();
    Namer::spawn(move || ask_name(profile, &titles, &prompt, &dir))
}

/// Asks the agent of `titles` ([`crate::titles::asker`]), or what
/// [`NAMING_BIN_ENV`] names, for a branch name for `prompt`, in the empty
/// directory `dir`, with the account of the project's `profile`: a prompt
/// stays with the account its project is in. An error names the model or
/// agent asked.
pub(super) fn ask_name(
    profile: Profile,
    titles: &chasm_config::Titles,
    prompt: &str,
    dir: &Path,
) -> Result<String, String> {
    let tools = profile_tools(&profile)?;
    let env: std::collections::BTreeMap<String, String> = tools
        .env
        .iter()
        .filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v.to_str()?.to_owned())))
        .collect();
    let bin = |harness| {
        let own = match harness {
            Harness::Codex => chasm_codex::launch::BIN_ENV,
            Harness::Pi => chasm_pi::launch::BIN_ENV,
            _ => crate::harness::claude::CLAUDE_BIN_ENV,
        };
        std::env::var_os(NAMING_BIN_ENV).or_else(|| std::env::var_os(own))
    };
    let asker = crate::titles::asker(titles, &profile, bin, |_| Ok(env.clone()))
        .map_err(|e| format!("naming: {e}"))?;
    let model = titles.model(asker.harness);
    let instructions = chasm_worktree::naming::INSTRUCTIONS;
    let task = chasm_worktree::naming::task(prompt);
    let args = match asker.harness {
        Harness::Codex => {
            chasm_codex::launch::exec_args(model, &format!("{instructions}\n\n{task}"))
        }
        Harness::Pi => chasm_pi::launch::print_args(model, instructions, &task),
        _ => chasm_worktree::naming::claude_args(
            model.unwrap_or(chasm_config::Titles::CLAUDE_MODEL),
            prompt,
        ),
    };
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    chasm_worktree::naming::ask(
        Path::new(&asker.program),
        dir,
        &tools.env,
        &args,
        NAMING_TIMEOUT,
    )
    .map_err(|e| {
        format!(
            "naming with {}: {e}",
            model.unwrap_or(asker.harness.as_str())
        )
    })
}

/// The naming step: renames the temporary branch to what `namer` found,
/// else to a name from the prompt's first words. Keeps it, saying why,
/// when it can't be renamed safely; fails only if git does.
pub(super) fn name_branch(
    shared: &Shared,
    op: &Op,
    plan: &CreatePlan,
    tools: &Tools,
    namer: Option<Namer>,
    stop: &Stop,
    progress: &Progress,
) -> Result<(), StepError> {
    // Named already, by a run chasmd stopped during before it moved on.
    if !chasm_worktree::create::is_temporary(&plan.branch) {
        return Ok(());
    }
    let Some(prompt) = &op.request.prompt else {
        progress.line(&format!(
            "kept {}: there is no prompt to name it from",
            plan.branch
        ));
        return Ok(());
    };
    let namer = match namer {
        Some(namer) => namer,
        None => start_namer(shared, op, prompt),
    };
    // The answer is waited for until a stop; the model's run then ends at
    // its own timeout.
    let Some(asked) = namer.wait(stop) else {
        return Err(StepError {
            kind: FailKind::Stopped,
            message: "naming the branch was stopped".into(),
            exit_code: None,
        });
    };
    let wanted = match asked {
        Ok(name) => Some(name),
        Err(e) => {
            progress.line(&e);
            chasm_worktree::naming::fallback(prompt)
        }
    };
    let Some(wanted) = wanted else {
        progress.line(&format!("kept {}: no name found", plan.branch));
        return Ok(());
    };
    let name = match plan
        .rename_branch(tools, &wanted)
        .map_err(StepError::failed)?
    {
        Ok(name) => name,
        Err(why) => {
            progress.line(&why);
            return Ok(());
        }
    };
    progress.line(&format!("renamed branch {} to {name}", plan.branch));
    let mut renamed = plan.clone();
    renamed.branch = name.clone();
    let saved = shared.with_db(|db| {
        db.execute(
            "UPDATE worktree_ops SET plan = ?2 WHERE op_id = ?1",
            params![
                op.id.to_string(),
                serde_json::to_string(&Plan::Create(Box::new(renamed))).expect("a plan encodes")
            ],
        )
    });
    if let Err(e) = saved {
        eprintln!(
            "chasmd: cannot record worktree operation {}'s branch: {e}",
            op.id
        );
    }
    progress.update(shared, |row| row.branch = Some(name));
    refresh(shared, &plan.main_root);
    Ok(())
}

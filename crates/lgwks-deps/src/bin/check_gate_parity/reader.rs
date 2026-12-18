//! Reading the workflow the parity check compares with the lane table: its
//! jobs, their command steps and the shell each step runs under.
//!
//! It is not a general YAML parser. It reads exactly the constructs the file
//! uses, and the parity check's own mutation tests are what show a missed
//! construct: a reader that dropped a step would fail them.

/// One workflow step that runs a command.
pub(super) struct Step {
    /// The step's `name:`, or `<job>:run[<n>]` for an unnamed one.
    pub(super) name: String,
    /// The command text.
    pub(super) run: String,
    /// The name of the job the step belongs to.
    pub(super) job: String,
    /// The step's `shell:`, or empty when it names none and its job's applies.
    pub(super) shell: String,
}

/// One workflow job.
pub(super) struct Job {
    /// The job's `name:`, or its id.
    pub(super) name: String,
    /// The steps that run commands.
    pub(super) steps: Vec<Step>,
    /// Every key of the job or of one of its steps that keeps the job's lane
    /// from running or from failing: an `if:` that is always false and a
    /// `continue-on-error: true`, each worded for the report (rule 7).
    pub(super) findings: Vec<String>,
    /// The steps that open with `- run:`: no name to key a lane on, so they sit
    /// outside `steps`, and rule 7 reads them all the same.
    pub(super) loose_runs: Vec<Step>,
    /// The shell a step that names none runs under: the job's `defaults`, else
    /// the workflow's, else `pwsh` on a Windows runner, else empty (bash).
    pub(super) shell: String,
}

/// Whether a block `run:` is being collected, and how it joins its lines.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    /// No block is being collected.
    Idle,
    /// A block that keeps its lines (`|`).
    Literal,
    /// A block that folds its lines into one (`>`).
    Folded,
}

/// Where the `run:` of the step being read went once it was read whole.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pushed {
    /// Not yet read whole.
    Nothing,
    /// To the job's named steps.
    Named,
    /// To the job's `- run:` steps.
    Loose,
}

/// The state of the step being read.
struct Reading {
    /// The jobs finished so far.
    jobs: Vec<Job>,
    /// The current job's id, once one has started.
    job_id: Option<String>,
    /// The current job's `name:`.
    job_name: String,
    /// The current job's steps so far.
    steps: Vec<Step>,
    /// Whether the line is inside the job's `steps:` list.
    in_steps: bool,
    /// The name of the step whose `run:` is next.
    pending_name: Option<String>,
    /// The lines of the `run:` body so far.
    run_lines: Vec<String>,
    /// Whether a block `run:` is being collected, and how it joins its lines.
    block: Block,
    /// How many run steps the job has had.
    run_index: usize,
    /// Whether the `run:` being collected opened a `- run:` step.
    loose: bool,
    /// The `- run:` steps so far.
    loose_runs: Vec<Step>,
    /// The neutering keys found in the current job so far.
    findings: Vec<String>,
    /// How the report names the step being read.
    step_label: String,
    /// How many steps the job has started.
    step_count: usize,
    /// The `shell:` of the step being read, or empty.
    shell: String,
    /// Where the step being read pushed its `run:`, so a `shell:` after the
    /// `run:` still reaches it.
    pushed: Pushed,
    /// The workflow key the line is under (`jobs`, `defaults`, `on`).
    top: String,
    /// The job key the line is under (`runs-on`, `defaults`, `steps`).
    job_key: String,
    /// The workflow's `defaults: run: shell:`, or empty.
    workflow_shell: String,
    /// The current job's `defaults: run: shell:`, or empty.
    job_shell: String,
    /// Whether the current job's `runs-on` or `strategy` names a Windows runner.
    windows: bool,
    /// Whether each finished job names a Windows runner, in order.
    windows_jobs: Vec<bool>,
}

impl Reading {
    /// An empty reading.
    fn new() -> Self {
        Self {
            jobs: Vec::new(),
            job_id: None,
            job_name: String::new(),
            steps: Vec::new(),
            in_steps: false,
            pending_name: None,
            run_lines: Vec::new(),
            block: Block::Idle,
            run_index: 0,
            loose: false,
            loose_runs: Vec::new(),
            findings: Vec::new(),
            step_label: String::new(),
            step_count: 0,
            shell: String::new(),
            pushed: Pushed::Nothing,
            top: String::new(),
            job_key: String::new(),
            workflow_shell: String::new(),
            job_shell: String::new(),
            windows: false,
            windows_jobs: Vec::new(),
        }
    }

    /// Starts the step at `label`; the keys that follow belong to it.
    fn begin_step(&mut self, label: String) {
        self.flush_run();
        self.step_label = label;
        self.step_count = self.step_count.saturating_add(1);
        self.shell.clear();
        self.pushed = Pushed::Nothing;
    }

    /// Records the `shell:` of the step being read, before or after its `run:`.
    fn set_shell(&mut self, value: &str) {
        self.flush_run();
        self.shell = unquote(value);
        let step = match self.pushed {
            Pushed::Named => self.steps.last_mut(),
            Pushed::Loose => self.loose_runs.last_mut(),
            Pushed::Nothing => None,
        };
        if let Some(step) = step {
            step.shell.clone_from(&self.shell);
        }
    }

    /// Records a neutering key of the step being read.
    fn note_step(&mut self, what: &str) {
        self.findings
            .push(format!("step {:?} has {what}", self.step_label));
    }

    /// Starts collecting a `run:` whose value is `value`: a block header opens
    /// a block, anything else is the whole body.
    fn begin_run(&mut self, value: &str) {
        if matches!(value, "" | "|" | "|-" | ">" | ">-" | "|+" | ">+") {
            self.block = if value.starts_with('>') {
                Block::Folded
            } else {
                Block::Literal
            };
            self.run_lines.clear();
        } else {
            self.run_lines = vec![value.to_owned()];
            self.block = Block::Idle;
            self.flush_run();
        }
    }

    /// The current job's id, or empty before the first job.
    fn id(&self) -> String {
        match self.job_id.as_deref() {
            Some(id) => id.to_owned(),
            None => String::new(),
        }
    }

    /// The current job's display name: its `name:`, else its id.
    fn display_name(&self) -> String {
        if self.job_name.is_empty() {
            self.id()
        } else {
            self.job_name.clone()
        }
    }

    /// Ends the `run:` being collected, if any, as a step.
    fn flush_run(&mut self) {
        if self.block == Block::Idle && self.run_lines.is_empty() {
            return;
        }
        let run = if self.block == Block::Folded {
            self.run_lines
                .iter()
                .map(|line| line.trim_end())
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            self.run_lines.join("\n")
        };
        let job = self.display_name();
        let shell = self.shell.clone();
        if self.loose {
            let name = self.step_label.clone();
            self.loose_runs.push(Step {
                name,
                run,
                job,
                shell,
            });
            self.pushed = Pushed::Loose;
        } else {
            let name = match self.pending_name.take() {
                Some(name) => name,
                None => format!("{}:run[{}]", self.id(), self.run_index),
            };
            self.steps.push(Step {
                name,
                run,
                job,
                shell,
            });
            self.pushed = Pushed::Named;
            self.run_index = self.run_index.saturating_add(1);
        }
        self.run_lines.clear();
        self.block = Block::Idle;
        self.loose = false;
    }

    /// Ends the current job.
    fn flush_job(&mut self) {
        if self.job_id.is_none() {
            return;
        }
        self.flush_run();
        let name = self.display_name();
        let steps = std::mem::take(&mut self.steps);
        let findings = std::mem::take(&mut self.findings);
        let loose_runs = std::mem::take(&mut self.loose_runs);
        let shell = std::mem::take(&mut self.job_shell);
        self.jobs.push(Job {
            name,
            steps,
            findings,
            loose_runs,
            shell,
        });
        self.windows_jobs.push(self.windows);
        self.windows = false;
        self.job_key.clear();
        self.job_id = None;
    }

    /// Reads a job line outside its `steps:` list: the job's `defaults` shell
    /// and whether its runner is Windows.
    fn job_line(&mut self, raw: &str) {
        if self.job_key == "defaults" {
            if let Some(value) = keyed(raw, 8, "shell") {
                self.job_shell = unquote(value);
            }
        } else if matches!(self.job_key.as_str(), "runs-on" | "strategy") && names_windows(raw) {
            self.windows = true;
        }
    }

    /// The jobs read, each job's default shell resolved once the workflow's
    /// own `defaults`, which may follow the jobs, is known.
    fn finish(mut self) -> Vec<Job> {
        self.flush_job();
        for (job, windows) in self.jobs.iter_mut().zip(self.windows_jobs) {
            if !job.shell.is_empty() {
                continue;
            }
            if !self.workflow_shell.is_empty() {
                job.shell.clone_from(&self.workflow_shell);
            } else if windows {
                "pwsh".clone_into(&mut job.shell);
            }
        }
        self.jobs
    }
}

/// The key of a mapping line indented exactly `indent` spaces, `key:` with
/// anything after the colon; not a list item, a comment or a quoted key.
fn key_at(line: &str, indent: usize) -> Option<&str> {
    if line.get(..indent)?.chars().any(|ch| ch != ' ') {
        return None;
    }
    let (key, _) = line.get(indent..)?.split_once(':')?;
    let valid = !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    valid.then_some(key)
}

/// The id of a job header line, `  <id>:` and nothing else.
fn job_header(line: &str) -> Option<&str> {
    let id = key_at(line, 2)?;
    (line.trim_end().len() == id.len().saturating_add(3)).then_some(id)
}

/// Whether `line`, its comment gone, names a Windows runner label:
/// `windows-latest`, `windows-2025` or a bare `windows`.
fn names_windows(line: &str) -> bool {
    let line = match line.split_once('#') {
        Some((before, _)) => before,
        None => line,
    };
    line.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '.'))
        .any(|token| token == "windows" || token.starts_with("windows-"))
}

/// The value after `key:` on a line indented exactly `indent` spaces.
fn keyed<'a>(line: &'a str, indent: usize, key: &str) -> Option<&'a str> {
    let rest = line.get(indent..)?;
    if line.get(..indent)?.chars().any(|ch| ch != ' ') {
        return None;
    }
    let rest = rest.strip_prefix(key)?.strip_prefix(':')?;
    Some(rest.trim_start())
}

/// Strips surrounding single or double quotes from a scalar.
fn unquote(value: &str) -> String {
    value
        .trim()
        .trim_matches(|ch| ch == '\'' || ch == '"')
        .to_owned()
}

/// A scalar as GitHub reads it in an `if:` or a boolean key: the comment gone,
/// the quotes gone, a `${{ ... }}` wrapper gone and the spaces collapsed.
fn expression(value: &str) -> String {
    let value = match value.split_once(" #") {
        Some((before, _)) => before,
        None => value,
    };
    let bare = unquote(value);
    let inner = match bare
        .strip_prefix("${{")
        .and_then(|rest| rest.strip_suffix("}}"))
    {
        Some(inner) => inner,
        None => bare.as_str(),
    };
    unquote(inner)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Whether an `if:` value is false whatever the run's context holds.
fn never_runs(value: &str) -> bool {
    let condition = expression(value);
    matches!(condition.as_str(), "false" | "0") || condition.starts_with("false &&")
}

/// What a `key: value` mapping line does to its job or step when it keeps the
/// lane from running (`if:` always false) or from failing the run
/// (`continue-on-error: true`); nothing for any other key.
fn neutering(text: &str) -> Option<&'static str> {
    let (key, value) = text.split_once(':')?;
    match key.trim() {
        "if" if never_runs(value) => Some("an `if:` that is always false"),
        "continue-on-error" if expression(value) == "true" => Some("`continue-on-error: true`"),
        _ => None,
    }
}

/// The neutering key on a line indented exactly `indent` spaces.
fn neutering_at(line: &str, indent: usize) -> Option<&'static str> {
    let head = line.get(..indent)?;
    let rest = line.get(indent..)?;
    if head.chars().any(|ch| ch != ' ') || rest.starts_with(' ') {
        return None;
    }
    neutering(rest)
}

/// Reads the workflow's jobs, their command steps and their default shells.
pub(super) fn read_workflow(text: &str) -> Vec<Job> {
    let mut state = Reading::new();
    for raw in text.lines() {
        if let Some(key) = key_at(raw, 0) {
            state.flush_job();
            key.clone_into(&mut state.top);
            continue;
        }
        if state.top == "defaults" {
            if let Some(value) = keyed(raw, 4, "shell") {
                state.workflow_shell = unquote(value);
            }
            continue;
        }
        if state.top != "jobs" {
            continue;
        }
        if let Some(id) = job_header(raw) {
            state.flush_job();
            state.job_id = Some(id.to_owned());
            state.job_name.clear();
            state.steps.clear();
            state.in_steps = false;
            state.run_index = 0;
            state.step_count = 0;
            state.step_label.clear();
            continue;
        }
        if state.job_id.is_none() {
            continue;
        }
        if let Some(key) = key_at(raw, 4) {
            state.flush_run();
            key.clone_into(&mut state.job_key);
            state.in_steps = false;
        }
        if let Some(value) = keyed(raw, 4, "name")
            && !value.is_empty()
        {
            state.job_name = unquote(value);
            continue;
        }
        if let Some(what) = neutering_at(raw, 4) {
            state.findings.push(format!("the job has {what}"));
            continue;
        }
        if keyed(raw, 4, "steps").is_some_and(str::is_empty) {
            state.in_steps = true;
            continue;
        }
        if !state.in_steps {
            state.job_line(raw);
            continue;
        }
        if let Some(value) = raw.strip_prefix("      - name:")
            && !value.trim().is_empty()
        {
            state.begin_step(unquote(value));
            state.pending_name = Some(unquote(value));
            continue;
        }
        if let Some(entry) = raw.strip_prefix("      - ") {
            state.begin_step(format!("#{}", state.step_count.saturating_add(1)));
            if let Some(what) = neutering(entry) {
                state.note_step(what);
            } else if let Some(value) = entry.strip_prefix("shell:") {
                state.set_shell(value);
            } else if let Some(value) = entry.strip_prefix("run:") {
                state.loose = true;
                state.begin_run(value.trim_start());
            }
            continue;
        }
        if let Some(what) = neutering_at(raw, 8) {
            state.flush_run();
            state.note_step(what);
            continue;
        }
        if let Some(value) = keyed(raw, 8, "run") {
            state.flush_run();
            state.begin_run(value);
            continue;
        }
        if let Some(value) = keyed(raw, 8, "shell") {
            state.set_shell(value);
            continue;
        }
        if state.block != Block::Idle {
            if let Some(body) = raw.strip_prefix("          ") {
                state.run_lines.push(body.to_owned());
            } else if raw.trim().is_empty() {
                state.run_lines.push(String::new());
            } else {
                state.flush_run();
            }
        }
    }
    state.finish()
}

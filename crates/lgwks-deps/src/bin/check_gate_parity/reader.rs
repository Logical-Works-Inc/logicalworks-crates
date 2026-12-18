//! Reading the workflow the parity check compares with the lane table: its
//! jobs, their command steps and the shell each step runs under.
//!
//! It is not a general YAML parser. It reads exactly the constructs the file
//! uses, and the parity check's own mutation tests are what show a missed
//! construct: a reader that dropped a step would fail them. A `run:` it cannot
//! read as the runner does is a finding, never a body read some other way.

mod condition;
mod scalar;

use condition::Truth;
use scalar::{Header, Quoted, State, Style};

/// The indent of a step's keys, and so of the `run:` whose value it reads.
const KEY_INDENT: usize = 8;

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

/// Whether a `run:` is being collected, and how it joins its lines.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    /// Nothing is being collected.
    Idle,
    /// A block that keeps its lines (`|`).
    Literal,
    /// A block that folds its lines into one (`>`).
    Folded,
    /// A plain scalar, which folds the more-indented lines after it.
    Plain,
    /// A quoted scalar, which may span lines.
    Quoted,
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
    /// Whether a `run:` is being collected, and how it joins its lines.
    block: Block,
    /// The indent of the block's lines, 0 until the first line sets it.
    indent: usize,
    /// The quoted scalar being collected.
    quote: Option<Quoted>,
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
            indent: 0,
            quote: None,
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

    /// Starts collecting a `run:` whose value is `value`, as YAML reads it: a
    /// block header opens a block, a quote opens a quoted scalar, anything else
    /// is a plain scalar that the more-indented lines after it continue.
    fn begin_run(&mut self, value: &str) {
        self.run_lines.clear();
        self.indent = 0;
        self.quote = None;
        let value = value.trim();
        match scalar::header(value) {
            Header::Block(style, indent) => {
                self.block = match style {
                    Style::Literal => Block::Literal,
                    Style::Folded => Block::Folded,
                };
                if indent > 0 {
                    self.indent = KEY_INDENT.saturating_add(indent);
                }
            }
            Header::Bad => {
                self.unreadable();
                self.block = Block::Literal;
            }
            Header::Other => self.begin_flow(value),
        }
    }

    /// Starts a quoted or plain scalar.
    fn begin_flow(&mut self, value: &str) {
        for mark in ['"', '\''] {
            if let Some(rest) = value.strip_prefix(mark) {
                self.quote = Some(Quoted::open(mark, rest));
                self.block = Block::Quoted;
                self.settle_quote();
                return;
            }
        }
        let text = match value.split_once(" #") {
            Some((before, _)) => before.trim(),
            None if value.starts_with('#') => "",
            None => value,
        };
        if text.starts_with(['&', '*', '!', '%', '@', '`', '[', '{']) {
            self.unreadable();
        }
        if !text.is_empty() {
            self.run_lines.push(text.to_owned());
        }
        self.block = Block::Plain;
    }

    /// Ends the quoted scalar once it has closed or gone bad.
    fn settle_quote(&mut self) {
        match self.quote.as_ref().map(Quoted::state) {
            Some(State::Closed) => self.flush_run(),
            Some(State::Bad) => {
                self.unreadable();
                self.flush_run();
            }
            Some(State::Open) | None => {}
        }
    }

    /// Records a `run:` of the step being read that the reader does not read.
    fn unreadable(&mut self) {
        self.note_step(
            "a `run:` the gate does not read as the runner does: an alias, tag, flow \
             collection, block header or escape it does not know, or a quote it never closes",
        );
    }

    /// Reads one line of the `run:` being collected, or ends it.
    fn collect(&mut self, raw: &str) {
        if self.block == Block::Quoted {
            if let Some(quote) = self.quote.as_mut() {
                quote.feed(raw);
            }
            self.settle_quote();
            return;
        }
        let text = raw.trim_start_matches(' ');
        let pad = raw.len().saturating_sub(text.len());
        if text.trim().is_empty() {
            self.run_lines.push(String::new());
        } else if pad <= KEY_INDENT || (self.block == Block::Plain && text.starts_with('#')) {
            self.flush_run();
        } else if self.block == Block::Plain {
            let (line, ended) = match text.split_once(" #") {
                Some((before, _)) => (before.trim(), true),
                None => (text.trim(), false),
            };
            self.run_lines.push(line.to_owned());
            if ended {
                self.flush_run();
            }
        } else {
            if self.indent == 0 {
                self.indent = pad;
            }
            match raw.get(self.indent..) {
                Some(body) if pad >= self.indent => self.run_lines.push(body.to_owned()),
                Some(_) | None => self.flush_run(),
            }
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
        let run = match self.block {
            Block::Folded | Block::Plain => scalar::fold(&self.run_lines),
            Block::Quoted => match self.quote.take() {
                Some(quote) => {
                    if quote.state() == State::Open {
                        self.unreadable();
                    }
                    quote.text().to_owned()
                }
                None => String::new(),
            },
            Block::Literal | Block::Idle => self.run_lines.join("\n"),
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

/// What a `key: value` mapping line does to its job or step when it keeps the
/// lane from running (an `if:` that is false in every run) or from failing the
/// run (a `continue-on-error:` that is not provably false); nothing for any
/// other key. An `if:` it cannot read at all is refused too, since it may be
/// either.
fn neutering(text: &str) -> Option<&'static str> {
    let (key, value) = text.split_once(':')?;
    match key.trim() {
        "if" if condition::truth(value) == Truth::False => {
            Some("an `if:` that is always false, so it never runs")
        }
        "if" if condition::unread(value) => Some("an `if:` the gate cannot read"),
        "continue-on-error" if condition::truth(value) != Truth::False => Some(
            "a `continue-on-error:` the gate cannot prove false (`continue-on-error: true` \
             reports a failed step green)",
        ),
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
            state.collect(raw);
        }
    }
    state.finish()
}

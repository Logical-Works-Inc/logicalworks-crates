//! The graphs: PERFORM, CALL, file and field flow, and job to dataset (#777).
//!
//! Every graph is built from the parsed statements, never from drum memory:
//! a PERFORM edge runs from the paragraph holding it to the performed
//! paragraph, with the THRU end named beside it; a GO TO is a transfer edge
//! in the same graph, marked as one. A CALL edge runs from the holding
//! paragraph to the literal, or to no target for a dynamic call: the unknown
//! stays unknown. Data flow reads the SELECT, FD, READ, WRITE and MOVE
//! family: a file read names its INTO field, a record written names its FROM
//! field, and a MOVE names its movement. A job graph runs job to step, step
//! to program or procedure, and step to dataset, one edge per fact.

use std::collections::HashSet;

use super::cobol::{CallTarget, CobolProgram, FileUse, Statement, StatementKind};
use super::error::LegacyError;
use super::jcl::Job;
use super::{LegacyLimits, LineRange};

/// The PERFORM graph: one edge per PERFORM and GO TO, in source order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct PerformGraph {
    /// The edges in source order.
    pub(crate) edges: Vec<PerformEdge>,
}

/// How control moves: a PERFORM or a GO TO.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transfer {
    /// A PERFORM transfer.
    Perform,
    /// A GO TO transfer.
    GoTo,
}

/// One PERFORM or GO TO transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct PerformEdge {
    /// The paragraph holding the statement, or the mainline marker.
    pub(crate) from: String,
    /// The performed paragraph, the THRU end beside it, or the GO target.
    pub(crate) to: String,
    /// How control moves.
    pub(crate) via: Transfer,
    /// The lines the statement spans.
    pub(crate) lines: LineRange,
}

/// The CALL graph: one edge per CALL, in source order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct CallGraph {
    /// The edges in source order.
    pub(crate) edges: Vec<CallEdge>,
}

/// One CALL transfer: to a literal, or to no target when dynamic.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct CallEdge {
    /// The paragraph holding the statement, or the mainline marker.
    pub(crate) from: String,
    /// The called program, or `None` for a dynamic call with no target.
    pub(crate) to: Option<String>,
    /// The lines the statement spans.
    pub(crate) lines: LineRange,
}

/// The file and field flow: what each statement reads, writes and moves.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct DataFlow {
    /// The files read: OPEN INPUT and I-O, and READ. A SELECT only declares a
    /// file, so it is never counted as a read.
    pub(crate) reads: Vec<FlowRead>,
    /// The records written: WRITE and REWRITE, with their FROM fields.
    pub(crate) writes: Vec<FlowWrite>,
    /// The field movements: READ INTO, WRITE FROM, MOVE, COMPUTE, ADD and
    /// SUBTRACT targets.
    pub(crate) moves: Vec<FieldMove>,
}

/// One file read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct FlowRead {
    /// The file read.
    pub(crate) file: String,
    /// The INTO field, when one is named.
    pub(crate) into_field: Option<String>,
    /// The lines the statement spans.
    pub(crate) lines: LineRange,
}

/// One record written.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct FlowWrite {
    /// The record written.
    pub(crate) record: String,
    /// The FROM field, when one is named.
    pub(crate) from_field: Option<String>,
    /// The lines the statement spans.
    pub(crate) lines: LineRange,
}

/// One field movement.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct FieldMove {
    /// The source field, or the statement kind that produced the value.
    pub(crate) from_field: String,
    /// The target field.
    pub(crate) to_field: String,
    /// The lines the statement spans.
    pub(crate) lines: LineRange,
}

/// The job graph: job to step, step to program, step to dataset.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct JobGraph {
    /// The edges in source order.
    pub(crate) edges: Vec<JobEdge>,
}

/// One job edge: a step, its program, or one of its datasets.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct JobEdge {
    /// The edge source: the job, the step, or the dataset for a read.
    pub(crate) from: String,
    /// The edge target: the step, the program, or the dataset for a write.
    pub(crate) to: String,
    /// The lines the card spans.
    pub(crate) lines: LineRange,
}

/// Builds the PERFORM graph of `program`: PERFORM and GO TO transfers.
///
/// # Errors
///
/// [`LegacyError::TooManyEdges`] past the edge ceiling.
pub(crate) fn perform_graph(
    program: &CobolProgram,
    limits: &LegacyLimits,
) -> Result<PerformGraph, LegacyError> {
    let mut edges: Vec<PerformEdge> = Vec::new();
    for (holder, statement) in held(program) {
        let edge = match role(&statement.kind) {
            Role::Perform { target, thru } => target.map(|name| PerformEdge {
                from: String::from(holder),
                to: thru_name(name.as_str(), thru.clone()),
                via: Transfer::Perform,
                lines: statement.lines,
            }),
            Role::GoTo(target) => Some(PerformEdge {
                from: String::from(holder),
                to: target.clone(),
                via: Transfer::GoTo,
                lines: statement.lines,
            }),
            Role::Call(_) | Role::Cics(_) | Role::Flow(_) | Role::Copy | Role::Inert => None,
        };
        if let Some(edge) = edge {
            limits.check_edges(edges.len().saturating_add(1))?;
            edges.push(edge);
        }
    }
    Ok(PerformGraph { edges })
}

/// The edge target of a PERFORM: the paragraph, with its THRU end beside it.
fn thru_name(target: &str, thru: Option<String>) -> String {
    match thru {
        Some(end) => format!("{target} THRU {end}"),
        None => String::from(target),
    }
}

/// What the graphs read of a statement. `role` places every kind once, so a
/// new kind is a compile error there and each graph matches only these roles.
enum Role<'k> {
    /// `PERFORM`: the paragraph, absent for an inline PERFORM, and its THRU end.
    Perform {
        /// The performed paragraph.
        target: Option<&'k String>,
        /// The THRU end.
        thru: &'k Option<String>,
    },
    /// `GO TO`: the paragraph control passes to.
    GoTo(&'k String),
    /// `CALL`: a named program or a dynamic gap.
    Call(&'k CallTarget),
    /// `EXEC CICS`: the program a literal names.
    Cics(Option<&'k String>),
    /// A statement that moves data between files and fields.
    Flow(Flow<'k>),
    /// `COPY`: spliced before the graphs read the program.
    Copy,
    /// Every kind no graph reads.
    Inert,
}

/// The data a statement moves.
enum Flow<'k> {
    /// `OPEN`: each file with its read and write mode.
    Open(&'k [FileUse]),
    /// `READ file [INTO field]`.
    Read {
        /// The file read.
        file: &'k String,
        /// The INTO field.
        into_field: &'k Option<String>,
    },
    /// `WRITE record [FROM field]`.
    Write {
        /// The record written.
        record: &'k String,
        /// The FROM field.
        from_field: &'k Option<String>,
    },
    /// `REWRITE record`.
    Rewrite(&'k String),
    /// `MOVE`, `COMPUTE`, `ADD` and `SUBTRACT`: the fields assigned.
    Assign(&'k [String]),
}

/// The role `kind` plays in the graphs.
fn role(kind: &StatementKind) -> Role<'_> {
    match *kind {
        StatementKind::Perform {
            ref target,
            ref thru,
            conditional: _,
        } => Role::Perform {
            target: target.as_ref(),
            thru,
        },
        StatementKind::GoTo { ref target } => Role::GoTo(target),
        StatementKind::Call { ref target } => Role::Call(target),
        StatementKind::ExecCics { ref program, .. } => Role::Cics(program.as_ref()),
        StatementKind::Open { ref files } => Role::Flow(Flow::Open(files)),
        StatementKind::Read {
            ref file,
            ref into_field,
        } => Role::Flow(Flow::Read { file, into_field }),
        StatementKind::Write {
            ref record,
            ref from_field,
        } => Role::Flow(Flow::Write { record, from_field }),
        StatementKind::Rewrite { ref record } => Role::Flow(Flow::Rewrite(record)),
        StatementKind::Move { ref targets }
        | StatementKind::Compute { ref targets }
        | StatementKind::Add { ref targets }
        | StatementKind::Subtract { ref targets } => Role::Flow(Flow::Assign(targets)),
        StatementKind::Copy { .. } => Role::Copy,
        StatementKind::Delete { .. }
        | StatementKind::Close { .. }
        | StatementKind::Select { .. }
        | StatementKind::FileDesc { .. }
        | StatementKind::ExecSql { .. }
        | StatementKind::Other { .. } => Role::Inert,
    }
}

/// Each statement of `program` with the paragraph that holds it, `(mainline)`
/// before the first paragraph opens.
fn held(program: &CobolProgram) -> impl Iterator<Item = (&str, &Statement)> {
    let names = paragraph_names(program);
    program
        .statements
        .iter()
        .scan("(mainline)", move |holder, statement| {
            if let Some(opened) = paragraph_opened(&names, statement.text.as_str()) {
                *holder = opened;
            }
            Some((*holder, statement))
        })
}

/// The paragraph names of `program`: the table that owns which statement
/// opens a paragraph.
fn paragraph_names(program: &CobolProgram) -> HashSet<&str> {
    program
        .paragraphs
        .iter()
        .map(|held| held.name.as_str())
        .collect()
}

/// The paragraph `text` opens, when it is at most two words and the table
/// holds its first: a statement that shares a name never moves the holder.
fn paragraph_opened<'names>(names: &HashSet<&'names str>, text: &str) -> Option<&'names str> {
    let mut words = text.split_whitespace();
    let first = words.next()?;
    if words.nth(1).is_some() {
        return None;
    }
    let upper = super::uppercased(first);
    names.get(super::stripped(upper.as_str())).copied()
}

/// Builds the CALL graph of `program`: CALL literals and dynamic gaps.
///
/// # Errors
///
/// [`LegacyError::TooManyEdges`] past the edge ceiling.
pub(crate) fn call_graph(
    program: &CobolProgram,
    limits: &LegacyLimits,
) -> Result<CallGraph, LegacyError> {
    let mut edges: Vec<CallEdge> = Vec::new();
    for (holder, statement) in held(program) {
        let edge = match role(&statement.kind) {
            Role::Call(target) => match *target {
                CallTarget::Literal(ref name) => Some(CallEdge {
                    from: String::from(holder),
                    to: Some(name.clone()),
                    lines: statement.lines,
                }),
                CallTarget::Dynamic => Some(CallEdge {
                    from: String::from(holder),
                    to: None,
                    lines: statement.lines,
                }),
            },
            Role::Cics(linked) => linked.map(|name| CallEdge {
                from: String::from(holder),
                to: Some(name.clone()),
                lines: statement.lines,
            }),
            Role::Perform { .. } | Role::GoTo(_) | Role::Flow(_) | Role::Copy | Role::Inert => None,
        };
        if let Some(edge) = edge {
            limits.check_edges(edges.len().saturating_add(1))?;
            edges.push(edge);
        }
    }
    Ok(CallGraph { edges })
}

/// Builds the data flow of `program`: file reads and writes with their
/// fields, and every field movement the MOVE family names.
///
/// # Errors
///
/// [`LegacyError::TooManyEdges`] past the edge ceiling.
pub(crate) fn data_flow(
    program: &CobolProgram,
    limits: &LegacyLimits,
) -> Result<DataFlow, LegacyError> {
    let mut flow = DataFlow {
        reads: Vec::new(),
        writes: Vec::new(),
        moves: Vec::new(),
    };
    for statement in program.statements.iter() {
        let moved = match role(&statement.kind) {
            Role::Flow(moved) => moved,
            Role::Perform { .. }
            | Role::GoTo(_)
            | Role::Call(_)
            | Role::Cics(_)
            | Role::Copy
            | Role::Inert => continue,
        };
        match moved {
            Flow::Open(files) => {
                for entry in files.iter() {
                    if entry.read {
                        limits.check_edges(flow.reads.len().saturating_add(1))?;
                        flow.reads.push(FlowRead {
                            file: entry.name.clone(),
                            into_field: None,
                            lines: statement.lines,
                        });
                    }
                    if entry.write {
                        limits.check_edges(flow.writes.len().saturating_add(1))?;
                        flow.writes.push(FlowWrite {
                            record: entry.name.clone(),
                            from_field: None,
                            lines: statement.lines,
                        });
                    }
                }
            }
            Flow::Read { file, into_field } => {
                limits.check_edges(flow.reads.len().saturating_add(1))?;
                flow.reads.push(FlowRead {
                    file: file.clone(),
                    into_field: into_field.clone(),
                    lines: statement.lines,
                });
                if let Some(field) = into_field.clone() {
                    limits.check_edges(flow.moves.len().saturating_add(1))?;
                    flow.moves.push(FieldMove {
                        from_field: file.clone(),
                        to_field: field,
                        lines: statement.lines,
                    });
                }
            }
            Flow::Write { record, from_field } => {
                limits.check_edges(flow.writes.len().saturating_add(1))?;
                flow.writes.push(FlowWrite {
                    record: record.clone(),
                    from_field: from_field.clone(),
                    lines: statement.lines,
                });
                if let Some(field) = from_field.clone() {
                    limits.check_edges(flow.moves.len().saturating_add(1))?;
                    flow.moves.push(FieldMove {
                        from_field: field,
                        to_field: record.clone(),
                        lines: statement.lines,
                    });
                }
            }
            Flow::Rewrite(record) => {
                limits.check_edges(flow.writes.len().saturating_add(1))?;
                flow.writes.push(FlowWrite {
                    record: record.clone(),
                    from_field: None,
                    lines: statement.lines,
                });
            }
            Flow::Assign(targets) => {
                for target in targets.iter() {
                    limits.check_edges(flow.moves.len().saturating_add(1))?;
                    flow.moves.push(FieldMove {
                        from_field: String::from("(statement)"),
                        to_field: target.clone(),
                        lines: statement.lines,
                    });
                }
            }
        }
    }
    Ok(flow)
}

/// Builds the job graph of `job`: job to step, step to program or procedure,
/// and step to dataset, one edge per fact.
///
/// # Errors
///
/// [`LegacyError::TooManyEdges`] past the edge ceiling.
pub(crate) fn job_graph(job: &Job, limits: &LegacyLimits) -> Result<JobGraph, LegacyError> {
    let mut edges: Vec<JobEdge> = Vec::new();
    for step in job.steps.iter() {
        limits.check_edges(edges.len().saturating_add(1))?;
        edges.push(JobEdge {
            from: job.name.clone(),
            to: step.core.name.clone(),
            lines: step.lines,
        });
        if let Some(program) = step.core.program.clone() {
            limits.check_edges(edges.len().saturating_add(1))?;
            edges.push(JobEdge {
                from: step.core.name.clone(),
                to: program,
                lines: step.lines,
            });
        } else if let Some(procedure) = step.core.procedure.clone() {
            limits.check_edges(edges.len().saturating_add(1))?;
            edges.push(JobEdge {
                from: step.core.name.clone(),
                to: procedure,
                lines: step.lines,
            });
        }
        for dataset in step.core.datasets.iter() {
            let dsn = match dataset.dsn.clone() {
                Some(name) => name,
                None => String::from("(instream)"),
            };
            if dataset.reads {
                limits.check_edges(edges.len().saturating_add(1))?;
                edges.push(JobEdge {
                    from: dsn.clone(),
                    to: step.core.name.clone(),
                    lines: dataset.lines,
                });
            }
            if dataset.writes {
                limits.check_edges(edges.len().saturating_add(1))?;
                edges.push(JobEdge {
                    from: step.core.name.clone(),
                    to: dsn,
                    lines: dataset.lines,
                });
            }
        }
    }
    Ok(JobGraph { edges })
}

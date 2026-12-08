use regex::{Captures, Regex};
use serde::Serialize;

use super::config::{compile, valid_name};
use super::{ItemStatus, NamingInput, OrganizerError, RenameOperation, RenamePipeline, RenameStep};

const MAX_VALUE_BYTES: usize = 1024;
const MAX_TRACE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PipelineTarget {
    Folder,
    Filename,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StepStatus {
    Applied,
    Disabled,
    NoMatch,
    RequiredMatchMissing,
    Ambiguous,
    OutputLimit,
}

#[derive(Debug, Clone, Serialize)]
pub struct RenameStepTrace {
    pub index: usize,
    pub name: String,
    pub input: String,
    pub output: Option<String>,
    pub status: StepStatus,
}

#[derive(Debug, Clone, Serialize)]
pub struct NamingTrace {
    pub source_id: String,
    pub source_name: String,
    pub target: PipelineTarget,
    pub input_source: NamingInput,
    pub input: String,
    pub output: Option<String>,
    pub status: ItemStatus,
    pub steps: Vec<RenameStepTrace>,
}

pub(super) struct TraceCollector {
    enabled: bool,
    bytes: usize,
    pub exceeded: bool,
    pub traces: Vec<NamingTrace>,
}
impl TraceCollector {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            bytes: 0,
            exceeded: false,
            traces: vec![],
        }
    }
    fn push(&mut self, trace: NamingTrace) {
        let bytes = trace.input.len()
            + trace.output.as_ref().map_or(0, String::len)
            + trace.source_id.len()
            + trace.source_name.len()
            + 256
            + trace
                .steps
                .iter()
                .map(|s| {
                    s.input.len() + s.output.as_ref().map_or(0, String::len) + s.name.len() + 128
                })
                .sum::<usize>();
        self.bytes += bytes;
        if self.bytes > MAX_TRACE_BYTES {
            self.exceeded = true;
        }
        if !self.exceeded {
            self.traces.push(trace);
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct CompiledPipeline {
    steps: Vec<CompiledStep>,
}
#[derive(Debug, Clone)]
struct CompiledStep {
    config: RenameStep,
    regex: Option<Regex>,
    template: Vec<TemplatePiece>,
}
#[derive(Debug, Clone)]
enum TemplatePiece {
    Literal(String),
    Capture(usize),
}

impl CompiledPipeline {
    pub fn new(pipeline: &RenamePipeline, target: PipelineTarget) -> Result<Self, OrganizerError> {
        if pipeline.steps.len() > 32 {
            return Err(OrganizerError::InvalidRule(
                "pipelines allow at most 32 steps",
            ));
        }
        let steps = pipeline
            .steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                let validate = || {
                    if step.name.is_empty()
                        || step.name.len() > 64
                        || step.name.trim() != step.name
                        || step.name.chars().any(char::is_control)
                    {
                        return Err(OrganizerError::InvalidRule(
                            "step names must be 1..64 bytes without control characters",
                        ));
                    }
                    // Disabled steps are validated too, so enabling cannot expose latent errors.
                    let (regex, template) = match &step.operation {
                        RenameOperation::Replace {
                            pattern,
                            replacement,
                            ..
                        }
                        | RenameOperation::Extract {
                            pattern,
                            replacement,
                        } => {
                            let regex = compile(pattern)?;
                            let template = parse_template(replacement, &regex)?;
                            (Some(regex), template)
                        }
                        _ => (None, vec![]),
                    };
                    Ok(CompiledStep {
                        config: step.clone(),
                        regex,
                        template,
                    })
                };
                validate().map_err(|error| OrganizerError::InvalidStep {
                    pipeline: match target {
                        PipelineTarget::Folder => "folder",
                        PipelineTarget::Filename => "filename",
                    },
                    index: index + 1,
                    reason: match error {
                        OrganizerError::InvalidRule(reason) => reason,
                        _ => "invalid operation",
                    },
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { steps })
    }

    pub fn run(
        &self,
        input: &str,
        source: (&str, &str),
        target: PipelineTarget,
        input_source: NamingInput,
        collector: &mut TraceCollector,
    ) -> Result<String, ItemStatus> {
        let mut value = input.to_owned();
        let mut trace = (collector.enabled && !collector.exceeded).then(|| NamingTrace {
            source_id: source.0.into(),
            source_name: source.1.into(),
            target,
            input_source,
            input: input.into(),
            output: None,
            status: ItemStatus::Ready,
            steps: vec![],
        });
        let mut result = Ok(());
        for (i, step) in self.steps.iter().enumerate() {
            let applied = step.apply(&value);
            if let Some(trace) = &mut trace {
                trace.steps.push(RenameStepTrace {
                    index: i + 1,
                    name: step.config.name.clone(),
                    input: value.clone(),
                    output: applied.as_ref().ok().map(|(output, _)| output.clone()),
                    status: match &applied {
                        Ok((_, status)) => *status,
                        Err(status) => *status,
                    },
                });
            }
            match applied {
                Ok((output, _)) => value = output,
                Err(status) => {
                    result = Err(match status {
                        StepStatus::Ambiguous => match target {
                            PipelineTarget::Folder => ItemStatus::SkipAmbiguousFolder,
                            PipelineTarget::Filename => ItemStatus::SkipFilenameConflict,
                        },
                        StepStatus::RequiredMatchMissing => ItemStatus::SkipUnmatched,
                        _ => ItemStatus::SkipInvalidName,
                    });
                    break;
                }
            }
        }
        if result.is_ok() && !valid_name(&value) {
            result = Err(ItemStatus::SkipInvalidName);
        }
        if let Some(mut trace) = trace {
            trace.status = result.err().unwrap_or(ItemStatus::Ready);
            trace.output = result.is_ok().then(|| value.clone());
            collector.push(trace);
        }
        result.map(|()| value)
    }
}

impl CompiledStep {
    fn apply(&self, value: &str) -> Result<(String, StepStatus), StepStatus> {
        if !self.config.enabled {
            return Ok((value.into(), StepStatus::Disabled));
        }
        let (output, status) = match &self.config.operation {
            RenameOperation::Uppercase {} => (value.to_uppercase(), StepStatus::Applied),
            RenameOperation::Lowercase {} => (value.to_lowercase(), StepStatus::Applied),
            RenameOperation::Replace {
                replace_all,
                require_match,
                ..
            } => {
                let regex = self.regex.as_ref().ok_or(StepStatus::OutputLimit)?;
                let mut output = String::new();
                let mut end = 0;
                let mut matched = false;
                for captures in regex.captures_iter(value) {
                    let whole = captures.get(0).ok_or(StepStatus::OutputLimit)?;
                    append(&mut output, &value[end..whole.start()])?;
                    expand(&mut output, &self.template, &captures)?;
                    end = whole.end();
                    matched = true;
                    if !replace_all {
                        break;
                    }
                }
                if !matched && *require_match {
                    return Err(StepStatus::RequiredMatchMissing);
                }
                append(&mut output, &value[end..])?;
                (
                    output,
                    if matched {
                        StepStatus::Applied
                    } else {
                        StepStatus::NoMatch
                    },
                )
            }
            RenameOperation::Extract { .. } => {
                let regex = self.regex.as_ref().ok_or(StepStatus::OutputLimit)?;
                let mut first = None;
                for captures in regex.captures_iter(value) {
                    let mut output = String::new();
                    expand(&mut output, &self.template, &captures)?;
                    if first.as_ref().is_some_and(|previous| *previous != output) {
                        return Err(StepStatus::Ambiguous);
                    }
                    first = Some(output);
                }
                (
                    first.ok_or(StepStatus::RequiredMatchMissing)?,
                    StepStatus::Applied,
                )
            }
        };
        if output.len() > MAX_VALUE_BYTES {
            return Err(StepStatus::OutputLimit);
        }
        Ok((output, status))
    }
}

fn append(output: &mut String, value: &str) -> Result<(), StepStatus> {
    if output.len() + value.len() > MAX_VALUE_BYTES {
        return Err(StepStatus::OutputLimit);
    }
    output.push_str(value);
    Ok(())
}
fn expand(
    output: &mut String,
    pieces: &[TemplatePiece],
    captures: &Captures<'_>,
) -> Result<(), StepStatus> {
    for piece in pieces {
        match piece {
            TemplatePiece::Literal(value) => append(output, value)?,
            TemplatePiece::Capture(index) => {
                append(output, captures.get(*index).map_or("", |m| m.as_str()))?
            }
        }
    }
    Ok(())
}

/// Strict Rust-regex style references: $0, $1, ${1}, $name, ${name}, and $$.
/// Unknown captures are rejected rather than silently erased.
fn parse_template(value: &str, regex: &Regex) -> Result<Vec<TemplatePiece>, OrganizerError> {
    let invalid = || {
        OrganizerError::InvalidRule(
            "replacement has an invalid capture reference; use ${1}, ${name} or $$",
        )
    };
    if value.len() > 1024 || value.chars().any(char::is_control) {
        return Err(OrganizerError::InvalidRule(
            "replacements allow at most 1024 bytes without control characters",
        ));
    }
    let mut pieces = vec![];
    let mut remaining = value;
    while let Some(dollar) = remaining.find('$') {
        pieces.push(TemplatePiece::Literal(remaining[..dollar].into()));
        remaining = &remaining[dollar + 1..];
        if let Some(tail) = remaining.strip_prefix('$') {
            pieces.push(TemplatePiece::Literal("$".into()));
            remaining = tail;
            continue;
        }
        let name;
        if let Some(tail) = remaining.strip_prefix('{') {
            let end = tail.find('}').ok_or_else(invalid)?;
            name = &tail[..end];
            remaining = &tail[end + 1..];
        } else {
            let end = remaining
                .bytes()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
                .count();
            name = &remaining[..end];
            remaining = &remaining[end..];
        }
        if name.is_empty() {
            return Err(invalid());
        }
        let index = if name.bytes().all(|c| c.is_ascii_digit()) {
            name.parse::<usize>()
                .ok()
                .filter(|i| *i < regex.captures_len())
        } else {
            regex.capture_names().position(|n| n == Some(name))
        }
        .ok_or_else(invalid)?;
        pieces.push(TemplatePiece::Capture(index));
    }
    pieces.push(TemplatePiece::Literal(remaining.into()));
    Ok(pieces)
}

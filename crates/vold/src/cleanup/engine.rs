use super::validation::CompletionError;
use super::{
    BudgetError, BudgetMode, BudgetPlanner, CancellationHandle, ChunkResult, Cleanup,
    CommandFailure, CommandRequest, Entry, LlmTransport, PreparationError, PreparedText, Profile,
    RuleCleaner, TransportError, UtteranceResult,
};
use crate::supervision::Deadline;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use vold_contract::FallbackReason;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LlmAvailability {
    Disabled,
    Unavailable,
    Ready,
}
#[derive(Default)]
struct FlagContext {
    quote: Option<char>,
}
impl FlagContext {
    fn has_flag(&mut self, text: &str) -> bool {
        let mut outside = String::new();
        for (index, c) in text.char_indices() {
            let previous = text[..index].chars().next_back();
            let next = text[index + c.len_utf8()..].chars().next();
            let apostrophe = matches!(c, '\'' | '’')
                && previous.is_some_and(char::is_alphanumeric)
                && next.is_some_and(char::is_alphanumeric);
            match (self.quote, c) {
                (None, '"') => {
                    self.quote = Some('"');
                    outside.push('\n');
                }
                (None, '“') => {
                    self.quote = Some('”');
                    outside.push('\n');
                }
                (None, '‘') => {
                    self.quote = Some('’');
                    outside.push('\n');
                }
                (None, '\'' | '`') if !previous.is_some_and(char::is_alphanumeric) => {
                    self.quote = Some(c);
                    outside.push('\n');
                }
                (Some(end), c) if c == end && !apostrophe => {
                    self.quote = None;
                    outside.push('\n');
                }
                (Some(_), _) => (),
                (None, '.' | '!' | '?' | '\n' | '\r') => outside.push('\n'),
                (None, c) if c.is_alphanumeric() => outside.extend(c.to_lowercase()),
                (None, _) => outside.push(' '),
            }
        }
        outside.lines().any(|line| {
            let words: Vec<_> = line.split_whitespace().collect();
            words.windows(4).enumerate().any(|(i, w)| {
                let frame = w[0] == "flag"
                    || (w[0] == "with"
                        && i >= 2
                        && words[..i - 1]
                            .iter()
                            .any(|w| matches!(*w, "run" | "invoke" | "execute" | "launch"))
                        && words[..i]
                            .iter()
                            .any(|w| matches!(*w, "command" | "terminal" | "cli")));
                frame && matches!(w[1], "dash" | "double") && w[2] == "dash"
            })
        })
    }
}
pub struct CleanupPipeline {
    profile: Profile,
    entries: Vec<Entry>,
    socket: PathBuf,
    availability: LlmAvailability,
    duration: Duration,
    progress: Vec<(usize, usize)>,
    progress_handler: Option<Box<dyn FnMut(usize, usize) + Send>>,
    cancellation: CancellationHandle,
    chunk_durations: Vec<Duration>,
}
impl CleanupPipeline {
    pub fn new(
        profile: Profile,
        entries: Vec<Entry>,
        socket: impl Into<PathBuf>,
        availability: LlmAvailability,
        duration: Duration,
    ) -> Self {
        Self {
            profile,
            entries,
            socket: socket.into(),
            availability,
            duration,
            progress: Vec::new(),
            progress_handler: None,
            cancellation: CancellationHandle::new(),
            chunk_durations: Vec::new(),
        }
    }
    /// Completed long-chunk intervals, excluding the global chunk-planning pass.
    pub(crate) fn chunk_durations(&self) -> &[Duration] {
        &self.chunk_durations
    }
    pub fn progress(&self) -> &[(usize, usize)] {
        &self.progress
    }
    pub fn set_progress_handler(&mut self, handler: impl FnMut(usize, usize) + Send + 'static) {
        self.progress_handler = Some(Box::new(handler));
    }
    /// A new pipeline owns a fresh latch for one utterance; clone before starting work.
    pub fn cancellation_handle(&self) -> CancellationHandle {
        self.cancellation.clone()
    }
    fn prompt(&self) -> &'static str {
        match self.profile {
            Profile::Code => "Clean speech disfluencies while preserving meaning. Keep original casing and final punctuation. Preserve all snippet sentinels exactly.",
            _ => "Clean speech disfluencies while preserving meaning. Capitalize sentences and add final punctuation. Preserve all snippet sentinels exactly.",
        }
    }
    fn prompt_for(&self, transcript: &str, context: &mut FlagContext) -> String {
        let mut prompt = self.prompt().to_owned();
        if context.has_flag(transcript) {
            prompt.push_str(" In a CLI flag, spoken “dash dash” or “double dash” denotes “--”, and spoken “dash” between flag-name components denotes “-”. Keep the dictated name; do not invent components. Example: “run tool with dash dash dry dash run” → “run tool with --dry-run”. Ordinary dash punctuation is not a CLI flag.");
        }
        prompt
    }
    fn fallback(
        &self,
        id: u64,
        transcript: &str,
        deadline: Deadline,
        reason: Option<FallbackReason>,
    ) -> Result<UtteranceResult, PreparationError> {
        if self.cancellation.is_cancelled() {
            return Err(PreparationError::Cancelled);
        }
        let result = RuleCleaner::new(self.profile, self.entries.clone())
            .clean_dictation(id, transcript, deadline)?;
        if self.cancellation.is_cancelled() {
            return Err(PreparationError::Cancelled);
        }
        Ok(UtteranceResult::Whole(ChunkResult {
            text: result.text(),
            fallback_reason: reason,
        }))
    }
    fn chunked(
        &mut self,
        whole: &PreparedText,
        transport: &LlmTransport,
        deadline: Option<Deadline>,
        start: Instant,
    ) -> Result<UtteranceResult, PreparationError> {
        let mut spans = Vec::new();
        let mut unavailable_during_planning = false;
        let mut plan_verified = true;
        let planning_limit = bounded_deadline(start, Duration::from_secs(6), deadline);
        let mut begin = 0;
        while begin < whole.units_len() {
            if self.cancellation.is_cancelled() {
                return Err(PreparationError::Cancelled);
            }
            let mut end = begin;
            let mut sentence = None;
            while end < whole.units_len() {
                let next = whole.slice(begin, end + 1);
                let counted = if unavailable_during_planning {
                    Err(TransportError::Unavailable)
                } else {
                    match transport.tokenize_with_special(next.input(), false, planning_limit) {
                        Err(TransportError::InvalidResponse) => {
                            transport.tokenize_with_special(next.input(), false, planning_limit)
                        }
                        value => value,
                    }
                };
                match counted {
                    Ok(n) if n <= 300 => {
                        end += 1;
                        if next.input().ends_with(['.', '!', '?']) {
                            sentence = Some(end);
                        }
                    }
                    Ok(_) => {
                        if end == begin {
                            plan_verified = false;
                        }
                        break;
                    }
                    Err(TransportError::Cancelled) => return Err(PreparationError::Cancelled),
                    Err(TransportError::Timeout) => {
                        let text = whole.fallback()?;
                        if self.cancellation.is_cancelled() {
                            return Err(PreparationError::Cancelled);
                        }
                        return Ok(UtteranceResult::Whole(ChunkResult {
                            text,
                            fallback_reason: Some(FallbackReason::Timeout),
                        }));
                    }
                    Err(e) => {
                        plan_verified = false;
                        if reason(BudgetError::Transport(e)) == FallbackReason::LlmUnavailable {
                            unavailable_during_planning = true;
                        }
                        if end == begin {
                            end += 1;
                            while end < whole.units_len()
                                && !whole.slice(begin, end).input().ends_with(['.', '!', '?'])
                            {
                                end += 1;
                            }
                        }
                        break;
                    }
                }
            }
            if end == begin {
                end += 1;
            } else if end < whole.units_len() {
                if let Some(at) = sentence {
                    end = at;
                }
            }
            spans.push((begin, end));
            begin = end;
        }
        let total = spans.len();
        // Only a completely token-verified plan may extend the original
        // six-second budget. Preserve other planning failure fallbacks, but
        // do not derive extra time from their punctuation-based spans.
        let count = if plan_verified {
            u32::try_from(total).map_err(|_| PreparationError::ChunkingRequired)?
        } else {
            1
        };
        let total_deadline = bounded_deadline(
            start,
            Duration::from_secs(6).saturating_mul(count),
            deadline,
        )
        .0;
        let mut chunks = Vec::with_capacity(total);
        let mut unavailable = unavailable_during_planning;
        for (i, (begin, end)) in spans.into_iter().enumerate() {
            if self.cancellation.is_cancelled() {
                return Err(PreparationError::Cancelled);
            }
            self.progress.push((i + 1, total));
            if let Some(handler) = self.progress_handler.as_mut() {
                handler(i + 1, total);
            }
            let part = whole.slice(begin, end);
            // This is the existing per-chunk deadline anchor; global planning
            // and slice construction precede it.
            let chunk_started = Instant::now();
            let limit = chunk_started
                .checked_add(Duration::from_secs(6))
                .unwrap_or(total_deadline)
                .min(total_deadline);
            let chunk_deadline = Deadline(limit);
            let attempted = !unavailable;
            let completion = if unavailable {
                Err(BudgetError::WorkerChanged)
            } else {
                let candidates = self
                    .entries
                    .iter()
                    .filter_map(Entry::budget_entry)
                    .collect::<Vec<_>>();
                BudgetPlanner::new(transport)
                    .plan_matching(
                        self.prompt(),
                        part.input(),
                        part.raw(),
                        &candidates,
                        BudgetMode::Dictation(self.duration),
                        chunk_deadline,
                    )
                    .and_then(|plan| plan.execute(transport, chunk_deadline))
            };
            let (mut text, failure) = match completion {
                Ok(output) => match part.finish(&output.text, &output.finish_reason) {
                    Ok(text) => (text, None),
                    Err(e) => (
                        part.fallback()?,
                        Some(match e {
                            CompletionError::Truncated => FallbackReason::Truncated,
                            CompletionError::Sentinel => FallbackReason::SentinelError,
                            CompletionError::Invalid => FallbackReason::InvalidOutput,
                        }),
                    ),
                },
                Err(BudgetError::Transport(TransportError::Cancelled)) => {
                    return Err(PreparationError::Cancelled)
                }
                Err(error) => {
                    let why = reason(error);
                    if why == FallbackReason::LlmUnavailable {
                        unavailable = true;
                    }
                    (part.fallback()?, Some(why))
                }
            };
            if i + 1 < total
                && matches!(self.profile, Profile::Default | Profile::Document)
                && text.ends_with(' ')
            {
                text.pop();
            }
            if attempted {
                self.chunk_durations.push(chunk_started.elapsed());
            }
            chunks.push(ChunkResult {
                text,
                fallback_reason: failure,
            });
        }
        if self.cancellation.is_cancelled() {
            return Err(PreparationError::Cancelled);
        }
        Ok(UtteranceResult::chunks(chunks).expect("chunked input has at least one span"))
    }
}
fn reason(error: BudgetError) -> FallbackReason {
    match error {
        BudgetError::Transport(TransportError::Timeout) => FallbackReason::Timeout,
        BudgetError::Transport(TransportError::HttpStatus(code)) if (400..500).contains(&code) => {
            FallbackReason::InvalidOutput
        }
        BudgetError::Transport(TransportError::InvalidResponse | TransportError::TooLarge)
        | BudgetError::PromptTooLarge
        | BudgetError::NeedsChunking
        | BudgetError::SelectionTooLarge => FallbackReason::InvalidOutput,
        _ => FallbackReason::LlmUnavailable,
    }
}
fn dictation_budget(duration: Duration) -> Duration {
    if duration < Duration::from_secs(5) {
        Duration::from_millis(1500)
    } else if duration <= Duration::from_secs(15) {
        Duration::from_millis(3500)
    } else {
        Duration::from_secs(6)
    }
}
fn bounded_deadline(start: Instant, budget: Duration, cap: Option<Deadline>) -> Deadline {
    let end = start.checked_add(budget).unwrap_or(start);
    Deadline(cap.map_or(end, |cap| end.min(cap.0)))
}

impl CleanupPipeline {
    /// Engine-owned finite limits, for the production stage without a caller cap.
    pub(crate) fn clean_dictation_managed(
        &mut self,
        id: u64,
        transcript: &str,
    ) -> Result<UtteranceResult, PreparationError> {
        self.clean_dictation_with_cap(id, transcript, None)
    }
    pub(crate) fn run_command_managed(
        &mut self,
        request: CommandRequest<'_>,
    ) -> Result<Result<String, CommandFailure>, PreparationError> {
        self.run_command_with_cap(request, None)
    }
    fn clean_dictation_with_cap(
        &mut self,
        id: u64,
        transcript: &str,
        deadline: Option<Deadline>,
    ) -> Result<UtteranceResult, PreparationError> {
        self.progress.clear();
        self.chunk_durations.clear();
        if self.cancellation.is_cancelled() {
            return Err(PreparationError::Cancelled);
        }
        if self.availability != LlmAvailability::Ready {
            let why = (self.availability == LlmAvailability::Unavailable)
                .then_some(FallbackReason::LlmUnavailable);
            let fallback_deadline = deadline
                .unwrap_or_else(|| bounded_deadline(Instant::now(), Duration::from_secs(6), None));
            return self.fallback(id, transcript, fallback_deadline, why);
        }
        let start = Instant::now();
        let prepared = PreparedText::new(transcript, self.profile, &self.entries)?;
        let transport = LlmTransport::with_cancellation(&self.socket, self.cancellation.clone());
        let planner = BudgetPlanner::new(&transport);
        let candidates = self
            .entries
            .iter()
            .filter_map(Entry::budget_entry)
            .collect::<Vec<_>>();
        let band = dictation_budget(self.duration);
        let initial_deadline = bounded_deadline(start, band, deadline);
        let plan = planner.plan_matching(
            &self.prompt_for(transcript, &mut FlagContext::default()),
            prepared.input(),
            transcript,
            &candidates,
            BudgetMode::Dictation(self.duration),
            initial_deadline,
        );
        // A failed initial plan has not established an executable chunk.
        let single_chunk_planned = plan.is_ok();
        let completion = plan.and_then(|plan| plan.execute(&transport, initial_deadline));
        let value = match completion {
            Ok(output) => match prepared.finish(&output.text, &output.finish_reason) {
                Ok(text) => {
                    if self.cancellation.is_cancelled() {
                        return Err(PreparationError::Cancelled);
                    }
                    if self.duration > Duration::from_secs(15) {
                        self.chunk_durations.push(start.elapsed());
                    }
                    return Ok(UtteranceResult::Whole(ChunkResult {
                        text,
                        fallback_reason: None,
                    }));
                }
                Err(CompletionError::Truncated) => FallbackReason::Truncated,
                Err(CompletionError::Sentinel) => FallbackReason::SentinelError,
                Err(CompletionError::Invalid) => FallbackReason::InvalidOutput,
            },
            Err(BudgetError::NeedsChunking) => {
                return self.chunked(&prepared, &transport, deadline, start)
            }
            Err(BudgetError::Transport(TransportError::Cancelled)) => {
                return Err(PreparationError::Cancelled)
            }
            Err(e) => reason(e),
        };
        let result = self.fallback(
            id,
            transcript,
            deadline.unwrap_or(initial_deadline),
            Some(value),
        );
        if self.duration > Duration::from_secs(15) && single_chunk_planned && result.is_ok() {
            self.chunk_durations.push(start.elapsed());
        }
        result
    }
    fn run_command_with_cap(
        &mut self,
        request: CommandRequest<'_>,
        deadline: Option<Deadline>,
    ) -> Result<Result<String, CommandFailure>, PreparationError> {
        if self.cancellation.is_cancelled() {
            return Ok(Err(CommandFailure::Cancelled));
        }
        if self.availability != LlmAvailability::Ready {
            return Ok(Err(CommandFailure::Unavailable));
        }
        let started = Instant::now();
        let deadline = bounded_deadline(started, Duration::from_secs(8), deadline);
        let (instruction, source) = match request {
            CommandRequest::Draft { instruction, .. } => (instruction, None),
            CommandRequest::FromClipboard {
                instruction,
                source,
                ..
            } => (instruction, Some(source)),
        };
        let effective_profile = if source.is_some() {
            Profile::Default
        } else {
            self.profile
        };
        let prepared = match PreparedText::with_context(
            instruction,
            effective_profile,
            &self.entries,
            source.unwrap_or(""),
        ) {
            Ok(p) => p,
            Err(_) => return Ok(Err(CommandFailure::InvalidOutput)),
        };
        let input = match source {
            Some(source) => format!("{}\n{}", source, prepared.input()),
            None => prepared.input().to_owned(),
        };
        let task = if source.is_some() {
            "Transform the supplied source text according to the final instruction. Return only the transformed text. Preserve snippet sentinels exactly."
        } else {
            "Execute the drafting instruction. Return only the requested text. Preserve snippet sentinels exactly."
        };
        let style = if effective_profile == Profile::Code {
            "Keep original casing and final punctuation."
        } else {
            "Capitalize sentences and add final punctuation."
        };
        let system = format!("{task} {style}");
        let transport = LlmTransport::with_cancellation(&self.socket, self.cancellation.clone());
        let candidates = self
            .entries
            .iter()
            .filter_map(Entry::budget_entry)
            .collect::<Vec<_>>();
        let completion = BudgetPlanner::new(&transport)
            .plan_matching(
                &system,
                &input,
                instruction,
                &candidates,
                BudgetMode::Command,
                deadline,
            )
            .and_then(|plan| plan.execute(&transport, deadline));
        if self.cancellation.is_cancelled() {
            return Ok(Err(CommandFailure::Cancelled));
        }
        let result = match completion {
            Ok(output) => prepared
                .finish(&output.text, &output.finish_reason)
                .map_err(|_| CommandFailure::InvalidOutput),
            Err(BudgetError::SelectionTooLarge) => Err(CommandFailure::SelectionTooLarge),
            Err(BudgetError::Transport(TransportError::Cancelled)) => {
                Err(CommandFailure::Cancelled)
            }
            Err(BudgetError::Transport(TransportError::Timeout)) => Err(CommandFailure::Timeout),
            Err(
                BudgetError::Transport(TransportError::InvalidResponse | TransportError::TooLarge)
                | BudgetError::PromptTooLarge
                | BudgetError::NeedsChunking,
            ) => Err(CommandFailure::InvalidOutput),
            Err(BudgetError::Transport(TransportError::HttpStatus(code)))
                if (400..500).contains(&code) =>
            {
                Err(CommandFailure::InvalidOutput)
            }
            Err(_) => Err(CommandFailure::Unavailable),
        };
        if self.cancellation.is_cancelled() {
            return Ok(Err(CommandFailure::Cancelled));
        }
        Ok(result)
    }
}

impl Cleanup for CleanupPipeline {
    type Error = PreparationError;
    fn clean_dictation(
        &mut self,
        id: u64,
        transcript: &str,
        deadline: Deadline,
    ) -> Result<UtteranceResult, Self::Error> {
        self.clean_dictation_with_cap(id, transcript, Some(deadline))
    }
    fn run_command(
        &mut self,
        request: CommandRequest<'_>,
        deadline: Deadline,
    ) -> Result<Result<String, CommandFailure>, Self::Error> {
        self.run_command_with_cap(request, Some(deadline))
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    #[test]
    fn dictation_prompt_routes_only_explicit_unquoted_cues() {
        for profile in [
            Profile::Default,
            Profile::Code,
            Profile::Prompt,
            Profile::Document,
        ] {
            let pipeline = CleanupPipeline::new(
                profile,
                vec![],
                "/unused",
                LlmAvailability::Ready,
                Duration::from_secs(2),
            );
            let base = pipeline.prompt();
            for ordinary in [
                "I am sorry, I am late",
                "I mean it",
                "use a dash between clauses",
                "say \"tea, sorry, coffee\"",
                "say \"double dash dry\"",
                "do not send it",
                "No, actually that is true",
                "I agree. No, actually that is true",
                "She said \"tea, no, actually coffee\" aloud",
                "we discussed no actually",
                "do not meet on Monday, no, actually Tuesday",
                "do not book tea, sorry, coffee for tomorrow",
                "say \"run with dash dash quiet\" aloud",
                "she said “with dash dash quiet” aloud",
                "a dash dash of salt",
                "Season with dash dash of salt",
                "She ended with “a pause” dash dash then continued",
                "run tool. with dash dash quiet",
                "run tool with “a pause” dash dash quiet",
                "run the mixer with dash dash of salt",
                "run tool\nwith dash dash quiet",
                "She said ‘set flag double dash verbose’ aloud",
                "She said 'set flag double dash verbose' aloud",
                "She said `set flag double dash verbose` aloud",
                "She said 'don't set flag double dash verbose' aloud",
                "She said ‘don’t set flag double dash verbose’ aloud",
            ] {
                assert_eq!(
                    pipeline.prompt_for(ordinary, &mut FlagContext::default()),
                    base,
                    "{ordinary}"
                );
            }
            let style = if profile == Profile::Code {
                "Keep original casing and final punctuation."
            } else {
                "Capitalize sentences and add final punctuation."
            };
            assert!(base.contains(style));
            for text in [
                "run command with dash dash dry dash run",
                "invoke cli with dash dash cache dash control",
                "set flag double dash verbose",
                "don't forget flag double dash verbose",
                "don’t forget flag double dash verbose",
                "say 'hello' then set flag double dash verbose",
            ] {
                let flag = pipeline.prompt_for(text, &mut FlagContext::default());
                assert!(flag.starts_with(base));
                assert!(flag.contains("In a CLI flag"), "{text}");
            }
        }
    }
    #[test]
    fn dictation_band_boundaries_remain_unchanged() {
        assert_eq!(
            dictation_budget(Duration::from_millis(4999)),
            Duration::from_millis(1500)
        );
        assert_eq!(
            dictation_budget(Duration::from_secs(5)),
            Duration::from_millis(3500)
        );
        assert_eq!(
            dictation_budget(Duration::from_secs(15)),
            Duration::from_millis(3500)
        );
        assert_eq!(
            dictation_budget(Duration::from_millis(15001)),
            Duration::from_secs(6)
        );
    }
    #[test]
    fn stage_budgets_and_explicit_caller_cap_remain_bounded() {
        let start = Instant::now();
        for milliseconds in [1500, 3500, 6000, 8000, 12000] {
            let budget = Duration::from_millis(milliseconds);
            assert_eq!(bounded_deadline(start, budget, None).0, start + budget);
            let short = Deadline(start + Duration::from_millis(100));
            assert_eq!(bounded_deadline(start, budget, Some(short)).0, short.0);
        }
    }
}

use super::validation::CompletionError;
use super::{
    BudgetError, BudgetMode, BudgetPlanner, ChunkResult, Cleanup, CommandFailure, CommandRequest,
    Entry, LlmTransport, PreparationError, PreparedText, Profile, RuleCleaner, TransportError,
    UtteranceResult,
};
use crate::supervision::Deadline;
use std::path::PathBuf;
use std::time::Duration;
use vold_contract::FallbackReason;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LlmAvailability {
    Disabled,
    Unavailable,
    Ready,
}
pub struct CleanupPipeline {
    profile: Profile,
    entries: Vec<Entry>,
    socket: PathBuf,
    availability: LlmAvailability,
    duration: Duration,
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
        }
    }
    fn prompt(&self) -> &'static str {
        match self.profile {
            Profile::Code => "Clean speech disfluencies while preserving meaning. Keep original casing and final punctuation. Preserve all snippet sentinels exactly.",
            _ => "Clean speech disfluencies while preserving meaning. Capitalize sentences and add final punctuation. Preserve all snippet sentinels exactly.",
        }
    }
    fn fallback(
        &self,
        id: u64,
        transcript: &str,
        deadline: Deadline,
        reason: Option<FallbackReason>,
    ) -> Result<UtteranceResult, PreparationError> {
        let result = RuleCleaner::new(self.profile, self.entries.clone())
            .clean_dictation(id, transcript, deadline)?;
        Ok(UtteranceResult::Whole(ChunkResult {
            text: result.text(),
            fallback_reason: reason,
        }))
    }
}
fn reason(error: BudgetError) -> FallbackReason {
    match error {
        BudgetError::Transport(TransportError::Timeout) => FallbackReason::Timeout,
        BudgetError::Transport(TransportError::InvalidResponse | TransportError::TooLarge)
        | BudgetError::PromptTooLarge
        | BudgetError::NeedsChunking
        | BudgetError::SelectionTooLarge => FallbackReason::InvalidOutput,
        _ => FallbackReason::LlmUnavailable,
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
        if self.availability != LlmAvailability::Ready {
            let why = (self.availability == LlmAvailability::Unavailable)
                .then_some(FallbackReason::LlmUnavailable);
            return self.fallback(id, transcript, deadline, why);
        }
        let prepared = PreparedText::new(transcript, self.profile, &self.entries)?;
        let transport = LlmTransport::new(&self.socket);
        let planner = BudgetPlanner::new(&transport);
        let completion = planner
            .plan(
                self.prompt(),
                prepared.input(),
                &[],
                BudgetMode::Dictation(self.duration),
                deadline,
            )
            .and_then(|plan| plan.execute(&transport, deadline));
        let value = match completion {
            Ok(output) => match prepared.finish(&output.text, &output.finish_reason) {
                Ok(text) => {
                    return Ok(UtteranceResult::Whole(ChunkResult {
                        text,
                        fallback_reason: None,
                    }))
                }
                Err(CompletionError::Truncated) => FallbackReason::Truncated,
                Err(CompletionError::Sentinel) => FallbackReason::SentinelError,
                Err(CompletionError::Invalid) => FallbackReason::InvalidOutput,
            },
            Err(BudgetError::NeedsChunking) => return Err(PreparationError::ChunkingRequired),
            Err(e) => reason(e),
        };
        self.fallback(id, transcript, deadline, Some(value))
    }
    fn run_command(
        &mut self,
        _: CommandRequest<'_>,
        _: Deadline,
    ) -> Result<Result<String, CommandFailure>, Self::Error> {
        Ok(Err(CommandFailure::Unavailable))
    }
}

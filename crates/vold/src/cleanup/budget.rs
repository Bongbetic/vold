//! Admission using the active worker's tokenizer and rendered chat template.
use super::{ChatCompletion, ChatMessage, LlmTransport, TransportError};
use crate::supervision::Deadline;
use std::time::Duration;
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Copy)]
pub enum BudgetMode {
    Dictation(Duration),
    Command,
}
#[derive(Debug, PartialEq, Eq)]
pub enum BudgetError {
    Transport(TransportError),
    WorkerChanged,
    NeedsChunking,
    SelectionTooLarge,
    PromptTooLarge,
}
impl From<TransportError> for BudgetError {
    fn from(e: TransportError) -> Self {
        Self::Transport(e)
    }
}
#[derive(Clone)]
pub struct BudgetEntry {
    pub phrase: String,
    pub instruction: String,
}
impl BudgetEntry {
    pub fn new(phrase: &str, instruction: &str) -> Self {
        Self {
            phrase: phrase.into(),
            instruction: instruction.into(),
        }
    }
}

pub struct BudgetPlanner<'a> {
    transport: &'a LlmTransport,
}
pub struct BudgetPlan {
    system: String,
    messages: Vec<ChatMessage>,
    max_tokens: u32,
    identity: (u64, u64),
    pub input_tokens: usize,
    pub system_tokens: usize,
    pub full_tokens: usize,
    pub retained_entries: usize,
}
impl BudgetPlan {
    pub fn max_tokens(&self) -> u32 {
        self.max_tokens
    }
    pub fn system(&self) -> &str {
        &self.system
    }
    pub fn execute(
        self,
        transport: &LlmTransport,
        deadline: Deadline,
    ) -> Result<ChatCompletion, BudgetError> {
        if transport.identity()? != self.identity {
            return Err(BudgetError::WorkerChanged);
        }
        let result = transport.chat_messages(&self.messages, self.max_tokens, deadline)?;
        if transport.identity()? != self.identity {
            return Err(BudgetError::WorkerChanged);
        }
        Ok(result)
    }
}
fn normalized(s: &str) -> Vec<String> {
    s.split_whitespace()
        .map(|w| {
            let n: String = w.nfkc().flat_map(char::to_lowercase).collect();
            n.trim_matches(|c: char| !c.is_alphanumeric()).to_owned()
        })
        .collect()
}
impl<'a> BudgetPlanner<'a> {
    pub fn new(transport: &'a LlmTransport) -> Self {
        Self { transport }
    }
    pub fn plan(
        &self,
        base: &str,
        input: &str,
        entries: &[BudgetEntry],
        mode: BudgetMode,
        deadline: Deadline,
    ) -> Result<BudgetPlan, BudgetError> {
        self.plan_matching(base, input, input, entries, mode, deadline)
    }
    pub(super) fn plan_matching(
        &self,
        base: &str,
        input: &str,
        match_text: &str,
        entries: &[BudgetEntry],
        mode: BudgetMode,
        deadline: Deadline,
    ) -> Result<BudgetPlan, BudgetError> {
        self.plan_messages(
            base,
            &[],
            "",
            input,
            input,
            match_text,
            entries,
            mode,
            deadline,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn plan_messages(
        &self,
        base_system: &str,
        examples: &[ChatMessage],
        wrapped_empty_user: &str,
        wrapped_input: &str,
        raw_input: &str,
        match_text: &str,
        entries: &[BudgetEntry],
        mode: BudgetMode,
        deadline: Deadline,
    ) -> Result<BudgetPlan, BudgetError> {
        debug_assert!(examples.len().is_multiple_of(2));
        let identity = self.transport.identity()?;
        let input_tokens = self
            .transport
            .tokenize_with_special(raw_input, false, deadline)?;
        if self.transport.identity()? != identity {
            return Err(BudgetError::WorkerChanged);
        }
        match mode {
            BudgetMode::Dictation(_) if input_tokens > 300 => {
                return Err(BudgetError::NeedsChunking)
            }
            BudgetMode::Command if input_tokens > 400 => {
                return Err(BudgetError::SelectionTooLarge)
            }
            _ => (),
        }
        let max_tokens = match mode {
            BudgetMode::Command => 340,
            BudgetMode::Dictation(d) if d < Duration::from_secs(5) => 120,
            BudgetMode::Dictation(d) if d <= Duration::from_secs(15) => 250,
            _ => 340,
        };
        let text = normalized(match_text);
        let mut matches: Vec<(usize, usize, usize, &BudgetEntry)> = entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let words = normalized(&e.phrase);
                if words.is_empty()
                    || words.iter().any(String::is_empty)
                    || words.len() > text.len()
                    || !text.windows(words.len()).any(|x| x == words)
                {
                    return None;
                }
                Some((
                    words.len(),
                    words.iter().map(|w| w.chars().count()).sum(),
                    i,
                    e,
                ))
            })
            .collect();
        matches.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        let mut active_examples = examples.to_vec();
        loop {
            let mut system = base_system.to_owned();
            for (_, _, _, entry) in &matches {
                system.push('\n');
                system.push_str(&entry.instruction);
            }
            let mut empty_messages = Vec::with_capacity(active_examples.len() + 2);
            empty_messages.push(ChatMessage::system(system.clone()));
            empty_messages.extend(active_examples.iter().cloned());
            empty_messages.push(ChatMessage::user(wrapped_empty_user));
            let empty = self
                .transport
                .apply_template_messages(&empty_messages, deadline)?;
            let system_tokens = self
                .transport
                .tokenize_with_special(&empty, true, deadline)?;

            let mut full_messages = Vec::with_capacity(active_examples.len() + 2);
            full_messages.push(ChatMessage::system(system.clone()));
            full_messages.extend(active_examples.iter().cloned());
            full_messages.push(ChatMessage::user(wrapped_input));
            let rendered = self
                .transport
                .apply_template_messages(&full_messages, deadline)?;
            let full_tokens = self
                .transport
                .tokenize_with_special(&rendered, true, deadline)?;
            if self.transport.identity()? != identity {
                return Err(BudgetError::WorkerChanged);
            }
            let fit = system_tokens <= 220
                && full_tokens
                    .checked_add(max_tokens as usize)
                    .and_then(|n| n.checked_add(64))
                    .is_some_and(|n| n <= 1024)
                && input_tokens
                    .checked_add(220)
                    .is_some_and(|n| full_tokens <= n);
            if fit {
                return Ok(BudgetPlan {
                    system,
                    messages: full_messages,
                    max_tokens,
                    identity,
                    input_tokens,
                    system_tokens,
                    full_tokens,
                    retained_entries: matches.len(),
                });
            }
            if matches.pop().is_some() {
                continue;
            }
            if active_examples.len() >= 2 {
                active_examples.truncate(active_examples.len() - 2);
                continue;
            }
            return Err(BudgetError::PromptTooLarge);
        }
    }
}

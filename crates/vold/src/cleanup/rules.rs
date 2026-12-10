use super::{ChunkResult, Cleanup, CommandFailure, CommandRequest, UtteranceResult};
use crate::supervision::Deadline;
use std::convert::Infallible;
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Default,
    Code,
    Prompt,
    Document,
}

#[derive(Clone, Debug)]
pub struct Entry {
    trigger: String,
    value: String,
    snippet: bool,
}
impl Entry {
    pub fn replacement(trigger: &str, value: &str) -> Self {
        Self {
            trigger: trigger.into(),
            value: value.into(),
            snippet: false,
        }
    }
    pub fn snippet(trigger: &str, body: &str) -> Self {
        Self {
            trigger: trigger.into(),
            value: body.into(),
            snippet: true,
        }
    }
}

pub struct RuleCleaner {
    profile: Profile,
    entries: Vec<Entry>,
}
impl RuleCleaner {
    pub fn new(profile: Profile, entries: Vec<Entry>) -> Self {
        Self { profile, entries }
    }
}

fn normalize(s: &str) -> String {
    let s: String = s.nfkc().flat_map(char::to_lowercase).collect();
    s.trim_matches(|c: char| !c.is_alphanumeric()).to_string()
}
fn flatten(s: &str) -> String {
    let mut result = String::new();
    let mut newline = false;
    for c in s.chars() {
        if c == '\n' || c == '\r' {
            if !newline {
                result.push(' ');
            }
            newline = true;
        } else {
            result.push(c);
            newline = false;
        }
    }
    result
}
fn ascii(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '‘' | '’' | '‚' | '‛' => out.push('\''),
            '“' | '”' | '„' | '‟' => out.push('"'),
            '–' | '—' | '−' => out.push('-'),
            '…' => out.push_str("..."),
            _ => out.push(c),
        }
    }
    out
}
fn is_protected(s: &str) -> bool {
    s.contains(['-', '_'])
        || s.chars().any(|c| c.is_numeric())
        || [
            "no",
            "not",
            "never",
            "none",
            "zero",
            "one",
            "two",
            "three",
            "four",
            "five",
            "six",
            "seven",
            "eight",
            "nine",
            "ten",
            "eleven",
            "twelve",
            "thirteen",
            "fourteen",
            "fifteen",
            "sixteen",
            "seventeen",
            "eighteen",
            "nineteen",
            "twenty",
            "thirty",
            "forty",
            "fifty",
            "sixty",
            "seventy",
            "eighty",
            "ninety",
            "hundred",
            "thousand",
            "million",
            "billion",
        ]
        .contains(&normalize(s).as_str())
}

impl Cleanup for RuleCleaner {
    type Error = Infallible;
    fn clean_dictation(
        &mut self,
        _: u64,
        transcript: &str,
        _: Deadline,
    ) -> Result<UtteranceResult, Self::Error> {
        let mut words: Vec<&str> = Vec::new();
        for word in transcript.split_whitespace() {
            let token = normalize(word);
            if !is_protected(word)
                && ["um", "uh", "er", "ah", "mm", "hmm"].contains(&token.as_str())
            {
                continue;
            }
            if !is_protected(word)
                && [
                    "the", "a", "an", "i", "to", "and", "of", "in", "it", "is", "that", "we", "you",
                ]
                .contains(&token.as_str())
                && words.last().is_some_and(|w| normalize(w) == token)
            {
                continue;
            }
            words.push(word);
        }
        let mut parts: Vec<(String, bool)> = Vec::new();
        let mut i = 0;
        while i < words.len() {
            let literal = normalize(words[i]) == "literally" && i + 1 < words.len();
            let start = i + usize::from(literal);
            let matched = self
                .entries
                .iter()
                .filter_map(|entry| {
                    if literal && !entry.snippet {
                        return None;
                    }
                    let trigger: Vec<String> =
                        entry.trigger.split_whitespace().map(normalize).collect();
                    if trigger.is_empty() || start + trigger.len() > words.len() {
                        return None;
                    }
                    let slice = &words[start..start + trigger.len()];
                    if slice.iter().any(|w| is_protected(w))
                        || !slice
                            .iter()
                            .map(|w| normalize(w))
                            .eq(trigger.iter().cloned())
                    {
                        return None;
                    }
                    Some((entry, trigger.len()))
                })
                .max_by_key(|(entry, count)| (*count, entry.trigger.chars().count()));
            if let Some((entry, n)) = matched {
                if literal && entry.snippet {
                    parts.push((words[start..start + n].join(" "), false));
                } else {
                    let last = words[start + n - 1];
                    let suffix =
                        last.trim_start_matches(|c: char| c.is_alphanumeric() || c == '\u{301}');
                    parts.push((entry.value.clone(), entry.snippet));
                    if !suffix.is_empty() {
                        parts.push((suffix.into(), true));
                    }
                }
                i = start + n;
            } else {
                parts.push((words[i].to_string(), false));
                i += 1;
            }
        }
        let mut text = String::new();
        let mut bodies = Vec::new();
        for (index, (part, snippet)) in parts.iter().enumerate() {
            if index > 0 && !(part.len() == 1 && part.chars().all(|c| c.is_ascii_punctuation())) {
                text.push(' ');
            }
            let mut part = part.clone();
            if !snippet {
                if matches!(self.profile, Profile::Code | Profile::Prompt) {
                    part = ascii(&part);
                }
                if self.profile != Profile::Document {
                    part = flatten(&part);
                }
            } else {
                if matches!(self.profile, Profile::Default | Profile::Prompt) {
                    part = flatten(&part);
                }
                let mut marker = format!("\u{e000}{}\u{e001}", bodies.len());
                while transcript.contains(&marker)
                    || self.entries.iter().any(|e| e.value.contains(&marker))
                {
                    marker.push('\u{e002}');
                }
                bodies.push((marker.clone(), part));
                part = marker;
            }
            text.push_str(&part);
        }
        if self.profile == Profile::Document {
            text = format!(" {text} ")
                .replace(" new paragraph ", "\n\n")
                .replace(" new line ", "\n")
                .trim_matches(' ')
                .to_string();
        }
        for (marker, body) in bodies {
            text = text.replace(&marker, &body);
        }
        if matches!(self.profile, Profile::Default | Profile::Document) {
            text.push(' ');
        }
        Ok(UtteranceResult::Whole(ChunkResult {
            text,
            fallback_reason: None,
        }))
    }
    fn run_command(
        &mut self,
        _: CommandRequest<'_>,
        _: Deadline,
    ) -> Result<Result<String, CommandFailure>, Self::Error> {
        Ok(Err(CommandFailure::Unavailable))
    }
}

use super::{ChunkResult, Cleanup, CommandFailure, CommandRequest, UtteranceResult};
use crate::supervision::Deadline;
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
    learned: bool,
}
impl Entry {
    pub(super) fn is_learned(&self) -> bool {
        self.learned
    }
    pub(super) fn budget_entry(&self) -> Option<super::BudgetEntry> {
        (!self.snippet && !self.learned).then(|| {
            super::BudgetEntry::new(
                &self.trigger,
                &format!("Dictionary: {} → {}", self.trigger, self.value),
            )
        })
    }
    pub fn replacement(trigger: &str, value: &str) -> Self {
        Self {
            trigger: trigger.into(),
            value: value.into(),
            snippet: false,
            learned: false,
        }
    }
    pub fn learned(trigger: &str, value: &str) -> Self {
        Self {
            trigger: trigger.into(),
            value: value.into(),
            snippet: false,
            learned: true,
        }
    }
    pub fn snippet(trigger: &str, body: &str) -> Self {
        Self {
            trigger: trigger.into(),
            value: body.into(),
            snippet: true,
            learned: false,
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
    let normalized = normalize(s);
    s.contains(['-', '_'])
        || s.chars().any(|c| c.is_numeric())
        || normalized.ends_with("n't")
        || normalized.ends_with("n’t")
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
            "trillion",
            "first",
            "second",
            "third",
            "fourth",
            "fifth",
            "sixth",
            "seventh",
            "eighth",
            "ninth",
            "tenth",
            "eleventh",
            "twelfth",
            "thirteenth",
            "fourteenth",
            "fifteenth",
            "sixteenth",
            "seventeenth",
            "eighteenth",
            "nineteenth",
            "twentieth",
            "thirtieth",
            "fortieth",
            "fiftieth",
            "sixtieth",
            "seventieth",
            "eightieth",
            "ninetieth",
            "hundredth",
            "thousandth",
            "millionth",
            "billionth",
            "trillionth",
            "neither",
            "nor",
            "nothing",
            "nobody",
            "nowhere",
            "cannot",
            "without",
        ]
        .contains(&normalize(s).as_str())
}

fn learned_protected(s: &str) -> bool {
    let normalized: String = s
        .nfkc()
        .map(|c| {
            if matches!(c, 'ʼ' | '‘' | '’' | '‚' | '‛') {
                '\''
            } else {
                c
            }
        })
        .collect();
    let word = normalize(&normalized);
    let singular = word.strip_suffix('s').unwrap_or(&word);
    let scale = singular.strip_suffix("th").unwrap_or(singular);
    let scale = (scale.ends_with("illion") && scale.len() > "illion".len())
        || (scale.ends_with("illiard") && scale.len() > "illiard".len());
    let dash = |c: char| {
        matches!(
            c,
            '-' | '\u{058a}' | '\u{05be}' | '\u{1400}' | '\u{1806}' | '\u{2010}'
                ..='\u{2015}'
                    | '\u{2e17}'
                    | '\u{2e1a}'
                    | '\u{2e3a}'
                    | '\u{2e3b}'
                    | '\u{2e40}'
                    | '\u{2e5d}'
                    | '\u{301c}'
                    | '\u{3030}'
                    | '\u{30a0}'
                    | '\u{fe31}'
                    | '\u{fe32}'
                    | '\u{fe58}'
                    | '\u{fe63}'
                    | '\u{ff0d}'
                    | '\u{10ead}'
                    | '−'
        )
    };
    let compound_protected = normalized.contains(dash)
        && normalized
            .split(dash)
            .filter(|part| !part.is_empty())
            .any(learned_protected);
    scale
        || compound_protected
        || (singular != word && is_protected(singular))
        || is_protected(s)
        || is_protected(&normalized)
        || ascii(&normalize(&normalized)).contains("n't'")
        || [
            "nought",
            "naught",
            "nil",
            "oh",
            "nope",
            "nah",
            "nevermore",
            "noone",
            "hardly",
            "negative",
            "half",
            "halves",
            "quarter",
            "quarters",
            "dozen",
            "dozens",
            "hundreds",
            "thousands",
            "millions",
            "billions",
            "trillions",
            "quadrillion",
            "quadrillions",
            "quadrillionth",
            "zeroth",
            "once",
            "twice",
            "thrice",
        ]
        .contains(&normalize(&normalized).as_str())
}

pub(crate) fn learned_pair_eligible(trigger: &str, value: &str) -> bool {
    fn valid_phrase(text: &str) -> bool {
        let words: Vec<_> = text.split_whitespace().collect();
        !text.trim().is_empty()
            && text.len() <= 128
            && (1..=8).contains(&words.len())
            && !internal_boundary_punctuation(text)
            && words
                .iter()
                .all(|word| !normalize(core(word)).is_empty() && !learned_protected(word))
    }
    valid_phrase(trigger) && valid_phrase(value)
}

fn internal_boundary_punctuation(s: &str) -> bool {
    let words: Vec<_> = s.split_whitespace().collect();
    words
        .windows(2)
        .any(|pair| match (core_bounds(pair[0]), core_bounds(pair[1])) {
            (Some((_, end)), Some((start, _))) => end != pair[0].len() || start != 0,
            _ => true,
        })
}

// Byte ranges always refer to the original UTF-8 string, never normalized text.
fn core_bounds(word: &str) -> Option<(usize, usize)> {
    use unicode_normalization::char::is_combining_mark;
    let core = |c: char| c.is_alphanumeric() || is_combining_mark(c);
    let start = word.char_indices().find(|(_, c)| core(*c))?.0;
    let (last, c) = word.char_indices().rev().find(|(_, c)| core(*c))?;
    Some((start, last + c.len_utf8()))
}
fn core(word: &str) -> &str {
    core_bounds(word).map(|(a, b)| &word[a..b]).unwrap_or("")
}

#[derive(Debug, PartialEq, Eq)]
pub enum PreparationError {
    ReservedSentinel,
    ChunkingRequired,
    Cancelled,
}

fn next_marker(
    text: &str,
    context: &str,
    entries: &[Entry],
    bodies: &[(String, String)],
) -> String {
    for i in 0usize.. {
        let candidate = format!("__VOLD_SNIPPET_{i}__");
        if !text.contains(&candidate)
            && !context.contains(&candidate)
            && !entries
                .iter()
                .any(|e| e.trigger.contains(&candidate) || e.value.contains(&candidate))
            && !bodies.iter().any(|(m, _)| m == &candidate)
        {
            return candidate;
        }
    }
    unreachable!()
}

fn mask_literal_markers(text: &str, issued: &[&str], literals: &[String]) -> String {
    let mut output = String::new();
    let mut rest = text;
    while let Some(pos) = rest.find("__VOLD_SNIPPET_") {
        output.push_str(&rest[..pos]);
        rest = &rest[pos..];
        if let Some(marker) = issued.iter().find(|m| rest.starts_with(**m)) {
            output.push_str(marker);
            rest = &rest[marker.len()..];
            continue;
        }
        let literal = literals
            .iter()
            .filter_map(|word| word.find("__VOLD_SNIPPET_").map(|i| &word[i..]))
            .filter(|candidate| {
                rest.starts_with(candidate)
                    && rest[candidate.len()..]
                        .chars()
                        .next()
                        .is_none_or(|c| !c.is_alphanumeric() && c != '_')
            })
            .max_by_key(|candidate| candidate.len());
        if let Some(literal) = literal {
            output.push('x');
            rest = &rest[literal.len()..];
        } else {
            output.push('_');
            rest = &rest[1..];
        }
    }
    output.push_str(rest);
    output
}

/// The sentinel-bearing text is suitable for Stage 2. Expansion is always checked.
pub struct PreparedText {
    input: String,
    raw: String,
    profile: Profile,
    entries: Vec<Entry>,
    bodies: Vec<(String, String)>,
    literals: Vec<String>,
    units: Vec<(String, String)>,
    learned_markers: Vec<String>,
}
impl PreparedText {
    pub fn new(text: &str, profile: Profile, entries: &[Entry]) -> Result<Self, PreparationError> {
        Self::with_context(text, profile, entries, "")
    }
    pub(super) fn with_context(
        text: &str,
        profile: Profile,
        entries: &[Entry],
        context: &str,
    ) -> Result<Self, PreparationError> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let mut output = Vec::new();
        let mut bodies = Vec::new();
        let mut units = Vec::new();
        let mut learned_markers = Vec::new();
        let mut literals = text
            .split_whitespace()
            .chain(context.split_whitespace())
            .filter(|word| word.contains("__VOLD_SNIPPET_"))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        // Match the original tokens once. Coverage detects any competing span.
        let has_learned = entries.iter().any(|e| e.learned);
        let mut by_start = vec![Vec::<(usize, usize)>::new(); words.len()];
        let mut coverage = vec![0usize; words.len()];
        if has_learned {
            let normalized: Vec<_> = words.iter().map(|w| normalize(core(w))).collect();
            let protected: Vec<_> = words.iter().map(|w| is_protected(w)).collect();
            for (order, entry) in entries.iter().enumerate() {
                if entry.learned
                    && (internal_boundary_punctuation(&entry.trigger)
                        || entry.trigger.split_whitespace().any(learned_protected)
                        || entry.value.split_whitespace().any(learned_protected))
                {
                    continue;
                }
                let trigger: Vec<_> = entry
                    .trigger
                    .split_whitespace()
                    .map(|w| normalize(core(w)))
                    .collect();
                if trigger.is_empty()
                    || trigger.len() > words.len()
                    || trigger.iter().any(String::is_empty)
                {
                    continue;
                }
                for start in 0..=words.len() - trigger.len() {
                    let end = start + trigger.len();
                    if protected[start..end].iter().any(|p| *p)
                        || normalized[start..end] != trigger
                        || (entry.learned && words[start..end].iter().any(|w| learned_protected(w)))
                    {
                        continue;
                    }
                    if entry.learned
                        && words[start..end].windows(2).any(|pair| {
                            let (_, left_end) = core_bounds(pair[0]).unwrap();
                            let (right_start, _) = core_bounds(pair[1]).unwrap();
                            left_end != pair[0].len() || right_start != 0
                        })
                    {
                        continue;
                    }
                    by_start[start].push((end, order));
                    for count in &mut coverage[start..end] {
                        *count += 1;
                    }
                }
            }
        }
        let mut i = 0;
        while i < words.len() {
            let literal = !is_protected(words[i])
                && normalize(core(words[i])) == "literally"
                && i + 1 < words.len();
            let start = i + usize::from(literal);
            let candidates: Vec<(&Entry, usize, usize)> = if has_learned {
                by_start[start]
                    .iter()
                    .filter_map(|&(end, order)| {
                        let entry = &entries[order];
                        if (literal && !entry.snippet)
                            || (entry.learned && coverage[start..end].iter().any(|n| *n > 1))
                        {
                            return None;
                        }
                        Some((entry, end - start, order))
                    })
                    .collect()
            } else {
                entries
                    .iter()
                    .enumerate()
                    .filter_map(|(order, entry)| {
                        if literal && !entry.snippet {
                            return None;
                        }
                        let trigger: Vec<_> = entry
                            .trigger
                            .split_whitespace()
                            .map(|w| normalize(core(w)))
                            .collect();
                        if trigger.is_empty()
                            || trigger.iter().any(String::is_empty)
                            || start + trigger.len() > words.len()
                        {
                            return None;
                        }
                        let slice = &words[start..start + trigger.len()];
                        if slice.iter().any(|w| is_protected(w))
                            || !slice
                                .iter()
                                .map(|w| normalize(core(w)))
                                .eq(trigger.iter().cloned())
                        {
                            return None;
                        }
                        Some((entry, trigger.len(), order))
                    })
                    .collect()
            };
            let found = candidates.into_iter().max_by(|a, b| {
                a.1.cmp(&b.1)
                    .then_with(|| {
                        a.0.trigger
                            .chars()
                            .count()
                            .cmp(&b.0.trigger.chars().count())
                    })
                    .then_with(|| b.2.cmp(&a.2))
            });
            let old = i;
            if let Some((entry, n, _)) = found {
                if literal {
                    let marker = next_marker(text, context, entries, &bodies);
                    bodies.push((marker.clone(), words[start..start + n].join(" ")));
                    output.push(marker);
                } else {
                    let first = words[start];
                    let last = words[start + n - 1];
                    let (prefix, _) = core_bounds(first).unwrap();
                    let (_, suffix) = core_bounds(last).unwrap();
                    let value = if entry.snippet || entry.learned {
                        let marker = next_marker(text, context, entries, &bodies);
                        if entry.learned {
                            learned_markers.push(marker.clone());
                            bodies.push((
                                marker.clone(),
                                format!("{}{}{}", &first[..prefix], entry.value, &last[suffix..]),
                            ));
                        } else {
                            bodies.push((marker.clone(), entry.value.clone()));
                        }
                        marker
                    } else {
                        literals.extend(
                            entry
                                .value
                                .split_whitespace()
                                .filter(|word| word.contains("__VOLD_SNIPPET_"))
                                .map(str::to_owned),
                        );
                        entry.value.clone()
                    };
                    if entry.learned {
                        output.push(value);
                    } else {
                        output.push(format!("{}{}{}", &first[..prefix], value, &last[suffix..]));
                    }
                }
                i = start + n;
            } else {
                output.push(words[i].to_owned());
                i += 1;
            }
            units.push((output.last().unwrap().clone(), words[old..i].join(" ")));
        }
        Ok(Self {
            input: output.join(" "),
            raw: text.into(),
            profile,
            entries: entries.to_vec(),
            bodies,
            literals,
            units,
            learned_markers,
        })
    }
    pub(super) fn units_len(&self) -> usize {
        self.units.len()
    }
    pub(super) fn slice(&self, begin: usize, end: usize) -> Self {
        let units = self.units[begin..end].to_vec();
        let literals = self
            .literals
            .iter()
            .filter(|literal| {
                units.iter().any(|(prepared, raw)| {
                    raw.split_whitespace()
                        .chain(prepared.split_whitespace())
                        .any(|word| word == literal.as_str())
                })
            })
            .cloned()
            .collect();
        Self {
            input: units
                .iter()
                .map(|p| p.0.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            raw: units
                .iter()
                .map(|p| p.1.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            profile: self.profile,
            entries: self.entries.clone(),
            bodies: self.bodies.clone(),
            literals,
            units,
            learned_markers: self.learned_markers.clone(),
        }
    }
    pub fn input(&self) -> &str {
        &self.input
    }
    pub(super) fn raw(&self) -> &str {
        &self.raw
    }
    pub fn finish(
        &self,
        output: &str,
        finish_reason: &str,
    ) -> Result<String, super::validation::CompletionError> {
        for marker in &self.learned_markers {
            if self.input.split_whitespace().any(|w| w == marker)
                && output
                    .split_whitespace()
                    .any(|w| w.contains(marker) && w != marker)
            {
                return Err(super::validation::CompletionError::Sentinel);
            }
        }
        let issued = self
            .bodies
            .iter()
            .filter(|(marker, _)| self.input.contains(marker))
            .map(|(marker, _)| marker.as_str())
            .collect::<Vec<_>>();
        let input = mask_literal_markers(&self.input, &issued, &self.literals);
        let checked_output = mask_literal_markers(output, &issued, &self.literals);
        super::validation::validate_completion(&input, &checked_output, finish_reason)?;
        Ok(self.expand(output))
    }
    pub fn fallback(&self) -> Result<String, PreparationError> {
        rule_clean(&self.raw, self.profile, &self.entries)
    }
    fn expand(&self, text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some((pos, marker, body)) = self
            .bodies
            .iter()
            .filter(|(marker, _)| self.input.contains(marker))
            .filter_map(|(marker, body)| {
                rest.match_indices(marker)
                    .find(|(pos, _)| {
                        super::validation::marker_boundary(rest, *pos, *pos + marker.len())
                    })
                    .map(|(pos, _)| (pos, marker, body))
            })
            .min_by_key(|(pos, _, _)| *pos)
        {
            let (outside, next) = rest.split_at(pos);
            out.push_str(&outside_profile(outside, self.profile));
            if matches!(self.profile, Profile::Default | Profile::Prompt) {
                out.push_str(&flatten(body));
            } else {
                out.push_str(body);
            }
            rest = &next[marker.len()..];
        }
        out.push_str(&outside_profile(rest, self.profile));
        if matches!(self.profile, Profile::Default | Profile::Document) {
            out.push(' ');
        }
        out
    }
}
fn outside_profile(text: &str, profile: Profile) -> String {
    let mut protected = Vec::new();
    let mut input = String::new();
    for segment in text.split_inclusive(char::is_whitespace) {
        let end = segment.trim_end_matches(char::is_whitespace).len();
        let (word, whitespace) = segment.split_at(end);
        if is_protected(word) {
            let mut marker = format!("\u{e000}V{}\u{e001}", protected.len());
            while text.contains(&marker) {
                marker.push('\u{e002}');
            }
            protected.push((marker.clone(), word.to_owned()));
            input.push_str(&marker);
        } else {
            input.push_str(word);
        }
        input.push_str(whitespace);
    }
    let text = if matches!(profile, Profile::Code | Profile::Prompt) {
        ascii(&input)
    } else {
        input
    };
    let mut result = if profile == Profile::Document {
        let mut out = String::new();
        let mut pos = 0;
        while pos < text.len() {
            let rest = &text[pos..];
            let boundary = pos == 0
                || text[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !super::validation::identifier_char(c));
            let phrase = [("new paragraph", "\n\n"), ("new line", "\n")]
                .into_iter()
                .find(|(p, _)| {
                    boundary
                        && rest
                            .get(..p.len())
                            .is_some_and(|s| s.eq_ignore_ascii_case(p))
                        && rest[p.len()..]
                            .chars()
                            .next()
                            .is_none_or(|c| !super::validation::identifier_char(c))
                });
            if let Some((p, replacement)) = phrase {
                if out.ends_with(' ') {
                    out.pop();
                }
                out.push_str(replacement);
                pos += p.len();
                if text[pos..].starts_with(' ') {
                    pos += 1;
                }
            } else {
                let c = rest.chars().next().unwrap();
                out.push(c);
                pos += c.len_utf8();
            }
        }
        out
    } else {
        flatten(&text)
    };
    for (marker, original) in protected {
        result = result.replace(&marker, &original);
    }
    result
}
fn rule_clean(text: &str, profile: Profile, entries: &[Entry]) -> Result<String, PreparationError> {
    let mut words: Vec<String> = Vec::new();
    let mut previous = String::new();
    let mut previous_protected = false;
    let mut input = text.split_whitespace().peekable();
    while let Some(word) = input.next() {
        let token = normalize(core(word));
        if !is_protected(word) && ["um", "uh", "er", "ah", "mm", "hmm"].contains(&token.as_str()) {
            if let Some((a, b)) = core_bounds(word) {
                let mut prefix = word[..a].to_owned();
                let mut suffix = word[b..].to_owned();
                if suffix.starts_with(',') {
                    suffix.remove(0);
                } else if prefix.ends_with(',') {
                    prefix.pop();
                } else if let Some(last) = words
                    .last_mut()
                    .filter(|last| !is_protected(last) && last.ends_with(','))
                {
                    last.pop();
                    if last.is_empty() {
                        words.pop();
                    }
                } else if input.peek() == Some(&",") {
                    input.next();
                }
                let punctuation = format!("{prefix}{suffix}");
                if !punctuation.is_empty() {
                    if let Some(last) = words.last_mut().filter(|last| !is_protected(last)) {
                        last.push_str(&punctuation);
                    } else {
                        words.push(punctuation);
                    }
                }
            }
            continue;
        }
        if !is_protected(word)
            && [
                "the", "a", "an", "i", "to", "and", "of", "in", "it", "is", "that", "we", "you",
            ]
            .contains(&token.as_str())
            && previous == token
            && !previous_protected
        {
            if let (Some((a, b)), Some(last)) = (core_bounds(word), words.last_mut()) {
                last.push_str(&word[..a]);
                last.push_str(&word[b..]);
            }
            continue;
        }
        previous = token;
        previous_protected = is_protected(word);
        words.push(word.to_owned());
    }
    let prepared = PreparedText::new(&words.join(" "), profile, entries)?;
    Ok(prepared.expand(prepared.input()))
}
impl Cleanup for RuleCleaner {
    type Error = PreparationError;
    fn clean_dictation(
        &mut self,
        _: u64,
        transcript: &str,
        _: Deadline,
    ) -> Result<UtteranceResult, Self::Error> {
        Ok(UtteranceResult::Whole(ChunkResult {
            text: rule_clean(transcript, self.profile, &self.entries)?,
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

#[cfg(test)]
mod learned_match_tests {
    use super::*;

    fn clean(input: &str, entries: &[Entry]) -> String {
        rule_clean(input, Profile::Prompt, entries).unwrap()
    }

    #[test]
    fn checked_completion_and_fallback_preserve_learned_values_and_reject_sentinel_changes() {
        let entries = [Entry::learned("blue berry", "BlueBerry")];
        let prepared = PreparedText::new("(blue berry)!", Profile::Prompt, &entries).unwrap();
        assert_eq!(
            prepared.finish(prepared.input(), "stop").unwrap(),
            "(BlueBerry)!"
        );
        assert_eq!(prepared.fallback().unwrap(), "(BlueBerry)!");
        assert_eq!(
            prepared.finish("__VOLD_SNIPPET_0__", "stop").unwrap(),
            "(BlueBerry)!"
        );
        assert!(prepared.finish("(__VOLD_SNIPPET_0__)!", "stop").is_err());
        assert!(prepared.finish("(missing)!", "stop").is_err());
        assert!(prepared
            .finish(
                &prepared
                    .input()
                    .replace("__VOLD_SNIPPET_0__", "__VOLD_SNIPPET_1__"),
                "stop"
            )
            .is_err());
    }

    #[test]
    fn regression_protected_scales_and_apostrophes() {
        for word in [
            "quadrillion",
            "quadrillionth",
            "quintillions",
            "sextillionth",
            "milliards",
            "trillions",
            "hundreds",
            "thousands",
            "wonʼt",
            "don‘t",
        ] {
            for entry in [Entry::learned(word, "Alpha"), Entry::learned("Alpha", word)] {
                let input = if entry.trigger == "Alpha" {
                    "Alpha"
                } else {
                    word
                };
                let p = PreparedText::new(input, Profile::Prompt, &[entry]).unwrap();
                assert_eq!(p.finish(p.input(), "stop").unwrap(), ascii(input));
                assert_eq!(p.fallback().unwrap(), ascii(input));
            }
        }
    }

    #[test]
    fn regression_stored_trigger_punctuation() {
        let p = PreparedText::new(
            "silent rain",
            Profile::Prompt,
            &[Entry::learned("silent. Rain", "Climate")],
        )
        .unwrap();
        assert_eq!(p.finish(p.input(), "stop").unwrap(), "silent rain");
        assert_eq!(p.fallback().unwrap(), "silent rain");
    }

    #[test]
    fn learned_rejects_internal_punctuation() {
        for input in ["blue, (berry)", "blue. Berry", "blue (berry", "blue) berry"] {
            let p = PreparedText::new(
                input,
                Profile::Prompt,
                &[Entry::learned("blue berry", "Alpha")],
            )
            .unwrap();
            assert_eq!(p.finish(p.input(), "stop").unwrap(), input);
            assert_eq!(p.fallback().unwrap(), input);
        }
    }

    #[test]
    fn learned_rejects_double_negations() {
        for negation in ["couldn't've", "couldn’t’ve"] {
            for entry in [
                Entry::learned(negation, "Alpha"),
                Entry::learned("Alpha", negation),
            ] {
                let input = if entry.trigger == "Alpha" {
                    "Alpha"
                } else {
                    negation
                };
                let p = PreparedText::new(input, Profile::Prompt, &[entry]).unwrap();
                assert_eq!(p.finish(p.input(), "stop").unwrap(), ascii(input));
                assert_eq!(p.fallback().unwrap(), ascii(input));
            }
        }
    }

    #[test]
    fn protected_and_literal_cases_hold_in_both_paths() {
        let cases = [
            ("nought", "nought", Entry::learned("nought", "Changed")),
            ("nope", "nope", Entry::learned("nope", "Changed")),
            (
                "one berry",
                "one berry",
                Entry::learned("one berry", "fruit"),
            ),
            ("berry 2", "berry 2", Entry::learned("berry 2", "fruit")),
            (
                "blue_berry",
                "blue_berry",
                Entry::learned("blue berry", "fruit"),
            ),
            (
                "blue＿berry",
                "blue＿berry",
                Entry::learned("blue＿berry", "fruit"),
            ),
            (
                "can't berry",
                "can't berry",
                Entry::learned("can't berry", "fruit"),
            ),
            (
                "blue berry",
                "blue berry",
                Entry::learned("blue berry", "item 2"),
            ),
            (
                "blue berry blue berry",
                "BlueBerry BlueBerry",
                Entry::learned("blue berry", "BlueBerry"),
            ),
        ];
        for word in [
            "nope",
            "nought",
            "neither",
            "nor",
            "nothing",
            "nobody",
            "nowhere",
            "without",
            "cannot",
            "no-one",
            "hardly",
            "negative",
            "can't",
            "half",
            "quarter",
            "dozen",
            "billionth",
        ] {
            let entry = Entry::learned(word, "Changed");
            let prepared = PreparedText::new(word, Profile::Prompt, &[entry]).unwrap();
            assert_eq!(prepared.finish(prepared.input(), "stop").unwrap(), word);
            assert_eq!(prepared.fallback().unwrap(), word);
        }
        for (input, expected, entry) in cases {
            let prepared = PreparedText::new(input, Profile::Prompt, &[entry]).unwrap();
            assert_eq!(
                prepared.finish(prepared.input(), "stop").unwrap(),
                expected,
                "{input}"
            );
            assert_eq!(prepared.fallback().unwrap(), expected, "{input}");
        }
        let entries = [
            Entry::learned("blue berry", "BlueBerry"),
            Entry::snippet("berry pie", "Exact Body"),
        ];
        let p = PreparedText::new("blue berry pie", Profile::Prompt, &entries).unwrap();
        assert_eq!(p.finish(p.input(), "stop").unwrap(), "blue Exact Body");
        assert_eq!(p.fallback().unwrap(), "blue Exact Body");
        let p = PreparedText::new("literally berry pie", Profile::Prompt, &entries).unwrap();
        assert_eq!(p.finish(p.input(), "stop").unwrap(), "berry pie");
        assert_eq!(p.fallback().unwrap(), "berry pie");
    }

    #[test]
    fn both_paths_reject_overlaps_and_do_not_chain() {
        let cases = [
            (
                "blue berry pie",
                "blue Tart",
                vec![
                    Entry::learned("blue berry", "BlueBerry"),
                    Entry::replacement("berry pie", "Tart"),
                ],
            ),
            (
                "blue berry pie",
                "blue berry pie",
                vec![
                    Entry::learned("blue berry", "BlueBerry"),
                    Entry::learned("berry pie", "Tart"),
                ],
            ),
            (
                "blue berry blue berry",
                "green apple green apple",
                vec![
                    Entry::learned("blue berry", "green apple"),
                    Entry::learned("green apple", "Pear"),
                ],
            ),
            ("a a a", "a a a", vec![Entry::learned("a a", "b")]),
        ];
        for (input, expected, entries) in cases {
            let p = PreparedText::new(input, Profile::Prompt, &entries).unwrap();
            assert_eq!(p.finish(p.input(), "stop").unwrap(), expected);
            // Fallback also applies the existing filler/repetition rules.
            if input != "a a a" {
                assert_eq!(p.fallback().unwrap(), expected);
            }
        }
    }

    #[test]
    fn learned_matches_are_protected_and_never_chain_or_override_overlaps() {
        assert_eq!(
            clean(
                "(blue berry)!",
                &[Entry::learned("blue berry", "BlueBerry")]
            ),
            "(BlueBerry)!"
        );
        assert_eq!(
            clean(
                "blue berry pie",
                &[
                    Entry::learned("blue berry", "BlueBerry"),
                    Entry::replacement("berry pie", "Tart")
                ]
            ),
            "blue Tart"
        );
        assert_eq!(
            clean(
                "blue berry pie",
                &[
                    Entry::learned("blue berry", "BlueBerry"),
                    Entry::learned("berry pie", "Tart")
                ]
            ),
            "blue berry pie"
        );
        assert_eq!(
            clean(
                "blue berry",
                &[
                    Entry::learned("blue berry", "green apple"),
                    Entry::learned("green apple", "Pear")
                ]
            ),
            "green apple"
        );
        assert_eq!(
            clean("blue berry", &[Entry::learned("blue berry", "not")]),
            "blue berry"
        );
        assert_eq!(
            clean("no blue berry", &[Entry::learned("no blue berry", "fruit")]),
            "no blue berry"
        );
    }
}

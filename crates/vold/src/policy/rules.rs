//! Pure policy evaluation helpers: profile selection, privacy blacklist, and layer ambiguity.
use super::engine::PolicyError;
use super::PolicyConfig;
use crate::cleanup::Profile;
use crate::session::{LayerSurfaceInfo, SessionSnapshot, WindowInfo};
use regex::Regex;
use vold_contract::LayerInteractivity;

pub const OVERLAY_NAMESPACE: &str = "vold-overlay";

const PASSWORD_PROMPT_PATTERN: &str =
    "(?i)(polkit|pinentry|askpass|password|keyring|ssh-askpass|sudo|auth-agent|lock)";

#[derive(Clone)]
pub struct CompiledPolicyRules {
    password_prompt_re: Regex,
    blacklist_title_res: Vec<Regex>,
    profile_title_res: Vec<Vec<(String, Regex)>>,
}

impl CompiledPolicyRules {
    pub fn compile(config: &PolicyConfig) -> Result<Self, PolicyError> {
        let password_prompt_re = Regex::new(PASSWORD_PROMPT_PATTERN)
            .map_err(|e| PolicyError::InvalidRegex(e.to_string()))?;
        let mut blacklist_title_res = Vec::with_capacity(config.blacklist_title_regex.len());
        for pat in &config.blacklist_title_regex {
            blacklist_title_res
                .push(Regex::new(pat).map_err(|e| PolicyError::InvalidRegex(e.to_string()))?);
        }
        let mut profile_title_res = Vec::with_capacity(config.profiles.len());
        for rule in &config.profiles {
            let mut compiled = Vec::with_capacity(rule.match_title_regex.len());
            for pat in &rule.match_title_regex {
                let re = Regex::new(pat).map_err(|e| PolicyError::InvalidRegex(e.to_string()))?;
                compiled.push((pat.clone(), re));
            }
            profile_title_res.push(compiled);
        }
        Ok(Self {
            password_prompt_re,
            blacklist_title_res,
            profile_title_res,
        })
    }

    pub fn title_matches_pattern(&self, title: &str, pattern: &str) -> bool {
        for rule_res in &self.profile_title_res {
            for (pat, re) in rule_res {
                if pat == pattern {
                    return re.is_match(title);
                }
            }
        }
        false
    }
}

pub fn is_password_prompt_namespace(namespace: &str) -> bool {
    Regex::new(PASSWORD_PROMPT_PATTERN)
        .expect("static regex")
        .is_match(namespace)
}

pub fn is_ignored_layer(config: &PolicyConfig, namespace: &str) -> bool {
    if namespace == OVERLAY_NAMESPACE {
        return true;
    }
    if is_password_prompt_namespace(namespace) {
        return false;
    }
    config
        .layer_ignore_namespaces
        .iter()
        .any(|n| n == namespace)
}

pub fn is_terminal_app(config: &PolicyConfig, app_id: &str) -> bool {
    let tail = app_id.rsplit('.').next().unwrap_or(app_id);
    config.terminal_app_ids.iter().any(|id| {
        id.eq_ignore_ascii_case(app_id) || (!id.contains('.') && id.eq_ignore_ascii_case(tail))
    })
}

pub fn is_sensitive_window(
    config: &PolicyConfig,
    compiled: &CompiledPolicyRules,
    window: &WindowInfo,
) -> bool {
    if let Some(app_id) = window.app_id.as_deref() {
        if config
            .blacklist_app_ids
            .iter()
            .any(|id| id.eq_ignore_ascii_case(app_id))
        {
            return true;
        }
    }
    if let Some(title) = window.title.as_deref() {
        if compiled
            .blacklist_title_res
            .iter()
            .any(|re| re.is_match(title))
        {
            return true;
        }
    }
    false
}

/// Select profile in strict SRS `REQ-CTX-01` declaration order.
/// Returns `(profile, matched_title_regex)` so terminal multiline can re-verify later (`REQ-CTX-04`).
pub fn select_profile(
    config: &PolicyConfig,
    compiled: &CompiledPolicyRules,
    window: &WindowInfo,
) -> (Profile, Option<String>) {
    let app_id = window.app_id.as_deref().unwrap_or("");
    let title = window.title.as_deref().unwrap_or("");

    for (rule, title_res) in config
        .profiles
        .iter()
        .zip(compiled.profile_title_res.iter())
    {
        if !app_id.is_empty()
            && rule
                .title_scope_app_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(app_id))
        {
            for (pat, re) in title_res {
                if re.is_match(title) {
                    return (rule.profile, Some(pat.clone()));
                }
            }
        }
        if !app_id.is_empty()
            && rule
                .match_app_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(app_id))
        {
            return (rule.profile, None);
        }
    }
    (Profile::Default, None)
}

/// Surface-Ambiguity Gate (`REQ-PRV-04`) when targeting a normal window.
pub fn has_ambiguous_layer_for_window(config: &PolicyConfig, snapshot: &SessionSnapshot) -> bool {
    if let Some(focused_layer) = &snapshot.focused_layer {
        if !is_ignored_layer(config, &focused_layer.namespace) {
            return true;
        }
    }
    for layer in &snapshot.mapped_layers {
        if is_ignored_layer(config, &layer.namespace) {
            continue;
        }
        match layer.interactivity {
            LayerInteractivity::Exclusive => return true,
            LayerInteractivity::OnDemand => {
                let verifiable_unfocused =
                    snapshot.popup_focus_identifiable && snapshot.focused_layer.is_none();
                if !verifiable_unfocused {
                    return true;
                }
            }
            LayerInteractivity::None => {}
        }
    }
    false
}

/// Resolve the conditional allowlisted pop-up path (`REQ-PRV-04`, Q-004b, v1.1 launcher dictation).
///
/// Fails closed whenever ANY mapped layer matches `PASSWORD_PROMPT_PATTERN` (including `lock`).
/// - Path A (explicit compositor focus): `popup_focus_identifiable && focused_window.is_none()`
///   and `focused_layer` is allowlisted with no other non-ignored interactive layer mapped.
/// - Path B (Niri 26.04 sole-mapped-allowlisted-layer fallback): when exactly ONE non-ignored
///   `Exclusive`/`OnDemand` layer is mapped and its namespace is in `layer_allow_namespaces`
///   (e.g. `dms:launcher` / `dms:spotlight`), permit targeting it even if a background window
///   remains focused and `popup_focus_identifiable` is `false`.
pub fn resolve_allowlisted_popup(
    config: &PolicyConfig,
    snapshot: &SessionSnapshot,
) -> Option<LayerSurfaceInfo> {
    if config.layer_allow_namespaces.is_empty() {
        return None;
    }
    if snapshot
        .mapped_layers
        .iter()
        .any(|l| is_password_prompt_namespace(&l.namespace))
    {
        return None;
    }
    if let Some(fl) = &snapshot.focused_layer {
        if is_password_prompt_namespace(&fl.namespace) {
            return None;
        }
    }

    // Path A: explicit compositor layer focus without a focused window.
    if snapshot.focused_window.is_none() && snapshot.popup_focus_identifiable {
        if let Some(layer) = snapshot.focused_layer.as_ref() {
            if config
                .layer_allow_namespaces
                .iter()
                .any(|ns| ns == &layer.namespace)
            {
                let other_interactive = snapshot.mapped_layers.iter().any(|other| {
                    !is_ignored_layer(config, &other.namespace)
                        && !(other.namespace == layer.namespace && other.output == layer.output)
                        && !matches!(other.interactivity, LayerInteractivity::None)
                });
                if !other_interactive {
                    return Some(layer.clone());
                }
            }
        }
    }

    // Path B: sole non-ignored interactive layer mapped and explicitly allowlisted.
    let mut sole: Option<&LayerSurfaceInfo> = None;
    for layer in &snapshot.mapped_layers {
        if is_ignored_layer(config, &layer.namespace) {
            continue;
        }
        if matches!(
            layer.interactivity,
            LayerInteractivity::Exclusive | LayerInteractivity::OnDemand
        ) {
            if sole.is_some() {
                return None;
            }
            sole = Some(layer);
        }
    }
    let layer = sole?;
    if !config
        .layer_allow_namespaces
        .iter()
        .any(|ns| ns == &layer.namespace)
    {
        return None;
    }
    Some(layer.clone())
}

pub fn compiled_is_password_prompt(compiled: &CompiledPolicyRules, namespace: &str) -> bool {
    compiled.password_prompt_re.is_match(namespace)
}

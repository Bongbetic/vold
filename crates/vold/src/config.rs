//! Configuration schema and loader matching SRS v3.6 §8.5 (`config/reference.toml`).
use crate::cleanup::Profile;
use crate::policy::{InjectionStrategy, PolicyConfig, ProfileRule};
use crate::session::PttConfig;
use evdev::KeyCode;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoldConfig {
    pub general: GeneralConfig,
    pub learning: LearningConfig,
    pub hardware: HardwareConfig,
    pub asr: AsrConfig,
    pub cleanup_llm: CleanupLlmConfig,
    pub injection: InjectionConfig,
    pub privacy: PrivacyConfig,
    pub live_transcript: LiveTranscriptConfig,
    pub ui: UiConfig,
    pub profiles: ProfilesConfig,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LiveTranscriptConfig {
    pub enabled: bool,
    pub silence_hangover_ms: u64,
    pub min_segment_ms: u64,
    pub max_segment_sec: u64,
}

impl Default for LiveTranscriptConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            silence_hangover_ms: 350,
            min_segment_ms: 300,
            max_segment_sec: 5,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LearningConfig {
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub ptt_key: String,
    pub ptt_device_match: String,
    pub max_utterance_sec: u64,
    pub idle_unload_sec: u64,
    pub history_enabled: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            ptt_key: "KEY_F13".into(),
            ptt_device_match: "keyd virtual keyboard".into(),
            max_utterance_sec: 120,
            idle_unload_sec: 600,
            history_enabled: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HardwareConfig {
    pub cuda_device: String,
}

impl Default for HardwareConfig {
    fn default() -> Self {
        Self {
            cuda_device: "0".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AsrConfig {
    pub engine: String,
    pub language: String,
    pub vad_threshold: f64,
    pub transcribe_timeout_base_ms: u64,
    pub transcribe_timeout_per_audio_sec_ms: u64,
    pub warmup_timeout_ms: u64,
    /// T7.1: start ASR warmup on PTT press so it overlaps speaking.
    /// Default true: measured cold press->ready median 7.5s on the
    /// reference host, warm ASR VRAM 78MiB (peak unchanged, loads for
    /// the final either way; OQ-4 decided with those numbers).
    pub warm_on_press: bool,
}

impl Default for AsrConfig {
    fn default() -> Self {
        Self {
            engine: "parakeet-tdt-0.6b".into(),
            language: "en".into(),
            vad_threshold: 0.5,
            transcribe_timeout_base_ms: 3000,
            transcribe_timeout_per_audio_sec_ms: 100,
            warmup_timeout_ms: 10000,
            warm_on_press: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CleanupLlmConfig {
    pub enabled: bool,
    pub model_path: String,
    pub n_gpu_layers: u32,
    pub n_ctx: u32,
    pub temperature: f64,
    /// T7.2: skip Stage-2 LLM for utterances up to this many tokens when
    /// no uncertainty markers fire. 0 disables (default until the golden
    /// gate is re-measured on the reference host; plan start value 12).
    pub skip_stage2_max_tokens: u64,
}

impl Default for CleanupLlmConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            model_path: "~/.local/share/vold/models/qwen2.5-0.5b-instruct-q4_k_m.gguf".into(),
            n_gpu_layers: 0,
            n_ctx: 1024,
            temperature: 0.05,
            skip_stage2_max_tokens: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InjectionConfig {
    pub strategy: String,
    pub paste_settle_ms: u64,
    pub restore_delay_ms: u64,
    pub type_chunk_delay_ms: u64,
    pub max_clipboard_snapshot_bytes: usize,
    pub restorable_mimes: Vec<String>,
    pub ignorable_mimes: Vec<String>,
    pub allow_rich_clipboard_overwrite: bool,
    pub terminal_app_ids: Vec<String>,
}

impl Default for InjectionConfig {
    fn default() -> Self {
        let base = PolicyConfig::reference_default();
        Self {
            strategy: "clipboard_paste".into(),
            paste_settle_ms: 20,
            restore_delay_ms: 300,
            type_chunk_delay_ms: 10,
            max_clipboard_snapshot_bytes: base.max_clipboard_snapshot_bytes,
            restorable_mimes: base.restorable_mimes,
            ignorable_mimes: base.ignorable_mimes,
            allow_rich_clipboard_overwrite: base.allow_rich_clipboard_overwrite,
            terminal_app_ids: base.terminal_app_ids,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyConfig {
    pub blacklist_app_ids: Vec<String>,
    pub blacklist_title_regex: Vec<String>,
    pub secret_clipboard_mimes: Vec<String>,
    pub layer_allow_namespaces: Vec<String>,
    pub layer_ignore_namespaces: Vec<String>,
    pub layer_poll_interval_ms: u64,
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        let base = PolicyConfig::reference_default();
        Self {
            blacklist_app_ids: base.blacklist_app_ids,
            blacklist_title_regex: base.blacklist_title_regex,
            secret_clipboard_mimes: base.secret_clipboard_mimes,
            layer_allow_namespaces: base.layer_allow_namespaces,
            layer_ignore_namespaces: base.layer_ignore_namespaces,
            layer_poll_interval_ms: base.layer_poll_interval_ms,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    pub reduced_motion: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileToml {
    pub match_app_ids: Vec<String>,
    pub title_scope_app_ids: Vec<String>,
    pub match_title_regex: Vec<String>,
    pub capitalize_sentences: bool,
    pub terminal_punctuation: bool,
    pub allow_newlines: bool,
    pub allow_snippet_newlines: bool,
    pub ascii_punctuation: bool,
    pub trailing_space: bool,
}

impl Default for ProfileToml {
    fn default() -> Self {
        Self {
            match_app_ids: Vec::new(),
            title_scope_app_ids: Vec::new(),
            match_title_regex: Vec::new(),
            capitalize_sentences: true,
            terminal_punctuation: true,
            allow_newlines: false,
            allow_snippet_newlines: false,
            ascii_punctuation: false,
            trailing_space: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfilesConfig {
    pub code: ProfileToml,
    pub prompt: ProfileToml,
    pub document: ProfileToml,
    pub default: ProfileToml,
}

impl Default for ProfilesConfig {
    fn default() -> Self {
        let base = PolicyConfig::reference_default();
        let find = |p: Profile| base.profiles.iter().find(|r| r.profile == p).unwrap();
        let code = find(Profile::Code);
        let prompt = find(Profile::Prompt);
        let document = find(Profile::Document);
        Self {
            code: ProfileToml {
                match_app_ids: code.match_app_ids.clone(),
                title_scope_app_ids: code.title_scope_app_ids.clone(),
                match_title_regex: code.match_title_regex.clone(),
                capitalize_sentences: false,
                terminal_punctuation: false,
                allow_newlines: false,
                allow_snippet_newlines: true,
                ascii_punctuation: true,
                trailing_space: false,
            },
            prompt: ProfileToml {
                match_app_ids: prompt.match_app_ids.clone(),
                title_scope_app_ids: prompt.title_scope_app_ids.clone(),
                match_title_regex: prompt.match_title_regex.clone(),
                capitalize_sentences: true,
                terminal_punctuation: true,
                allow_newlines: false,
                allow_snippet_newlines: false,
                ascii_punctuation: true,
                trailing_space: false,
            },
            document: ProfileToml {
                match_app_ids: document.match_app_ids.clone(),
                title_scope_app_ids: document.title_scope_app_ids.clone(),
                match_title_regex: document.match_title_regex.clone(),
                capitalize_sentences: true,
                terminal_punctuation: true,
                allow_newlines: true,
                allow_snippet_newlines: true,
                ascii_punctuation: false,
                trailing_space: true,
            },
            default: ProfileToml::default(),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawVoldConfig {
    general: GeneralConfig,
    learning: LearningConfig,
    hardware: HardwareConfig,
    asr: AsrConfig,
    cleanup_llm: CleanupLlmConfig,
    injection: InjectionConfig,
    privacy: PrivacyConfig,
    live_transcript: LiveTranscriptConfig,
    ui: UiConfig,
    profiles: ProfilesConfig,
}

impl VoldConfig {
    pub fn from_toml_str(input: &str) -> Result<Self, String> {
        let raw: RawVoldConfig = toml::from_str(input).map_err(|e| e.to_string())?;
        Ok(Self {
            general: raw.general,
            learning: raw.learning,
            hardware: raw.hardware,
            asr: raw.asr,
            cleanup_llm: raw.cleanup_llm,
            injection: raw.injection,
            privacy: raw.privacy,
            live_transcript: raw.live_transcript,
            ui: raw.ui,
            profiles: raw.profiles,
        })
    }

    pub fn load_or_default(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path).map_err(|e| e.kind().to_string())?;
        Self::from_toml_str(&raw)
    }

    // Only existing files get this compatibility treatment. New saves validate strictly.
    pub fn apply_legacy_limit(&mut self) -> Option<u64> {
        let n = self.general.max_utterance_sec;
        if (121..=600).contains(&n) {
            self.general.max_utterance_sec = 120;
            Some(n)
        } else {
            None
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.general.ptt_key.trim().is_empty() {
            return Err("general.ptt_key must not be empty".into());
        }
        if self.general.max_utterance_sec < 5 || self.general.max_utterance_sec > 120 {
            return Err("general.max_utterance_sec must be between 5 and 120".into());
        }
        if !(0.0..=1.0).contains(&self.asr.vad_threshold) || !self.asr.vad_threshold.is_finite() {
            return Err("asr.vad_threshold must be between 0.0 and 1.0".into());
        }
        if self.asr.warmup_timeout_ms == 0 {
            return Err("asr.warmup_timeout_ms must be greater than 0".into());
        }
        if self.live_transcript.silence_hangover_ms == 0
            || self.live_transcript.silence_hangover_ms > 5000
        {
            return Err("live_transcript.silence_hangover_ms must be between 1 and 5000".into());
        }
        if self.live_transcript.min_segment_ms == 0 {
            return Err("live_transcript.min_segment_ms must be greater than 0".into());
        }
        // Plan T4: a segment longer than the utterance ceiling is a
        // config error at load, not a silent clamp.
        if self.live_transcript.max_segment_sec == 0 || self.live_transcript.max_segment_sec > 120 {
            return Err("live_transcript.max_segment_sec must be between 1 and 120".into());
        }
        if self.live_transcript.max_segment_sec > self.general.max_utterance_sec {
            return Err(
                "live_transcript.max_segment_sec must not exceed general.max_utterance_sec".into(),
            );
        }
        if !(0.0..=2.0).contains(&self.cleanup_llm.temperature)
            || !self.cleanup_llm.temperature.is_finite()
        {
            return Err("cleanup_llm.temperature must be between 0.0 and 2.0".into());
        }
        if self.cleanup_llm.n_ctx == 0 {
            return Err("cleanup_llm.n_ctx must be greater than 0".into());
        }
        if !matches!(
            self.injection.strategy.as_str(),
            "clipboard_paste" | "direct_type"
        ) {
            return Err("injection.strategy must be clipboard_paste or direct_type".into());
        }
        let policy = self.to_policy_config();
        crate::policy::CompiledPolicyRules::compile(&policy)
            .map_err(|e| format!("invalid regex in config: {e:?}"))?;
        Ok(())
    }

    pub fn to_toml_string(&self) -> String {
        fn esc(s: &str) -> String {
            let mut out = String::with_capacity(s.len() + 2);
            out.push('"');
            for ch in s.chars() {
                match ch {
                    '\\' => out.push_str("\\\\"),
                    '"' => out.push_str("\\\""),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
        fn arr(items: &[String]) -> String {
            let joined: Vec<String> = items.iter().map(|s| esc(s)).collect();
            format!("[{}]", joined.join(", "))
        }
        fn profile_block(name: &str, p: &ProfileToml) -> String {
            format!(
                "[profiles.{name}]\nmatch_app_ids = {}\ntitle_scope_app_ids = {}\nmatch_title_regex = {}\ncapitalize_sentences = {}\nterminal_punctuation = {}\nallow_newlines = {}\nallow_snippet_newlines = {}\nascii_punctuation = {}\ntrailing_space = {}\n",
                arr(&p.match_app_ids),
                arr(&p.title_scope_app_ids),
                arr(&p.match_title_regex),
                p.capitalize_sentences,
                p.terminal_punctuation,
                p.allow_newlines,
                p.allow_snippet_newlines,
                p.ascii_punctuation,
                p.trailing_space,
            )
        }
        let mut s = String::new();
        s.push_str(&format!(
            "[general]\nptt_key = {}\nptt_device_match = {}\nmax_utterance_sec = {}\nidle_unload_sec = {}\nhistory_enabled = {}\n\n",
            esc(&self.general.ptt_key),
            esc(&self.general.ptt_device_match),
            self.general.max_utterance_sec,
            self.general.idle_unload_sec,
            self.general.history_enabled,
        ));
        s.push_str(&format!(
            "[learning]\nenabled = {}\n\n",
            self.learning.enabled
        ));
        s.push_str(&format!(
            "[hardware]\ncuda_device = {}\n\n",
            esc(&self.hardware.cuda_device),
        ));
        s.push_str(&format!(
            "[asr]\nengine = {}\nlanguage = {}\nvad_threshold = {}\ntranscribe_timeout_base_ms = {}\ntranscribe_timeout_per_audio_sec_ms = {}\nwarmup_timeout_ms = {}\nwarm_on_press = {}\n\n",
            esc(&self.asr.engine),
            esc(&self.asr.language),
            self.asr.vad_threshold,
            self.asr.transcribe_timeout_base_ms,
            self.asr.transcribe_timeout_per_audio_sec_ms,
            self.asr.warmup_timeout_ms,
            self.asr.warm_on_press,
        ));
        s.push_str(&format!(
            "[cleanup_llm]\nenabled = {}\nmodel_path = {}\nn_gpu_layers = {}\nn_ctx = {}\ntemperature = {}\nskip_stage2_max_tokens = {}\n\n",
            self.cleanup_llm.enabled,
            esc(&self.cleanup_llm.model_path),
            self.cleanup_llm.n_gpu_layers,
            self.cleanup_llm.n_ctx,
            self.cleanup_llm.temperature,
            self.cleanup_llm.skip_stage2_max_tokens,
        ));
        s.push_str(&format!(
            "[injection]\nstrategy = {}\npaste_settle_ms = {}\nrestore_delay_ms = {}\ntype_chunk_delay_ms = {}\nmax_clipboard_snapshot_bytes = {}\nrestorable_mimes = {}\nignorable_mimes = {}\nallow_rich_clipboard_overwrite = {}\nterminal_app_ids = {}\n\n",
            esc(&self.injection.strategy),
            self.injection.paste_settle_ms,
            self.injection.restore_delay_ms,
            self.injection.type_chunk_delay_ms,
            self.injection.max_clipboard_snapshot_bytes,
            arr(&self.injection.restorable_mimes),
            arr(&self.injection.ignorable_mimes),
            self.injection.allow_rich_clipboard_overwrite,
            arr(&self.injection.terminal_app_ids),
        ));
        s.push_str(&format!(
            "[privacy]\nblacklist_app_ids = {}\nblacklist_title_regex = {}\nsecret_clipboard_mimes = {}\nlayer_allow_namespaces = {}\nlayer_ignore_namespaces = {}\nlayer_poll_interval_ms = {}\n\n",
            arr(&self.privacy.blacklist_app_ids),
            arr(&self.privacy.blacklist_title_regex),
            arr(&self.privacy.secret_clipboard_mimes),
            arr(&self.privacy.layer_allow_namespaces),
            arr(&self.privacy.layer_ignore_namespaces),
            self.privacy.layer_poll_interval_ms,
        ));
        s.push_str(&format!(
            "[live_transcript]\nenabled = {}\nsilence_hangover_ms = {}\nmin_segment_ms = {}\nmax_segment_sec = {}\n\n",
            self.live_transcript.enabled,
            self.live_transcript.silence_hangover_ms,
            self.live_transcript.min_segment_ms,
            self.live_transcript.max_segment_sec,
        ));
        s.push_str(&format!(
            "[ui]\nreduced_motion = {}\n\n",
            self.ui.reduced_motion,
        ));
        s.push_str(&profile_block("code", &self.profiles.code));
        s.push('\n');
        s.push_str(&profile_block("prompt", &self.profiles.prompt));
        s.push('\n');
        s.push_str(&profile_block("document", &self.profiles.document));
        s.push('\n');
        s.push_str(&profile_block("default", &self.profiles.default));
        s
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        self.validate()?;
        let encoded = self.to_toml_string();
        let reparsed = Self::from_toml_str(&encoded)?;
        if reparsed != *self {
            return Err("config serialization round-trip mismatch".into());
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| "config path has no parent directory".to_owned())?;
        if !parent.exists() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(|e| format!("create config dir: {e}"))?;
        }
        let tmp_name = format!(
            ".{}.tmp-{}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("config.toml"),
            std::process::id()
        );
        let tmp_path = parent.join(tmp_name);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp_path)
            .map_err(|e| format!("open temp config: {e}"))?;
        file.write_all(encoded.as_bytes())
            .map_err(|e| format!("write temp config: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("sync temp config: {e}"))?;
        drop(file);
        fs::rename(&tmp_path, path).map_err(|e| format!("rename config: {e}"))?;
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    pub fn to_policy_config(&self) -> PolicyConfig {
        let strategy = if self.injection.strategy.eq_ignore_ascii_case("direct_type") {
            InjectionStrategy::DirectType
        } else {
            InjectionStrategy::ClipboardPaste
        };
        PolicyConfig {
            restorable_mimes: self.injection.restorable_mimes.clone(),
            ignorable_mimes: self.injection.ignorable_mimes.clone(),
            max_clipboard_snapshot_bytes: self.injection.max_clipboard_snapshot_bytes,
            allow_rich_clipboard_overwrite: self.injection.allow_rich_clipboard_overwrite,
            terminal_app_ids: self.injection.terminal_app_ids.clone(),
            blacklist_app_ids: self.privacy.blacklist_app_ids.clone(),
            blacklist_title_regex: self.privacy.blacklist_title_regex.clone(),
            secret_clipboard_mimes: self.privacy.secret_clipboard_mimes.clone(),
            layer_allow_namespaces: self.privacy.layer_allow_namespaces.clone(),
            layer_ignore_namespaces: self.privacy.layer_ignore_namespaces.clone(),
            layer_poll_interval_ms: self.privacy.layer_poll_interval_ms,
            profiles: vec![
                ProfileRule {
                    profile: Profile::Code,
                    match_app_ids: self.profiles.code.match_app_ids.clone(),
                    title_scope_app_ids: self.profiles.code.title_scope_app_ids.clone(),
                    match_title_regex: self.profiles.code.match_title_regex.clone(),
                },
                ProfileRule {
                    profile: Profile::Prompt,
                    match_app_ids: self.profiles.prompt.match_app_ids.clone(),
                    title_scope_app_ids: self.profiles.prompt.title_scope_app_ids.clone(),
                    match_title_regex: self.profiles.prompt.match_title_regex.clone(),
                },
                ProfileRule {
                    profile: Profile::Document,
                    match_app_ids: self.profiles.document.match_app_ids.clone(),
                    title_scope_app_ids: self.profiles.document.title_scope_app_ids.clone(),
                    match_title_regex: self.profiles.document.match_title_regex.clone(),
                },
                ProfileRule {
                    profile: Profile::Default,
                    match_app_ids: self.profiles.default.match_app_ids.clone(),
                    title_scope_app_ids: self.profiles.default.title_scope_app_ids.clone(),
                    match_title_regex: self.profiles.default.match_title_regex.clone(),
                },
            ],
            strategy,
            history_enabled: self.general.history_enabled,
        }
    }

    pub fn to_ptt_config(&self) -> PttConfig {
        let key_code = parse_ptt_key(&self.general.ptt_key).unwrap_or(KeyCode::KEY_F13.code());
        PttConfig {
            key_code,
            device_match: self.general.ptt_device_match.clone(),
            ..PttConfig::default()
        }
    }
}

pub fn parse_ptt_key(name: &str) -> Option<u16> {
    let key = match name.trim().to_ascii_uppercase().as_str() {
        "KEY_F13" | "F13" => KeyCode::KEY_F13,
        "KEY_F14" | "F14" => KeyCode::KEY_F14,
        "KEY_F15" | "F15" => KeyCode::KEY_F15,
        "KEY_F16" | "F16" => KeyCode::KEY_F16,
        "KEY_F17" | "F17" => KeyCode::KEY_F17,
        "KEY_F18" | "F18" => KeyCode::KEY_F18,
        "KEY_F19" | "F19" => KeyCode::KEY_F19,
        "KEY_F20" | "F20" => KeyCode::KEY_F20,
        "KEY_RIGHTALT" => KeyCode::KEY_RIGHTALT,
        "KEY_CAPSLOCK" => KeyCode::KEY_CAPSLOCK,
        "KEY_PAUSE" => KeyCode::KEY_PAUSE,
        "KEY_SCROLLLOCK" => KeyCode::KEY_SCROLLLOCK,
        _ => return None,
    };
    Some(key.code())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn learning_configuration_survives_atomic_updates() {
        let dir = std::env::temp_dir().join(format!("vold-learning-config-{}", std::process::id()));
        let path = dir.join("config.toml");
        let mut cfg = VoldConfig::default();
        assert!(
            !VoldConfig::from_toml_str("[general]\n")
                .unwrap()
                .learning
                .enabled
        );
        cfg.save_atomic(&path).unwrap();
        assert_eq!(VoldConfig::load_or_default(&path).unwrap(), cfg);
        cfg.learning.enabled = true;
        cfg.save_atomic(&path).unwrap();
        assert_eq!(VoldConfig::load_or_default(&path).unwrap(), cfg);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        cfg.general.idle_unload_sec = 123;
        cfg.save_atomic(&path).unwrap();
        assert_eq!(VoldConfig::load_or_default(&path).unwrap(), cfg);
        cfg.learning.enabled = false;
        cfg.save_atomic(&path).unwrap();
        assert_eq!(VoldConfig::load_or_default(&path).unwrap(), cfg);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_atomic_enforces_0600_roundtrips_and_rejects_bad_regex() {
        let dir = std::env::temp_dir().join(format!("vold-cfg-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.toml");

        let mut cfg = VoldConfig::default();
        cfg.privacy.layer_allow_namespaces = vec!["dms:launcher".into(), "dms:spotlight".into()];
        cfg.save_atomic(&path).unwrap();

        let mode = fs::symlink_metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let loaded = VoldConfig::load_or_default(&path).unwrap();
        assert_eq!(loaded, cfg);

        let mut bad = cfg;
        bad.privacy.blacklist_title_regex = vec!["[unclosed".into()];
        assert!(bad.validate().is_err());
        assert!(bad.save_atomic(&path).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_transcript_defaults_close_segments_within_normal_dictation() {
        // Live text must appear during ordinary dictation: natural phrase
        // pauses (~350ms) close a segment, and continuous speech is
        // force-closed every 5s instead of the previous 700ms/15s, which
        // made live text invisible for typical utterances.
        let live = LiveTranscriptConfig::default();
        assert_eq!(live.silence_hangover_ms, 350);
        assert_eq!(live.min_segment_ms, 300);
        assert_eq!(live.max_segment_sec, 5);
        assert!(!live.enabled);
    }

    #[test]
    fn live_transcript_segment_longer_than_utterance_is_a_load_error() {
        let mut cfg = VoldConfig::default();
        cfg.general.max_utterance_sec = 10;
        cfg.live_transcript.max_segment_sec = 15;
        let err = cfg.validate().unwrap_err();
        assert!(err.contains("max_segment_sec"), "{err}");
        cfg.live_transcript.max_segment_sec = 10;
        assert!(cfg.validate().is_ok());
    }
}

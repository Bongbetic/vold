//! Configuration schema and loader matching SRS v3.6 §8.5 (`config/reference.toml`).
use crate::cleanup::Profile;
use crate::policy::{InjectionStrategy, PolicyConfig, ProfileRule};
use crate::session::PttConfig;
use evdev::KeyCode;
use serde::Deserialize;
use std::fs;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct VoldConfig {
    pub general: GeneralConfig,
    pub hardware: HardwareConfig,
    pub asr: AsrConfig,
    pub cleanup_llm: CleanupLlmConfig,
    pub injection: InjectionConfig,
    pub privacy: PrivacyConfig,
    pub ui: UiConfig,
    pub profiles: ProfilesConfig,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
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

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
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

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
pub struct AsrConfig {
    pub engine: String,
    pub language: String,
    pub vad_threshold: f64,
    pub transcribe_timeout_base_ms: u64,
    pub transcribe_timeout_per_audio_sec_ms: u64,
    pub warmup_timeout_ms: u64,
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
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
pub struct CleanupLlmConfig {
    pub enabled: bool,
    pub model_path: String,
    pub n_gpu_layers: u32,
    pub n_ctx: u32,
    pub temperature: f64,
}

impl Default for CleanupLlmConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            model_path: "~/.local/share/vold/models/qwen2.5-0.5b-instruct-q4_k_m.gguf".into(),
            n_gpu_layers: 0,
            n_ctx: 1024,
            temperature: 0.05,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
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

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    pub reduced_motion: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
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

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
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

impl Default for VoldConfig {
    fn default() -> Self {
        Self {
            general: GeneralConfig::default(),
            hardware: HardwareConfig::default(),
            asr: AsrConfig::default(),
            cleanup_llm: CleanupLlmConfig::default(),
            injection: InjectionConfig::default(),
            privacy: PrivacyConfig::default(),
            ui: UiConfig::default(),
            profiles: ProfilesConfig::default(),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawVoldConfig {
    general: GeneralConfig,
    hardware: HardwareConfig,
    asr: AsrConfig,
    cleanup_llm: CleanupLlmConfig,
    injection: InjectionConfig,
    privacy: PrivacyConfig,
    ui: UiConfig,
    profiles: ProfilesConfig,
}

impl VoldConfig {
    pub fn from_toml_str(input: &str) -> Result<Self, String> {
        let raw: RawVoldConfig = toml::from_str(input).map_err(|e| e.to_string())?;
        Ok(Self {
            general: raw.general,
            hardware: raw.hardware,
            asr: raw.asr,
            cleanup_llm: raw.cleanup_llm,
            injection: raw.injection,
            privacy: raw.privacy,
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

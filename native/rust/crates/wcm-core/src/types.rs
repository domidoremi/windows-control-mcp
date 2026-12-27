use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub type JsonObject = Map<String, Value>;
pub type RuntimeEnv = BTreeMap<String, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolRisk {
    #[serde(rename = "read")]
    Read,
    #[serde(rename = "observe")]
    Observe,
    #[serde(rename = "low-impact")]
    LowImpact,
    #[serde(rename = "optional")]
    Optional,
    #[serde(rename = "intrusive")]
    Intrusive,
    #[serde(rename = "admin")]
    Admin,
    #[serde(rename = "exec")]
    Exec,
    #[serde(rename = "workflow")]
    Workflow,
}

impl ToolRisk {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Observe => "observe",
            Self::LowImpact => "low-impact",
            Self::Optional => "optional",
            Self::Intrusive => "intrusive",
            Self::Admin => "admin",
            Self::Exec => "exec",
            Self::Workflow => "workflow",
        }
    }

    pub const fn is_read_only(self) -> bool {
        matches!(self, Self::Read | Self::Observe)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EvidenceLevel {
    #[serde(rename = "summary")]
    Summary,
    #[serde(rename = "standard")]
    Standard,
    #[serde(rename = "debug")]
    Debug,
}

impl EvidenceLevel {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("standard") => Self::Standard,
            Some("debug") => Self::Debug,
            _ => Self::Summary,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::Standard => "standard",
            Self::Debug => "debug",
        }
    }
}

pub const TOOL_ERROR_CODES: &[&str] = &[
    "capability_disabled",
    "intrusive_ack_required",
    "intrusive_fallback_required",
    "permission_boundary",
    "target_not_found",
    "stale_target",
    "provider_unavailable",
    "process_failed",
    "observation_cancelled",
    "timeout",
    "budget_exceeded",
    "verification_failed",
    "validation_failed",
    "internal_error",
];

#[derive(Debug, Clone)]
pub struct ToolDefinition {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub capability: &'static str,
    pub provider: &'static str,
    pub risk: ToolRisk,
    pub default_visible: bool,
    pub enable_env: Option<&'static str>,
    pub input_schema: JsonObject,
}

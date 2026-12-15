//! Two-tier download routing rules (blueprint §5.2):
//! - Simple Mode presets: `OffloadFirst` (Recommended), `Balanced`, `AlwaysLocal`.
//! - Advanced Rule Builder: ordered rules evaluated top-to-bottom on batch size, network state,
//!   battery % band, battery temperature (°C), and net charging wattage (with graceful fallback
//!   to `is_charging` when the device reports `0.0` or `None`).

use serde::{Deserialize, Serialize};

/// Network transport on the initiating device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NetworkState {
    Lan,
    Tailscale,
    Cellular,
    Offline,
}

/// Simple Mode presets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RoutingPreset {
    #[default]
    OffloadFirst,
    Balanced,
    AlwaysLocal,
}

/// Fallback behavior when a rule chooses remote offload but no worker is online.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum OfflineFallback {
    /// Park jobs in `.tachimana/queue/pending.jsonl` on NAS (plus optional Wake-on-LAN).
    WaitForWorkerOnNas { wol_mac: Option<String> },
    /// Fall back to local download after `minutes`.
    FallbackLocalAfterMins { minutes: u32 },
    /// Show a non-blocking banner with a one-tap "Download anyway" override.
    PromptUser,
}

/// Resulting routing decision for a download request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum RouteAction {
    /// Download on this device.
    Local,
    /// Offload to an online worker writing to NAS (streaming Chapter 1 immediately).
    WorkerToNas,
    /// Offload to an online worker delivering directly to this peer (`file/1`).
    WorkerToPeer,
    /// Park in `.tachimana/queue/pending.jsonl` on the NAS until the worker wakes.
    WaitForWorkerOnNas { wol_mac: Option<String> },
    /// Block local download and present a non-blocking banner with one-tap override.
    BlockWithPrompt { reason: String },
}

impl RouteAction {
    /// Short wire tag matching `docs/protocol/vectors/queue-2/routing-rules.json`.
    pub fn kind_tag(&self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::WorkerToNas => "workerToNas",
            Self::WorkerToPeer => "workerToPeer",
            Self::WaitForWorkerOnNas { .. } => "waitForWorkerOnNas",
            Self::BlockWithPrompt { .. } => "blockWithPrompt",
        }
    }
}

/// Runtime signals sampled on the initiating device when a download is requested.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingContext {
    pub chapters: u32,
    pub series_count: u32,
    pub network: NetworkState,
    pub battery_pct: Option<u8>,
    pub battery_temp_c: Option<f32>,
    /// Net charging power in watts; `None` or `<= 0.0` falls back to `is_charging`.
    pub charging_watts: Option<f32>,
    pub is_charging: bool,
    pub worker_online: bool,
}

/// One ordered rule in Advanced Rule Builder mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingRule {
    pub name: String,
    pub min_chapters: Option<u32>,
    pub min_series: Option<u32>,
    pub network: Option<NetworkState>,
    pub max_battery_pct: Option<u8>,
    pub min_battery_temp_c: Option<f32>,
    pub min_charging_watts: Option<f32>,
    pub prefer_worker: bool,
    pub offline_fallback: OfflineFallback,
}

impl RoutingRule {
    pub fn matches(&self, ctx: &RoutingContext) -> bool {
        if let Some(min_ch) = self.min_chapters {
            if ctx.chapters < min_ch {
                return false;
            }
        }
        if let Some(min_s) = self.min_series {
            if ctx.series_count < min_s {
                return false;
            }
        }
        if let Some(net) = self.network {
            if ctx.network != net {
                return false;
            }
        }
        if let Some(max_bat) = self.max_battery_pct {
            match ctx.battery_pct {
                Some(b) if b <= max_bat => {}
                _ => return false,
            }
        }
        if let Some(min_temp) = self.min_battery_temp_c {
            match ctx.battery_temp_c {
                Some(t) if t >= min_temp => {}
                _ => return false,
            }
        }
        if let Some(min_w) = self.min_charging_watts {
            let charging_ok = match ctx.charging_watts {
                Some(w) if w > 0.0 => w >= min_w,
                // Graceful fallback to `is_charging` when device reports 0 or unknown wattage.
                _ => ctx.is_charging,
            };
            if !charging_ok {
                return false;
            }
        }
        true
    }
}

/// Complete user routing configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingConfig {
    pub preset: RoutingPreset,
    #[serde(default)]
    pub custom_rules: Vec<RoutingRule>,
    #[serde(default)]
    pub wol_mac: Option<String>,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            preset: RoutingPreset::OffloadFirst,
            custom_rules: Vec::new(),
            wol_mac: None,
        }
    }
}

/// Thermal & battery safety gates applied before allowing a local phone download.
fn check_local_safety_gates(ctx: &RoutingContext) -> Option<String> {
    if let Some(temp) = ctx.battery_temp_c {
        if temp >= 40.0 {
            return Some(format!(
                "Battery temperature is {temp:.1}°C (>= 40.0°C). Wait for PC or let device cool?"
            ));
        }
    }
    if let Some(pct) = ctx.battery_pct {
        if pct < 20 {
            return Some(format!(
                "Battery is at {pct}% (< 20%). Queue for PC or wait for charger?"
            ));
        }
        if pct <= 30 {
            let effectively_charging = match ctx.charging_watts {
                Some(w) if w > 0.0 => true,
                _ => ctx.is_charging,
            };
            if !effectively_charging {
                return Some(format!(
                    "Battery is at {pct}% (20–30% band) and not charging. Queue for PC or plug in?"
                ));
            }
        }
    }
    None
}

/// Evaluates `config` against `ctx` deterministically (shared by Rust and Kotlin golden vectors).
pub fn evaluate(config: &RoutingConfig, ctx: &RoutingContext) -> RouteAction {
    // Advanced ordered rules take precedence when configured.
    for rule in &config.custom_rules {
        if rule.matches(ctx) {
            if rule.prefer_worker {
                if ctx.worker_online {
                    return RouteAction::WorkerToNas;
                }
                return match &rule.offline_fallback {
                    OfflineFallback::WaitForWorkerOnNas { wol_mac } => {
                        RouteAction::WaitForWorkerOnNas {
                            wol_mac: wol_mac.clone().or_else(|| config.wol_mac.clone()),
                        }
                    }
                    OfflineFallback::FallbackLocalAfterMins { .. } => {
                        if let Some(reason) = check_local_safety_gates(ctx) {
                            RouteAction::BlockWithPrompt { reason }
                        } else {
                            RouteAction::Local
                        }
                    }
                    OfflineFallback::PromptUser => RouteAction::BlockWithPrompt {
                        reason: format!(
                            "Rule '{}' prefers PC worker, but PC is offline.",
                            rule.name
                        ),
                    },
                };
            }
            if let Some(reason) = check_local_safety_gates(ctx) {
                return RouteAction::BlockWithPrompt { reason };
            }
            return RouteAction::Local;
        }
    }

    // Simple Mode presets.
    match config.preset {
        RoutingPreset::AlwaysLocal => RouteAction::Local,
        RoutingPreset::OffloadFirst => {
            if ctx.worker_online {
                RouteAction::WorkerToNas
            } else {
                RouteAction::WaitForWorkerOnNas {
                    wol_mac: config.wol_mac.clone(),
                }
            }
        }
        RoutingPreset::Balanced => {
            let is_heavy = ctx.chapters >= 20 || ctx.series_count >= 3;
            if is_heavy {
                if ctx.worker_online {
                    return RouteAction::WorkerToNas;
                }
                return RouteAction::WaitForWorkerOnNas {
                    wol_mac: config.wol_mac.clone(),
                };
            }
            if let Some(reason) = check_local_safety_gates(ctx) {
                if ctx.worker_online {
                    return RouteAction::WorkerToNas;
                }
                return RouteAction::BlockWithPrompt { reason };
            }
            RouteAction::Local
        }
    }
}

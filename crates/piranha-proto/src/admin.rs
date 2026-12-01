//! Server administration, dual-mode engine routing, telemetry, and RPC models.

use serde::{Deserialize, Serialize};

/// Workstation execution mode controlling cloud vs. embedded local engine routing.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub enum RunMode {
    #[default]
    CloudPreferred,
    LocalOnly,
    CloudOnly,
}

/// Real-time engine data source badge displayed in the workstation top command bar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum EngineSourceBadge {
    CloudConnected { latency_ms: u32, node_name: String },
    LocalFailoverActive { reason: String },
    LocalStandalone,
}

/// Active authenticated client session connected to `piranha-server`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionClientInfo {
    pub session_id: String,
    pub username: String,
    pub device_name: String,
    pub remote_ip: String,
    pub connected_at_ms: i64,
    pub latency_ms: u32,
}

/// Health and latency telemetry for an upstream market data provider.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProviderHealthStatus {
    pub provider_id: String,
    pub category: String,
    pub name: String,
    pub is_active_primary: bool,
    pub healthy: bool,
    pub latency_ms: u32,
    pub error_count: u64,
    pub last_ok_time: String,
}

/// Status of the daily 08:50 static stock gene dictionary and optional THS cookie.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct StaticDictStatus {
    pub last_sync_date: String,
    pub last_sync_time: String,
    pub stock_count: u32,
    pub industry_l3_count: u32,
    pub concept_count: u32,
    pub ths_cookie_configured: bool,
    pub ths_cookie_valid: bool,
}

/// Storage summary for a single trading day's Zstd-compressed Time-Machine archive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReplayDaySummary {
    pub trading_date: String,
    pub frame_count: u32,
    pub compressed_bytes: u64,
}

/// Hot-reloadable quant strategy and stopword configuration shared across clients.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StrategyConfig {
    pub stopwords: Vec<String>,
    pub seal_drop_ratio_threshold: f32,
    pub seal_min_safe_yuan: f64,
    pub filter_st_default: bool,
    pub velocity_window_secs: u16,
    pub replay_retention_days: u16,
}

impl Default for StrategyConfig {
    fn default() -> Self {
        Self {
            stopwords: vec![
                "股份".to_string(),
                "科技".to_string(),
                "控股".to_string(),
                "集团".to_string(),
                "有限".to_string(),
                "中国".to_string(),
                "国际".to_string(),
                "发展".to_string(),
                "实业".to_string(),
                "投资".to_string(),
            ],
            seal_drop_ratio_threshold: 0.40,
            seal_min_safe_yuan: 20_000_000.0,
            filter_st_default: true,
            velocity_window_secs: 60,
            replay_retention_days: 30,
        }
    }
}

/// Security and operational audit log entry emitted by `piranha-server`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuditLogEntry {
    pub ts_ms: i64,
    pub time_str: String,
    pub level: String,
    pub message: String,
}

/// Comprehensive 6-module snapshot for the in-client Server Admin Console (`F4`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AdminOverview {
    pub cpu_usage_pct: f32,
    pub mem_used_mb: u64,
    pub mem_total_mb: u64,
    pub disk_free_gb: f32,
    pub uptime_secs: u64,
    pub session_phase: String,
    pub sessions: Vec<SessionClientInfo>,
    pub providers: Vec<ProviderHealthStatus>,
    pub dict_status: StaticDictStatus,
    pub replay_days: Vec<ReplayDaySummary>,
    pub strategy: StrategyConfig,
    pub recent_logs: Vec<AuditLogEntry>,
}

/// Administrative RPC command sent over the encrypted `PRNH` session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum AdminCommand {
    GetOverview,
    KickSession { session_id: String },
    RunProviderSpeedtest,
    SwitchPrimaryProvider { category: String, provider_id: String },
    TriggerStaticSync,
    UpdateThsCookie { cookie: String },
    UpdateStrategyConfig(StrategyConfig),
    DeleteReplayDay { trading_date: String },
    ExportReplayDay { trading_date: String },
    ChangePassword { old_password: String, new_password: String },
    ClearBannedIps,
    SoftRestartEngine,
}

/// Administrative RPC response returned over the encrypted `PRNH` session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum AdminResponse {
    Overview(AdminOverview),
    ReplayExportPayload { trading_date: String, zstd_blob: Vec<u8> },
    Ok { message: String },
    Err { message: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_commands_and_responses_msgpack_roundtrip() {
        assert_eq!(RunMode::default(), RunMode::CloudPreferred);
        let default_strategy = StrategyConfig::default();
        assert!(default_strategy.filter_st_default);
        assert_eq!(default_strategy.velocity_window_secs, 60);

        let commands = vec![
            AdminCommand::GetOverview,
            AdminCommand::KickSession {
                session_id: "sess-42".to_string(),
            },
            AdminCommand::RunProviderSpeedtest,
            AdminCommand::SwitchPrimaryProvider {
                category: "quote".to_string(),
                provider_id: "tdx-gz".to_string(),
            },
            AdminCommand::TriggerStaticSync,
            AdminCommand::UpdateThsCookie {
                cookie: "v=test_cookie".to_string(),
            },
            AdminCommand::UpdateStrategyConfig(default_strategy),
            AdminCommand::DeleteReplayDay {
                trading_date: "2026-11-28".to_string(),
            },
            AdminCommand::ExportReplayDay {
                trading_date: "2026-11-30".to_string(),
            },
            AdminCommand::ChangePassword {
                old_password: "old".to_string(),
                new_password: "new".to_string(),
            },
            AdminCommand::ClearBannedIps,
            AdminCommand::SoftRestartEngine,
        ];

        for cmd in commands {
            let encoded = rmp_serde::to_vec_named(&cmd).unwrap();
            let decoded: AdminCommand = rmp_serde::from_slice(&encoded).unwrap();
            assert_eq!(cmd, decoded);
        }

        let responses = vec![
            AdminResponse::ReplayExportPayload {
                trading_date: "2026-11-30".to_string(),
                zstd_blob: vec![0x28, 0xB5, 0x2F, 0xFD, 1, 2, 3],
            },
            AdminResponse::Ok {
                message: "操作成功".to_string(),
            },
            AdminResponse::Err {
                message: "原密码校验失败".to_string(),
            },
        ];

        for resp in responses {
            let encoded = rmp_serde::to_vec_named(&resp).unwrap();
            let decoded: AdminResponse = rmp_serde::from_slice(&encoded).unwrap();
            assert_eq!(resp, decoded);
        }
    }
}

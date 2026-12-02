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

/// Cloud/local engine scheduling override controlled from Admin Module ① (`System & Sessions`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub enum EngineWorkMode {
    #[default]
    Auto,
    ForceWake,
    ForceSleep,
}

impl EngineWorkMode {
    /// Chinese display label for the engine work-mode selector.
    pub fn label_zh(&self) -> &'static str {
        match self {
            Self::Auto => "自动交易时段",
            Self::ForceWake => "强制唤醒测试",
            Self::ForceSleep => "强制休眠",
        }
    }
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
    pub enabled: bool,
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
    #[serde(default)]
    pub ths_concept_stock_count: u32,
    #[serde(default)]
    pub ths_concept_last_sync: String,
}

/// Storage summary for a single trading day's Zstd-compressed Time-Machine archive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReplayDaySummary {
    pub trading_date: String,
    pub frame_count: u32,
    pub compressed_bytes: u64,
}

/// Hot-reloadable quant strategy, stopword, and holiday calendar configuration shared across clients.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StrategyConfig {
    pub stopwords: Vec<String>,
    pub holiday_dates: Vec<String>,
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
            holiday_dates: Vec::new(),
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
    pub engine_work_mode: EngineWorkMode,
    pub telegraph_enabled: bool,
    pub sessions: Vec<SessionClientInfo>,
    pub providers: Vec<ProviderHealthStatus>,
    pub dict_status: StaticDictStatus,
    pub replay_days: Vec<ReplayDaySummary>,
    pub strategy: StrategyConfig,
    pub recent_logs: Vec<AuditLogEntry>,
}

/// Administrative RPC command sent over the encrypted `PRNH` session.
///
/// Custom `Debug` redacts sensitive credentials (`UpdateThsCookie.cookie` and
/// `ChangePassword.{old_password, new_password}`) so raw secrets cannot leak into logs.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub enum AdminCommand {
    GetOverview,
    KickSession {
        session_id: String,
    },
    SetEngineWorkMode {
        mode: EngineWorkMode,
    },
    RunProviderSpeedtest,
    SwitchPrimaryProvider {
        category: String,
        provider_id: String,
    },
    SetTelegraphEnabled {
        enabled: bool,
    },
    TriggerStaticSync,
    UpdateThsCookie {
        cookie: String,
    },
    UpdateStrategyConfig(StrategyConfig),
    DeleteReplayDay {
        trading_date: String,
    },
    ExportReplayDay {
        trading_date: String,
    },
    ChangePassword {
        new_username: Option<String>,
        old_password: String,
        new_password: String,
    },
    ClearBannedIps,
    SoftRestartEngine,
}

impl std::fmt::Debug for AdminCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::GetOverview => f.write_str("GetOverview"),
            Self::KickSession { session_id } => f
                .debug_struct("KickSession")
                .field("session_id", session_id)
                .finish(),
            Self::SetEngineWorkMode { mode } => f
                .debug_struct("SetEngineWorkMode")
                .field("mode", mode)
                .finish(),
            Self::RunProviderSpeedtest => f.write_str("RunProviderSpeedtest"),
            Self::SwitchPrimaryProvider {
                category,
                provider_id,
            } => f
                .debug_struct("SwitchPrimaryProvider")
                .field("category", category)
                .field("provider_id", provider_id)
                .finish(),
            Self::SetTelegraphEnabled { enabled } => f
                .debug_struct("SetTelegraphEnabled")
                .field("enabled", enabled)
                .finish(),
            Self::TriggerStaticSync => f.write_str("TriggerStaticSync"),
            Self::UpdateThsCookie { .. } => f
                .debug_struct("UpdateThsCookie")
                .field("cookie", &"[REDACTED]")
                .finish(),
            Self::UpdateStrategyConfig(cfg) => {
                f.debug_tuple("UpdateStrategyConfig").field(cfg).finish()
            }
            Self::DeleteReplayDay { trading_date } => f
                .debug_struct("DeleteReplayDay")
                .field("trading_date", trading_date)
                .finish(),
            Self::ExportReplayDay { trading_date } => f
                .debug_struct("ExportReplayDay")
                .field("trading_date", trading_date)
                .finish(),
            Self::ChangePassword { new_username, .. } => f
                .debug_struct("ChangePassword")
                .field("new_username", new_username)
                .field("old_password", &"[REDACTED]")
                .field("new_password", &"[REDACTED]")
                .finish(),
            Self::ClearBannedIps => f.write_str("ClearBannedIps"),
            Self::SoftRestartEngine => f.write_str("SoftRestartEngine"),
        }
    }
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
        assert_eq!(EngineWorkMode::default(), EngineWorkMode::Auto);
        assert_eq!(EngineWorkMode::Auto.label_zh(), "自动交易时段");
        assert_eq!(EngineWorkMode::ForceWake.label_zh(), "强制唤醒测试");
        assert_eq!(EngineWorkMode::ForceSleep.label_zh(), "强制休眠");

        let mut strategy = StrategyConfig::default();
        assert!(strategy.filter_st_default);
        assert!(strategy.holiday_dates.is_empty());
        assert_eq!(strategy.velocity_window_secs, 60);
        strategy.holiday_dates = vec!["2026-10-01".to_string(), "2026-10-02".to_string()];

        let commands = vec![
            AdminCommand::GetOverview,
            AdminCommand::KickSession {
                session_id: "sess-42".to_string(),
            },
            AdminCommand::SetEngineWorkMode {
                mode: EngineWorkMode::ForceWake,
            },
            AdminCommand::SetEngineWorkMode {
                mode: EngineWorkMode::ForceSleep,
            },
            AdminCommand::RunProviderSpeedtest,
            AdminCommand::SwitchPrimaryProvider {
                category: "quote".to_string(),
                provider_id: "tdx-gz".to_string(),
            },
            AdminCommand::SetTelegraphEnabled { enabled: false },
            AdminCommand::TriggerStaticSync,
            AdminCommand::UpdateThsCookie {
                cookie: "v=test_cookie".to_string(),
            },
            AdminCommand::UpdateStrategyConfig(strategy),
            AdminCommand::DeleteReplayDay {
                trading_date: "2026-11-28".to_string(),
            },
            AdminCommand::ExportReplayDay {
                trading_date: "2026-11-30".to_string(),
            },
            AdminCommand::ChangePassword {
                new_username: None,
                old_password: "old".to_string(),
                new_password: "new".to_string(),
            },
            AdminCommand::ChangePassword {
                new_username: Some("chief_trader".to_string()),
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

    #[test]
    fn admin_command_debug_redacts_passwords_and_ths_cookie() {
        let pw_cmd = AdminCommand::ChangePassword {
            new_username: Some("chief".to_string()),
            old_password: "OLD_TOP_SECRET_PASSWORD".to_string(),
            new_password: "NEW_TOP_SECRET_PASSWORD".to_string(),
        };
        let pw_dbg = format!("{pw_cmd:?}");
        assert!(pw_dbg.contains("chief"));
        assert!(pw_dbg.contains("[REDACTED]"));
        assert!(!pw_dbg.contains("OLD_TOP_SECRET_PASSWORD"));
        assert!(!pw_dbg.contains("NEW_TOP_SECRET_PASSWORD"));

        let cookie_cmd = AdminCommand::UpdateThsCookie {
            cookie: "v=ULTRA_SECRET_COOKIE_XYZ".to_string(),
        };
        let cookie_dbg = format!("{cookie_cmd:?}");
        assert!(cookie_dbg.contains("[REDACTED]"));
        assert!(!cookie_dbg.contains("ULTRA_SECRET_COOKIE_XYZ"));
    }

    #[test]
    fn static_dict_status_msgpack_roundtrip_and_legacy_defaults() {
        #[derive(Serialize)]
        struct LegacyStaticDictStatus {
            last_sync_date: String,
            last_sync_time: String,
            stock_count: u32,
            industry_l3_count: u32,
            concept_count: u32,
            ths_cookie_configured: bool,
            ths_cookie_valid: bool,
        }

        let legacy = LegacyStaticDictStatus {
            last_sync_date: "2026-12-01".to_string(),
            last_sync_time: "08:50:00".to_string(),
            stock_count: 5300,
            industry_l3_count: 300,
            concept_count: 420,
            ths_cookie_configured: false,
            ths_cookie_valid: false,
        };
        let encoded_legacy = rmp_serde::to_vec_named(&legacy).unwrap();
        let decoded: StaticDictStatus = rmp_serde::from_slice(&encoded_legacy).unwrap();
        assert_eq!(decoded.stock_count, 5300);
        assert_eq!(decoded.ths_concept_stock_count, 0);
        assert_eq!(decoded.ths_concept_last_sync, "");

        let full = StaticDictStatus {
            ths_concept_stock_count: 5120,
            ths_concept_last_sync: "2026-12-01 08:52:10".to_string(),
            ..decoded
        };
        let encoded_full = rmp_serde::to_vec_named(&full).unwrap();
        let decoded_full: StaticDictStatus = rmp_serde::from_slice(&encoded_full).unwrap();
        assert_eq!(decoded_full, full);
    }
}

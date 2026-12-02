//! Zero-WebUI `piranha-server` daemon entrypoint for the Guangzhou Volcengine 4C4G Linux VPS.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use piranha_core::{format_shanghai_date, CoreEngineRuntime, CoreStorage};
use piranha_proto::{EngineSourceBadge, PROTOCOL_VERSION};
use piranha_server::{AuthManager, PiranhaTcpServer, ServerConfig, DEFAULT_BIND_ADDR};
use tokio::sync::watch;

const DEFAULT_DB_PATH: &str = "./piranha-cloud.db";
const DEFAULT_NODE_NAME: &str = "广州火山云";

#[tokio::main]
async fn main() -> ExitCode {
    match run_daemon().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[piranha-server] 守护进程启动失败: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run_daemon() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let bind_addr = std::env::var("PIRANHA_BIND_ADDR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_BIND_ADDR.to_string());
    let db_path = std::env::var("PIRANHA_DB_PATH")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_DB_PATH.to_string());
    let node_name = std::env::var("PIRANHA_NODE_NAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_NODE_NAME.to_string());

    let storage = Arc::new(CoreStorage::open(&db_path)?);
    let auth = Arc::new(AuthManager::load_or_init(storage.clone())?);
    let runtime = CoreEngineRuntime::start(
        storage,
        EngineSourceBadge::CloudConnected {
            latency_ms: 1,
            node_name: node_name.clone(),
        },
    )
    .await?;

    let server = Arc::new(
        PiranhaTcpServer::bind(
            ServerConfig::new(bind_addr, node_name.clone()),
            runtime.clone(),
            auth.clone(),
        )
        .await?,
    );

    eprintln!(
        "[piranha-server] Zero-WebUI PRNH v{} 量化守护进程已就绪 | 节点={} | 监听={} | 数据库={} | 管理员账号={} | Ed25519指纹=sha256:{}",
        PROTOCOL_VERSION,
        node_name,
        server.local_addr(),
        db_path,
        auth.admin_username(),
        server.server_fingerprint()
    );

    let (ths_stop_tx, mut ths_stop_rx) = watch::channel(false);
    let server_for_ths = server.clone();
    let ths_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                changed = ths_stop_rx.changed() => {
                    if changed.is_err() || *ths_stop_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    let now_ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0);
                    let today = format_shanghai_date(now_ms);
                    tokio::select! {
                        changed = ths_stop_rx.changed() => {
                            if changed.is_err() || *ths_stop_rx.borrow() {
                                break;
                            }
                        }
                        _ = server_for_ths.maybe_sync_ths_concepts_daily(&today) => {}
                    }
                }
            }
        }
    });

    wait_for_shutdown_signal().await;

    eprintln!("[piranha-server] 收到退出信号，正在平滑关闭会话与量化引擎...");
    let _ = ths_stop_tx.send(true);
    let _ = ths_task.await;
    runtime.log_audit("INFO", "收到系统终止信号，守护进程正在平滑下线");
    server.shutdown().await;
    runtime.shutdown();
    eprintln!("[piranha-server] 已安全退出");
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = sigterm.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

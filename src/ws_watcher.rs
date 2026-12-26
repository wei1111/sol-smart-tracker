use crate::jito::JitoClient;
use crate::jupiter::JupiterClient;
use crate::notify::TelegramNotifier;
use crate::risk::{check_trade_limits, inspect_token_risk, RiskPolicy};
use crate::rpc::SolanaRpcClient;
use crate::storage::TrackerStore;
use crate::tx_parser::{format_signed_amount, parse_transaction, short_addr, WSOL_MINT};
use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};
use tokio_tungstenite::{connect_async, tungstenite::Message};

pub const DEFAULT_WS_URL: &str = "wss://api.mainnet-beta.solana.com";

pub struct WatchConfig {
    pub ws_url: String,
    pub target_address: String,
    pub max_events: usize,
    pub dry_run_sol_lamports: Option<u64>,
    pub slippage_bps: u16,
    pub simulate_as_pubkey: Option<String>,
    pub risk_policy: RiskPolicy,
}

/// 生产级 Solana WebSocket 实时监听引擎：
/// - 订阅 `logsSubscribe(mentions: [target_address], commitment: "confirmed")`
/// - 自动心跳 Ping（防止 NAT/代理静默断连假死）
/// - 断线指数退避自动重连（1s -> 2s -> 4s ... max 30s）
/// - 内存 + SQLite 双层签名幂等去重
/// - 可选触发：Mint 权限风控体检 -> Jito 实时小费评估 -> Jupiter Dry-run 模拟跟单 -> TG 告警
pub async fn run_ws_watcher(
    cfg: WatchConfig,
    rpc: &SolanaRpcClient,
    jupiter: &JupiterClient,
    jito: &JitoClient,
    store: &TrackerStore,
    notifier: &TelegramNotifier,
) -> Result<()> {
    let mut backoff_secs = 1u64;
    let mut processed_count = 0usize;
    let mut recent_sigs = BoundedDedup::new(2048);

    println!("=== Phase 3 实时监听启动 ===");
    println!("WS Endpoint   : {}", cfg.ws_url);
    println!("Watch Address : {}", cfg.target_address);
    println!(
        "Dry-Run Mode  : {}",
        match cfg.dry_run_sol_lamports {
            Some(l) => format!(
                "开启 (单笔模拟 {} SOL, slippage={} bps)",
                format_signed_amount(l as i128, 9).trim_start_matches('+'),
                cfg.slippage_bps
            ),
            None => "关闭（仅解析入库）".into(),
        }
    );
    println!(
        "TG Alerts     : {}",
        if notifier.is_enabled() { "开启" } else { "未配置 (跳过)" }
    );
    println!(
        "Max Events    : {}",
        if cfg.max_events == 0 {
            "无限制 (Ctrl+C 退出)".into()
        } else {
            cfg.max_events.to_string()
        }
    );
    println!();

    loop {
        match connect_async(&cfg.ws_url).await {
            Ok((mut ws_stream, _)) => {
                backoff_secs = 1; // 连接成功重置退避
                println!("[WS] 已连接到 {}", cfg.ws_url);

                let sub_req = json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "logsSubscribe",
                    "params": [
                        { "mentions": [cfg.target_address] },
                        { "commitment": "confirmed" }
                    ]
                });
                ws_stream.send(Message::Text(sub_req.to_string().into())).await?;

                let mut ping_interval = tokio::time::interval(Duration::from_secs(20));
                ping_interval.tick().await; // 跳过首次立即触发

                loop {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => {
                            println!("\n[WS] 收到 Ctrl+C，优雅退出。");
                            return Ok(());
                        }
                        _ = ping_interval.tick() => {
                            if let Err(e) = ws_stream.send(Message::Ping(Vec::new().into())).await {
                                eprintln!("[WS] 心跳失败，准备重连: {e}");
                                break;
                            }
                        }
                        maybe_msg = ws_stream.next() => {
                            let Some(msg_res) = maybe_msg else {
                                eprintln!("[WS] 连接被对端关闭，准备重连...");
                                break;
                            };
                            let msg = match msg_res {
                                Ok(m) => m,
                                Err(e) => {
                                    eprintln!("[WS] 读取异常，准备重连: {e}");
                                    break;
                                }
                            };

                            if let Message::Text(text) = msg {
                                let Some(event) = extract_log_notification(&text) else {
                                    continue;
                                };

                                // 跳过链上执行失败的交易，省掉无意义的 getTransaction RPC 额度
                                if event.has_err {
                                    continue;
                                }
                                // 内存 + SQLite 双层幂等去重
                                if !recent_sigs.insert(event.signature.clone()) {
                                    continue;
                                }
                                if store.has_signature(&event.signature)? {
                                    continue;
                                }

                                let t0 = Instant::now();
                                match handle_signature(
                                    &event.signature,
                                    event.slot,
                                    &cfg,
                                    rpc,
                                    jupiter,
                                    jito,
                                    store,
                                    notifier,
                                    t0,
                                ).await {
                                    Ok(true) => {
                                        processed_count += 1;
                                        if cfg.max_events > 0 && processed_count >= cfg.max_events {
                                            println!("\n[WS] 已完成目标 {} 笔实时 Swap 捕获，退出。", cfg.max_events);
                                            return Ok(());
                                        }
                                    }
                                    Ok(false) => {}
                                    Err(e) => {
                                        eprintln!("[WS 处理跳过] {}: {e}", short_addr(&event.signature));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Err(e) => {
                eprintln!("[WS] 连接失败: {e}");
            }
        }

        println!("[WS] {} 秒后尝试重连...", backoff_secs);
        tokio::select! {
            _ = tokio::signal::ctrl_c() => return Ok(()),
            _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
        }
        backoff_secs = (backoff_secs * 2).min(30);
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_signature(
    signature: &str,
    notify_slot: u64,
    cfg: &WatchConfig,
    rpc: &SolanaRpcClient,
    jupiter: &JupiterClient,
    jito: &JitoClient,
    store: &TrackerStore,
    notifier: &TelegramNotifier,
    t0: Instant,
) -> Result<bool> {
    let Some(raw_tx) = rpc.get_transaction(signature).await? else {
        return Ok(false);
    };
    let parsed = parse_transaction(&raw_tx)?;
    let Some(swap) = &parsed.swap else {
        return Ok(false);
    };

    let inserted = store.record_swap(&parsed)?;
    let latency_ms = t0.elapsed().as_millis();

    let spent_str = swap
        .spent
        .iter()
        .map(|d| {
            format!(
                "{} {} ({})",
                format_signed_amount(d.delta_raw, d.decimals),
                d.symbol,
                short_addr(&d.mint)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let recv_str = swap
        .received
        .iter()
        .map(|d| {
            format!(
                "{} {} ({})",
                format_signed_amount(d.delta_raw, d.decimals),
                d.symbol,
                short_addr(&d.mint)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");

    println!(
        "[LIVE SWAP] slot={} | latency={}ms | db_new={} | jito={}",
        notify_slot, latency_ms, inserted, parsed.jito_tip_detected
    );
    println!("  Sig      : {}", parsed.signature);
    println!("  Solscan  : https://solscan.io/tx/{}", parsed.signature);
    println!("  Trader   : {}", swap.trader);
    println!("  Protocol : {}", swap.protocols.join(" -> "));
    println!("  Flow     : {}  ==>  {}", spent_str, recv_str);

    let mut alert_text = format!(
        "Solana Swap Detected (slot {})\nTrader: {}\nProtocol: {}\n{} -> {}\nhttps://solscan.io/tx/{}",
        notify_slot,
        short_addr(&swap.trader),
        swap.protocols.join(" -> "),
        spent_str,
        recv_str,
        parsed.signature
    );

    // 若开启 Dry-run 模拟跟单：先过 Mint 权限风控 + 金额/滑点熔断 + Jito 实时小费估算，再跑 Jupiter 模拟下单
    if let Some(dry_sol) = cfg.dry_run_sol_lamports {
        if let Some(target_token) = swap.received.iter().find(|d| d.mint != WSOL_MINT) {
            // 1. 链上 Mint 权限安全体检（防增发砸盘 / 防冻结蜜罐）
            match inspect_token_risk(rpc, &target_token.mint, &cfg.risk_policy).await {
                Ok(risk) if !risk.passed => {
                    println!(
                        "  [RISK BLOCKED] 拒买 {} -> {}",
                        short_addr(&target_token.mint),
                        risk.block_reasons.join("; ")
                    );
                    alert_text.push_str(&format!(
                        "\nRisk Blocked: {}",
                        risk.block_reasons.join("; ")
                    ));
                    notifier.send(&alert_text).await?;
                    println!("------------------------------------------------------------");
                    return Ok(true);
                }
                Ok(_) => {}
                Err(e) => {
                    eprintln!("  [RISK 体检失败，保守拒买] {}: {e}", short_addr(&target_token.mint));
                    println!("------------------------------------------------------------");
                    return Ok(true);
                }
            }

            // 2. 拉取 Jito 实时小费水位并做熔断检查
            let tip_lamports = match jito.fetch_tip_floor().await {
                Ok(floor) => {
                    let rec =
                        JitoClient::recommend_tip(&floor, false, cfg.risk_policy.max_jito_tip_lamports);
                    println!(
                        "  [JITO PLAN] Tip={} lamports (p75={}) -> 随机收款账户 {}",
                        rec.clamped_tip_lamports,
                        rec.raw_p75_lamports,
                        short_addr(rec.tip_account)
                    );
                    rec.clamped_tip_lamports
                }
                Err(_) => 10_000,
            };

            if let Err(e) = check_trade_limits(dry_sol, cfg.slippage_bps, tip_lamports, &cfg.risk_policy) {
                println!("  [RISK BLOCKED] {e}");
                println!("------------------------------------------------------------");
                return Ok(true);
            }

            match jupiter
                .dry_run_swap(
                    rpc,
                    WSOL_MINT,
                    &target_token.mint,
                    dry_sol,
                    cfg.slippage_bps,
                    cfg.simulate_as_pubkey.as_deref(),
                )
                .await
            {
                Ok(report) => {
                    let sim_ok = report.simulation.err.is_none();
                    let err_str = report.simulation.err.as_ref().map(|e| e.to_string());
                    store.record_dry_run(
                        &parsed.signature,
                        WSOL_MINT,
                        &target_token.mint,
                        &report.quote.in_amount,
                        &report.quote.out_amount,
                        &report.route_labels,
                        report.simulation.units_consumed,
                        sim_ok,
                        err_str.as_deref(),
                    )?;
                    println!(
                        "  [DRY-RUN] 模拟买入 {} | Route: {} | Out(raw): {} | SimOK: {} | CU: {:?}",
                        short_addr(&target_token.mint),
                        report.route_labels.join(" -> "),
                        report.quote.out_amount,
                        sim_ok,
                        report.simulation.units_consumed
                    );
                    alert_text.push_str(&format!(
                        "\nDry-Run OK: {} | CU: {:?}",
                        sim_ok, report.simulation.units_consumed
                    ));
                }
                Err(e) => {
                    eprintln!("  [DRY-RUN 跳过] {}: {e}", short_addr(&target_token.mint));
                }
            }
        }
    }

    notifier.send(&alert_text).await?;
    println!("------------------------------------------------------------");
    Ok(true)
}

struct LogNotification {
    slot: u64,
    signature: String,
    has_err: bool,
}

fn extract_log_notification(text: &str) -> Option<LogNotification> {
    let v: Value = serde_json::from_str(text).ok()?;
    if v.get("method")?.as_str()? != "logsNotification" {
        return None;
    }
    let result = v.get("params")?.get("result")?;
    let slot = result.get("context")?.get("slot")?.as_u64()?;
    let value = result.get("value")?;
    let signature = value.get("signature")?.as_str()?.to_string();
    let has_err = !value.get("err").map(Value::is_null).unwrap_or(true);
    Some(LogNotification {
        slot,
        signature,
        has_err,
    })
}

/// 固定容量 FIFO 去重集合，避免 7x24 运行时内存无限增长
struct BoundedDedup {
    cap: usize,
    set: HashSet<String>,
    queue: VecDeque<String>,
}

impl BoundedDedup {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            set: HashSet::with_capacity(cap),
            queue: VecDeque::with_capacity(cap),
        }
    }

    fn insert(&mut self, item: String) -> bool {
        if !self.set.insert(item.clone()) {
            return false;
        }
        self.queue.push_back(item);
        if self.queue.len() > self.cap {
            if let Some(old) = self.queue.pop_front() {
                self.set.remove(&old);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_logs_notification() {
        let sample = r#"{
            "jsonrpc": "2.0",
            "method": "logsNotification",
            "params": {
                "result": {
                    "context": { "slot": 486160000 },
                    "value": {
                        "signature": "5RealSigXYZ",
                        "err": null,
                        "logs": ["Program JUP6... invoke [1]"]
                    }
                },
                "subscription": 42
            }
        }"#;
        let ev = extract_log_notification(sample).unwrap();
        assert_eq!(ev.slot, 486160000);
        assert_eq!(ev.signature, "5RealSigXYZ");
        assert!(!ev.has_err);
    }

    #[test]
    fn test_bounded_dedup_eviction() {
        let mut d = BoundedDedup::new(2);
        assert!(d.insert("a".into()));
        assert!(!d.insert("a".into()));
        assert!(d.insert("b".into()));
        assert!(d.insert("c".into())); // 挤出 "a"
        assert!(d.insert("a".into())); // "a" 被淘汰后可重新入队
    }
}

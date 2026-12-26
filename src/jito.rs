use anyhow::{anyhow, bail, Context, Result};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Jito 主网 Block Engine（东京机房，亚洲 VPS 延迟最低；也可切换 frankfurt / ny / amsterdam）
pub const DEFAULT_JITO_BLOCK_ENGINE_URL: &str =
    "https://tokyo.mainnet.block-engine.jito.wtf/api/v1/bundles";

/// Jito 实时小费水位公开查询端点
pub const DEFAULT_JITO_TIP_FLOOR_URL: &str = "https://bundles.jito.wtf/api/v1/bundles/tip_floor";

/// Jito 单笔 Bundle 协议硬限制
pub const MAX_BUNDLE_TXS: usize = 5;
pub const MIN_JITO_TIP_LAMPORTS: u64 = 1_000;

/// Jito 主网官方 8 个 Tip 收款账户
///
/// 拆成 8 个并随机挑选的原因：避免全网所有 Bot 同时写同一个 Account 触发 Solana 写锁热点拥堵。
pub const JITO_TIP_ACCOUNTS: &[&str] = &[
    "96gYZGLnJYVFmbjzopPSU6QiEV5fGqZNyN9nmNhvrZU5",
    "HFqU5x63VTqvQss8hp11i4wVV8bD44PvwucfZ2bU7gRe",
    "Cw8CFyM9FkoMi7K7Crf6HNQqf4uEMzpKw6QNghXLvLkY",
    "ADaUMid9yfUytqMBgopwjb2DTLSokTSzL1zt6iGPaS49",
    "DfXygSm4jCyNCybVYYK6DwvWqjKee8pbDmJGcLWNDXjh",
    "ADuUkR4vqLUMWXxW9gh6D6L8pMSawimctcNZ5pGwDcEt",
    "DttWaMuVvTiduZRnguLF7jNxTgiMBZ1hyAumKUiL2KRL",
    "3AVi9Tg9Uo68tJfuvoKvqKNWKkC5wPdSSdeBnizKZ6jT",
];

/// Jito 实时上链小费分位统计（原始单位为 SOL）
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct JitoTipFloor {
    pub time: String,
    pub landed_tips_25th_percentile: f64,
    pub landed_tips_50th_percentile: f64,
    pub landed_tips_75th_percentile: f64,
    pub landed_tips_95th_percentile: f64,
    pub landed_tips_99th_percentile: f64,
    pub ema_landed_tips_50th_percentile: f64,
}

#[derive(Debug, Clone)]
pub struct TipRecommendation {
    pub tip_account: &'static str,
    pub raw_p75_lamports: u64,
    pub raw_p95_lamports: u64,
    /// 经过最低门槛 + 最大风控熔断裁剪后的最终安全出价（lamports）
    pub clamped_tip_lamports: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct InflightBundleStatus {
    pub bundle_id: String,
    pub status: String,
    pub landed_slot: Option<u64>,
}

#[derive(Deserialize)]
struct JitoRpcResp<T> {
    result: Option<T>,
    error: Option<JitoRpcErr>,
}

#[derive(Deserialize)]
struct JitoRpcErr {
    code: i64,
    message: String,
}

pub struct JitoClient {
    http: Client,
    block_engine_url: String,
    tip_floor_url: String,
}

impl JitoClient {
    pub fn new(block_engine_url: impl Into<String>) -> Result<Self> {
        let http = Client::builder()
            .timeout(Duration::from_secs(12))
            .build()
            .context("failed to build Jito HTTP client")?;
        Ok(Self {
            http,
            block_engine_url: block_engine_url.into(),
            tip_floor_url: DEFAULT_JITO_TIP_FLOOR_URL.to_string(),
        })
    }

    /// 1. 拉取 Jito 实时小费分位水位（公开免鉴权接口）
    pub async fn fetch_tip_floor(&self) -> Result<JitoTipFloor> {
        let resp = self
            .http
            .get(&self.tip_floor_url)
            .send()
            .await
            .context("failed to query Jito tip_floor API")?;
        if !resp.status().is_success() {
            bail!("Jito tip_floor HTTP {}", resp.status());
        }
        let items: Vec<JitoTipFloor> = resp
            .json()
            .await
            .context("failed to parse Jito tip_floor JSON")?;
        items
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("Jito tip_floor returned empty array"))
    }

    /// 根据实时水位计算受风控熔断保护的推荐小费，并随机挑选 1 个防写锁冲突的 Tip 收款账户
    pub fn recommend_tip(
        floor: &JitoTipFloor,
        use_p95: bool,
        max_tip_lamports: u64,
    ) -> TipRecommendation {
        let p75 = sol_to_lamports(floor.landed_tips_75th_percentile);
        let p95 = sol_to_lamports(floor.landed_tips_95th_percentile);
        let target = if use_p95 { p95 } else { p75 };
        let clamped = clamp_tip(target, max_tip_lamports);
        TipRecommendation {
            tip_account: pick_random_tip_account(),
            raw_p75_lamports: p75,
            raw_p95_lamports: p95,
            clamped_tip_lamports: clamped,
        }
    }

    /// 2. 构造并提交 Jito Bundle（1..=5 笔已签名的 base64 交易，其中需包含向 Jito Tip 账户转账的指令）
    ///
    /// 返回 Jito `bundle_id`，用于后续轮询是否成功上链（Landed）。
    #[allow(dead_code)]
    pub async fn send_bundle(&self, signed_txs_base64: &[String]) -> Result<String> {
        let payload = build_send_bundle_payload(signed_txs_base64)?;
        let resp = self
            .http
            .post(&self.block_engine_url)
            .json(&payload)
            .send()
            .await
            .context("Jito sendBundle HTTP request failed")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("Jito sendBundle HTTP {status}: {text}");
        }
        let parsed: JitoRpcResp<String> = resp
            .json()
            .await
            .context("failed to decode Jito sendBundle response")?;
        if let Some(err) = parsed.error {
            bail!("Jito sendBundle RPC error {}: {}", err.code, err.message);
        }
        parsed
            .result
            .ok_or_else(|| anyhow!("Jito sendBundle returned empty result"))
    }

    /// 3. 查询已提交 Bundle 的在途状态（Pending / Landed / Failed / Invalid）
    #[allow(dead_code)]
    pub async fn get_inflight_bundle_status(
        &self,
        bundle_id: &str,
    ) -> Result<Option<InflightBundleStatus>> {
        let payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "getInflightBundleStatuses",
            "params": [[bundle_id]]
        });
        let resp = self
            .http
            .post(&self.block_engine_url)
            .json(&payload)
            .send()
            .await
            .context("Jito getInflightBundleStatuses HTTP request failed")?;
        if !resp.status().is_success() {
            bail!("Jito getInflightBundleStatuses HTTP {}", resp.status());
        }
        let parsed: JitoRpcResp<Value> = resp.json().await?;
        if let Some(err) = parsed.error {
            bail!("Jito status RPC error {}: {}", err.code, err.message);
        }
        let Some(val) = parsed.result else {
            return Ok(None);
        };
        let list = val
            .get("value")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if let Some(first) = list.into_iter().next() {
            let status: InflightBundleStatus = serde_json::from_value(first)?;
            return Ok(Some(status));
        }
        Ok(None)
    }
}

pub fn build_send_bundle_payload(signed_txs_base64: &[String]) -> Result<Value> {
    if signed_txs_base64.is_empty() || signed_txs_base64.len() > MAX_BUNDLE_TXS {
        bail!(
            "Jito Bundle 交易笔数必须在 1..={MAX_BUNDLE_TXS} 之间，当前收到 {}",
            signed_txs_base64.len()
        );
    }
    Ok(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "sendBundle",
        "params": [
            signed_txs_base64,
            { "encoding": "base64" }
        ]
    }))
}

pub fn pick_random_tip_account() -> &'static str {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as usize)
        .unwrap_or(0);
    JITO_TIP_ACCOUNTS[nanos % JITO_TIP_ACCOUNTS.len()]
}

fn sol_to_lamports(sol: f64) -> u64 {
    if !sol.is_finite() || sol <= 0.0 {
        return 0;
    }
    (sol * 1_000_000_000.0).ceil() as u64
}

fn clamp_tip(raw_lamports: u64, max_tip_lamports: u64) -> u64 {
    raw_lamports
        .max(MIN_JITO_TIP_LAMPORTS)
        .min(max_tip_lamports.max(MIN_JITO_TIP_LAMPORTS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tip_floor_clamping_respects_circuit_breaker() {
        let floor = JitoTipFloor {
            time: "2026-12-26T00:00:00Z".into(),
            landed_tips_25th_percentile: 0.000001,
            landed_tips_50th_percentile: 0.000002,
            landed_tips_75th_percentile: 0.000005, // 5,000 lamports
            landed_tips_95th_percentile: 0.02,     // 20,000,000 lamports（极端行情飙升！）
            landed_tips_99th_percentile: 0.05,
            ema_landed_tips_50th_percentile: 0.000002,
        };

        // 普通 75 分位在安全范围内 -> 原样采用 5,000 lamports
        let r75 = JitoClient::recommend_tip(&floor, false, 5_000_000);
        assert_eq!(r75.clamped_tip_lamports, 5_000);
        assert!(JITO_TIP_ACCOUNTS.contains(&r75.tip_account));

        // 95 分位飙升到 0.02 SOL -> 被风控硬熔断压回 0.005 SOL (5,000,000 lamports)
        let r95 = JitoClient::recommend_tip(&floor, true, 5_000_000);
        assert_eq!(r95.clamped_tip_lamports, 5_000_000);
    }

    #[test]
    fn test_send_bundle_validates_max_5_txs() {
        assert!(build_send_bundle_payload(&[]).is_err());
        let six = vec!["tx".to_string(); 6];
        assert!(build_send_bundle_payload(&six).is_err());

        let two = vec!["tx1_b64".to_string(), "tx2_b64".to_string()];
        let payload = build_send_bundle_payload(&two).unwrap();
        assert_eq!(payload["method"], "sendBundle");
        assert_eq!(payload["params"][0].as_array().unwrap().len(), 2);
    }
}

use crate::pubkey::Pubkey;
use crate::rpc::{SimulationResult, SolanaRpcClient};
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Read;
use std::time::Duration;

pub const DEFAULT_JUPITER_API_URL: &str = "https://lite-api.jup.ag/swap/v1";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct JupiterQuote {
    pub input_mint: String,
    pub in_amount: String,
    pub output_mint: String,
    pub out_amount: String,
    pub other_amount_threshold: String,
    pub slippage_bps: u16,
    pub price_impact_pct: String,
    pub route_plan: Vec<RoutePlanStep>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RoutePlanStep {
    pub swap_info: SwapInfo,
    pub percent: u8,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct SwapInfo {
    pub label: Option<String>,
    pub input_mint: String,
    pub output_mint: String,
    pub in_amount: String,
    pub out_amount: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct JupiterSwapResponse {
    pub swap_transaction: String,
    pub last_valid_block_height: u64,
    pub prioritization_fee_lamports: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct DryRunReport {
    pub quote: JupiterQuote,
    pub route_labels: Vec<String>,
    pub tx_size_bytes: usize,
    pub signed_locally: bool,
    pub simulation: SimulationResult,
}

pub struct JupiterClient {
    http: Client,
    base_url: String,
    api_key: Option<String>,
}

impl JupiterClient {
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Result<Self> {
        let http = Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .context("failed to build Jupiter HTTP client")?;
        Ok(Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
        })
    }

    /// 1. 调 Jupiter Quote API 获取全网最优路由报价与滑点保底阈值（otherAmountThreshold）
    pub async fn get_quote(
        &self,
        input_mint: &str,
        output_mint: &str,
        amount_raw: u64,
        slippage_bps: u16,
    ) -> Result<(JupiterQuote, Value)> {
        let url = format!(
            "{}/quote?inputMint={}&outputMint={}&amount={}&slippageBps={}",
            self.base_url, input_mint, output_mint, amount_raw, slippage_bps
        );

        let mut req = self.http.get(&url);
        if let Some(key) = &self.api_key {
            req = req.header("x-api-key", key);
        }

        let resp = req.send().await.context("Jupiter quote request failed")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("Jupiter quote HTTP {status}: {text}");
        }

        let raw_json: Value = resp
            .json()
            .await
            .context("failed to parse Jupiter quote JSON")?;
        let quote: JupiterQuote = serde_json::from_value(raw_json.clone())
            .context("failed to deserialize JupiterQuote")?;
        Ok((quote, raw_json))
    }

    /// 2. 调 Jupiter Swap API，把报价组装成一包未签名的标准 Solana Transaction 字节（base64）
    pub async fn build_swap_tx(
        &self,
        quote_raw: Value,
        user_public_key: &str,
    ) -> Result<JupiterSwapResponse> {
        let url = format!("{}/swap", self.base_url);
        let body = json!({
            "quoteResponse": quote_raw,
            "userPublicKey": user_public_key,
            "wrapAndUnwrapSol": true,
            "dynamicComputeUnitLimit": true,
            "prioritizationFeeLamports": "auto"
        });

        let mut req = self.http.post(&url).json(&body);
        if let Some(key) = &self.api_key {
            req = req.header("x-api-key", key);
        }

        let resp = req.send().await.context("Jupiter swap build request failed")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("Jupiter swap build HTTP {status}: {text}");
        }

        resp.json::<JupiterSwapResponse>()
            .await
            .context("failed to parse JupiterSwapResponse")
    }

    /// 完整 Dry-run 闭环：Quote 询价 -> 构造 Swap 交易 -> 本地 Ed25519 签名演示 -> 主网 simulateTransaction 干跑
    ///
    /// - 若 `simulate_as_pubkey` 传入一个主网有 SOL 余额的地址：采用 `sigVerify=false` 干跑真实余额路径，能测出精确 CU 与成功日志；
    /// - 若未传入：本地生成一把零资产临时 Ed25519 密钥，完整走通“本地签名 + `sigVerify=true` 验签模拟”闭环。
    pub async fn dry_run_swap(
        &self,
        rpc: &SolanaRpcClient,
        input_mint: &str,
        output_mint: &str,
        amount_raw: u64,
        slippage_bps: u16,
        simulate_as_pubkey: Option<&str>,
    ) -> Result<DryRunReport> {
        let (quote, quote_raw) = self
            .get_quote(input_mint, output_mint, amount_raw, slippage_bps)
            .await?;

        let route_labels: Vec<String> = quote
            .route_plan
            .iter()
            .map(|step| {
                step.swap_info
                    .label
                    .clone()
                    .unwrap_or_else(|| "UnknownDEX".to_string())
            })
            .collect();

        let (user_pubkey_str, signing_key_opt) = match simulate_as_pubkey {
            Some(pk) => (pk.to_string(), None),
            None => {
                let sk = generate_ephemeral_signing_key()?;
                let pk = Pubkey(sk.verifying_key().to_bytes());
                (pk.to_string(), Some(sk))
            }
        };

        let swap_resp = self.build_swap_tx(quote_raw, &user_pubkey_str).await?;
        let mut raw_tx = base64::engine::general_purpose::STANDARD
            .decode(&swap_resp.swap_transaction)
            .context("failed to decode base64 swapTransaction")?;
        let tx_size_bytes = raw_tx.len();

        let (final_tx_b64, sig_verify, signed_locally) = match signing_key_opt {
            Some(sk) => {
                // 演示真实的 Solana 交易二进制签名：解析 Compact-U16 签名槽位并对 message 做 Ed25519 签名
                sign_solana_tx_wire(&mut raw_tx, &sk)?;
                (
                    base64::engine::general_purpose::STANDARD.encode(&raw_tx),
                    true,
                    true,
                )
            }
            None => (swap_resp.swap_transaction, false, false),
        };

        let simulation = rpc.simulate_transaction(&final_tx_b64, sig_verify).await?;

        Ok(DryRunReport {
            quote,
            route_labels,
            tx_size_bytes,
            signed_locally,
            simulation,
        })
    }
}

/// 手写 Solana 交易二进制线协议签名（零黑盒！）
///
/// Solana 序列化交易格式（Legacy & Versioned v0 通用）：
/// `[ compact_u16(num_sigs) | sig_0(64B) | ... | sig_{n-1}(64B) | serialized_message_bytes... ]`
/// 钱包本地签名只需要取出 `serialized_message_bytes`，做一次 Ed25519 签名，写回第 0 个 64 字节签名槽位。
pub fn sign_solana_tx_wire(tx_bytes: &mut [u8], signing_key: &SigningKey) -> Result<[u8; 64]> {
    let (num_sigs, header_len) = decode_compact_u16(tx_bytes)?;
    if num_sigs == 0 {
        bail!("invalid Solana transaction: num_signatures == 0");
    }
    let message_offset = header_len + (num_sigs as usize) * 64;
    if tx_bytes.len() <= message_offset {
        bail!(
            "truncated Solana transaction: len={} <= message_offset={}",
            tx_bytes.len(),
            message_offset
        );
    }

    let message = &tx_bytes[message_offset..];
    let signature = signing_key.sign(message);
    let sig_bytes = signature.to_bytes();
    tx_bytes[header_len..header_len + 64].copy_from_slice(&sig_bytes);
    Ok(sig_bytes)
}

fn decode_compact_u16(bytes: &[u8]) -> Result<(u16, usize)> {
    let mut val: u16 = 0;
    let mut shift = 0u32;
    for (i, &b) in bytes.iter().take(3).enumerate() {
        val |= ((b & 0x7f) as u16) << shift;
        if (b & 0x80) == 0 {
            return Ok((val, i + 1));
        }
        shift += 7;
    }
    Err(anyhow!("invalid compact_u16 length encoding"))
}

fn generate_ephemeral_signing_key() -> Result<SigningKey> {
    let mut seed = [0u8; 32];
    let mut f = std::fs::File::open("/dev/urandom")
        .context("failed to open /dev/urandom for ephemeral dry-run keypair")?;
    f.read_exact(&mut seed)?;
    Ok(SigningKey::from_bytes(&seed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signature, Verifier};

    #[test]
    fn test_sign_solana_tx_wire_format() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let msg = b"mock-solana-v0-message-payload";

        // 组装一包 1 个签名槽位 + message 的原始交易字节
        let mut tx = Vec::new();
        tx.push(1u8); // compact_u16(1)
        tx.extend_from_slice(&[0u8; 64]); // 空签名占位
        tx.extend_from_slice(msg);

        let sig_bytes = sign_solana_tx_wire(&mut tx, &sk).unwrap();
        assert_eq!(&tx[1..65], &sig_bytes);

        // 用对应公钥验签，证明签名完全合法
        let vk = sk.verifying_key();
        let sig = Signature::from_bytes(&sig_bytes);
        assert!(vk.verify(msg, &sig).is_ok());
    }
}

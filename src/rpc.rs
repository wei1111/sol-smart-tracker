use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

/// 链上 Account 的原始 KV 结构（对应 Solana 内核的 5 个字段）
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct RawAccount {
    pub lamports: u64,
    pub data: Vec<u8>,
    pub owner: String,
    pub executable: bool,
    pub rent_epoch: u64,
}

/// `getSignaturesForAddress` 返回的单条交易签名摘要
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct SignatureInfo {
    pub signature: String,
    pub slot: u64,
    pub err: Option<Value>,
    pub block_time: Option<i64>,
}

/// `getTransaction` (encoding="json", maxSupportedTransactionVersion=0) 完整响应
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawTransaction {
    pub slot: u64,
    pub block_time: Option<i64>,
    pub version: Option<Value>,
    pub transaction: EncodedTransaction,
    pub meta: Option<TxMeta>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EncodedTransaction {
    pub signatures: Vec<String>,
    pub message: TxMessage,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TxMessage {
    pub account_keys: Vec<String>,
    pub instructions: Vec<CompiledInstruction>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct CompiledInstruction {
    pub program_id_index: usize,
    pub accounts: Vec<usize>,
    pub data: String,
    pub stack_height: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct TxMeta {
    pub err: Option<Value>,
    pub fee: u64,
    pub pre_balances: Vec<u64>,
    pub post_balances: Vec<u64>,
    pub pre_token_balances: Option<Vec<TokenBalance>>,
    pub post_token_balances: Option<Vec<TokenBalance>>,
    pub inner_instructions: Option<Vec<InnerInstructionGroup>>,
    pub loaded_addresses: Option<LoadedAddresses>,
    pub compute_units_consumed: Option<u64>,
    pub log_messages: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoadedAddresses {
    pub writable: Vec<String>,
    pub readonly: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InnerInstructionGroup {
    pub index: usize,
    pub instructions: Vec<CompiledInstruction>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct TokenBalance {
    pub account_index: usize,
    pub mint: String,
    pub owner: Option<String>,
    pub ui_token_amount: UiTokenAmount,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct UiTokenAmount {
    pub amount: String,
    pub decimals: u8,
    pub ui_amount_string: Option<String>,
}

/// `simulateTransaction` 返回的链上模拟执行结果（不消耗真钱、不上链，但跑真实主网最新状态）
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimulationValue {
    pub err: Option<Value>,
    pub logs: Option<Vec<String>>,
    pub units_consumed: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct SimulationResult {
    pub slot: u64,
    pub err: Option<Value>,
    pub logs: Vec<String>,
    pub units_consumed: Option<u64>,
}

pub struct SolanaRpcClient {
    http: Client,
    url: String,
}

#[derive(Deserialize)]
struct RpcResponse<T> {
    result: Option<T>,
    error: Option<RpcError>,
}

#[derive(Deserialize)]
struct RpcError {
    code: i64,
    message: String,
}

#[derive(Deserialize)]
struct ContextValue<T> {
    context: RpcContext,
    value: T,
}

#[derive(Deserialize)]
struct RpcContext {
    slot: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RpcAccountInfo {
    lamports: u64,
    data: (String, String),
    owner: String,
    executable: bool,
    rent_epoch: u64,
}

impl SolanaRpcClient {
    pub fn new(url: impl Into<String>) -> Result<Self> {
        let http = Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .context("failed to build HTTP client")?;
        Ok(Self {
            http,
            url: url.into(),
        })
    }

    async fn call<T: for<'de> Deserialize<'de>>(&self, method: &str, params: Value) -> Result<T> {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        });

        let resp = self
            .http
            .post(&self.url)
            .json(&body)
            .send()
            .await
            .with_context(|| format!("RPC HTTP request failed for method '{method}'"))?;

        if !resp.status().is_success() {
            bail!("RPC HTTP status {} for method '{method}'", resp.status());
        }

        let parsed: RpcResponse<T> = resp
            .json()
            .await
            .with_context(|| format!("failed to decode JSON-RPC response for '{method}'"))?;

        if let Some(err) = parsed.error {
            bail!("RPC error {} ({method}): {}", err.code, err.message);
        }

        parsed
            .result
            .ok_or_else(|| anyhow!("RPC returned neither result nor error for '{method}'"))
    }

    /// 获取链上某一行 Account（返回 slot 和 5 个 KV 字段；账户不存在则返回 None）
    pub async fn get_account_info(&self, address: &str) -> Result<(u64, Option<RawAccount>)> {
        let params = json!([
            address,
            {
                "encoding": "base64",
                "commitment": "confirmed"
            }
        ]);

        let resp: ContextValue<Option<RpcAccountInfo>> =
            self.call("getAccountInfo", params).await?;

        let account = match resp.value {
            None => None,
            Some(info) => {
                let raw_bytes = base64::engine::general_purpose::STANDARD
                    .decode(&info.data.0)
                    .with_context(|| format!("failed to base64-decode account data for {address}"))?;
                Some(RawAccount {
                    lamports: info.lamports,
                    data: raw_bytes,
                    owner: info.owner,
                    executable: info.executable,
                    rent_epoch: info.rent_epoch,
                })
            }
        };

        Ok((resp.context.slot, account))
    }

    /// 获取某个地址（钱包或 Program ID）最近确认的交易签名列表
    pub async fn get_signatures_for_address(
        &self,
        address: &str,
        limit: usize,
    ) -> Result<Vec<SignatureInfo>> {
        let params = json!([
            address,
            {
                "limit": limit,
                "commitment": "confirmed"
            }
        ]);
        self.call("getSignaturesForAddress", params).await
    }

    /// 拉取单笔交易的完整执行详情（传 maxSupportedTransactionVersion=1 兼容 legacy / v0 / v1 交易）
    pub async fn get_transaction(&self, signature: &str) -> Result<Option<RawTransaction>> {
        let params = json!([
            signature,
            {
                "encoding": "json",
                "commitment": "confirmed",
                "maxSupportedTransactionVersion": 1
            }
        ]);
        self.call("getTransaction", params).await
    }

    /// 在主网最新状态上模拟执行一笔交易（Dry-run：不花真钱、不上链，可测真实 CU 消耗与合约日志）
    pub async fn simulate_transaction(
        &self,
        tx_base64: &str,
        sig_verify: bool,
    ) -> Result<SimulationResult> {
        let params = json!([
            tx_base64,
            {
                "encoding": "base64",
                "commitment": "confirmed",
                "sigVerify": sig_verify,
                "replaceRecentBlockhash": !sig_verify
            }
        ]);
        let resp: ContextValue<SimulationValue> =
            self.call("simulateTransaction", params).await?;
        Ok(SimulationResult {
            slot: resp.context.slot,
            err: resp.value.err,
            logs: resp.value.logs.unwrap_or_default(),
            units_consumed: resp.value.units_consumed,
        })
    }
}

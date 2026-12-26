use crate::jito::JITO_TIP_ACCOUNTS;
use crate::rpc::{RawTransaction, TokenBalance};
use anyhow::{anyhow, Result};
use std::collections::{BTreeMap, BTreeSet};

pub const WSOL_MINT: &str = "So11111111111111111111111111111111111111112";
pub const USDC_MINT: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
pub const USDT_MINT: &str = "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB";
pub const JUPITER_V6_PROGRAM: &str = "JUP6LkbZbjS1jKKwapdHNy74zcZ3tLUZoi5QNyVTaV4";

#[derive(Debug, Clone)]
pub struct ParsedInstructionNode {
    pub index: usize,
    pub program_id: String,
    pub program_name: &'static str,
    pub cpi_calls: Vec<CpiCall>,
}

#[derive(Debug, Clone)]
pub struct CpiCall {
    pub stack_height: u32,
    pub program_id: String,
    pub program_name: &'static str,
}

#[derive(Debug, Clone)]
pub struct TokenDelta {
    pub mint: String,
    pub symbol: &'static str,
    pub decimals: u8,
    pub delta_raw: i128,
}

#[derive(Debug, Clone)]
pub struct SwapSummary {
    pub trader: String,
    pub protocols: Vec<&'static str>,
    pub spent: Vec<TokenDelta>,
    pub received: Vec<TokenDelta>,
}

#[derive(Debug, Clone)]
pub struct ParsedTx {
    pub signature: String,
    pub slot: u64,
    pub block_time: Option<i64>,
    pub version: String,
    pub succeeded: bool,
    pub fee_lamports: u64,
    pub compute_units: Option<u64>,
    pub fee_payer: String,
    pub static_keys_count: usize,
    pub alt_writable_count: usize,
    pub alt_readonly_count: usize,
    pub jito_tip_detected: bool,
    pub native_sol_delta_lamports: i128,
    pub native_sol_delta_excl_fee: i128,
    pub token_deltas: Vec<TokenDelta>,
    pub call_tree: Vec<ParsedInstructionNode>,
    pub swap: Option<SwapSummary>,
}

/// 将已知 Solana Program ID 映射为可读名称
pub fn known_program_name(program_id: &str) -> &'static str {
    match program_id {
        "11111111111111111111111111111111" => "System Program",
        "ComputeBudget111111111111111111111111111111" => "ComputeBudget (CU/优先费)",
        "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA" => "SPL Token",
        "TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb" => "SPL Token-2022",
        "ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL" => "Associated Token Program",
        "MemoSq4gqABAXKb96qnH8TysNcWxMyWCqXgDLGmfcHr"
        | "Memo1UhkJRfHyvLMcVucJwxXeuD728EqVDDwQDxFMNo" => "Memo Program",
        "JUP6LkbZbjS1jKKwapdHNy74zcZ3tLUZoi5QNyVTaV4" => "Jupiter v6",
        "675kPX9MHTjS2zt1qfr1NYHuzeLXfQM9H24wFSUt1Mp8" => "Raydium AMM v4",
        "CAMMCzo5YL8w4VFF8KVHrK22GGUsp5VTaW7grrKgrWqK" => "Raydium CLMM",
        "CPMMoo8L3F4NbTegBCKVNunggL7H1ZpdTHKxQB5qKP1C" => "Raydium CPMM",
        "whirLbMiicVdio4qvUfM5KAg6Ct8VwpYzGff3uctyCc" => "Orca Whirlpool",
        "LBUZKhRxPF3XUpBCjp4YzTKgLccjZhTSDM9YuVaPwxo" => "Meteora DLMM",
        "Eo7WjKq67rjJQSZxS6z3YkapzY3eMj6Xy8X5EQVn5UaB" => "Meteora Pools",
        "cpamdpZCGKUy5JxQXB4dcpGPiikHawvSWAd6mEn1sGG" => "Meteora DAMM v2",
        "6EF8rrecthR5Dkzon8Nwu78hRvfCKubJ14M5uBEwF6P" => "Pump.fun",
        "pAMMBay6oceH9fJKBRHGP5D4bD4sWpmSwMn52FMfXEA" => "PumpSwap AMM",
        "PhoeNiXZ8ByJGLkxNfZRnkUfjvmuYqLR89jjFHGqdXY" => "Phoenix DEX",
        "opnb2LAfJYbRMAHHvqjCwQxanZn7ReEHp1k81EohpZb" => "OpenBook v2",
        "SoLFiHG9TfgtdUXUjWAxi3LtvYuFyDLVhBWxdMZxyCe" => "SolFi",
        "ZERor4xhbUycZ6gb9ntrhqscUcZmAbQDjEAtCf4hbZY" => "ZeroFi",
        "SCoRcH8c2dpjvcJD6FiPbCSQyQgu3PcUAWj2Xxx3mqn" => "Scorch",
        _ => "Unknown Program",
    }
}

pub fn known_mint_symbol(mint: &str) -> &'static str {
    match mint {
        WSOL_MINT => "SOL",
        USDC_MINT => "USDC",
        USDT_MINT => "USDT",
        "JUPyiwrYJFskUPiHa7hkeR8VUtAeFoSYbKedZNsDvCN" => "JUP",
        "DezXAZ8z7PnrnRJjz3wXBoRgixCa6xjnB7YaB1pPB263" => "BONK",
        "EKpQGSJtjMFqKZ9KQanSqYXRcF8fBopzLHYxdM65zcjm" => "WIF",
        "mSoLzYCxHdYgdzU16g5QSh3i5K3z3KZK7ytfqcJm7So" => "mSOL",
        "J1toso1uCk3RLmjorhTtrVwY9HJ7X8V9yYac6Y7kGCPn" => "JitoSOL",
        _ => "TOKEN",
    }
}

fn is_dex_program(program_id: &str) -> bool {
    matches!(
        program_id,
        "JUP6LkbZbjS1jKKwapdHNy74zcZ3tLUZoi5QNyVTaV4"
            | "675kPX9MHTjS2zt1qfr1NYHuzeLXfQM9H24wFSUt1Mp8"
            | "CAMMCzo5YL8w4VFF8KVHrK22GGUsp5VTaW7grrKgrWqK"
            | "CPMMoo8L3F4NbTegBCKVNunggL7H1ZpdTHKxQB5qKP1C"
            | "whirLbMiicVdio4qvUfM5KAg6Ct8VwpYzGff3uctyCc"
            | "LBUZKhRxPF3XUpBCjp4YzTKgLccjZhTSDM9YuVaPwxo"
            | "Eo7WjKq67rjJQSZxS6z3YkapzY3eMj6Xy8X5EQVn5UaB"
            | "cpamdpZCGKUy5JxQXB4dcpGPiikHawvSWAd6mEn1sGG"
            | "6EF8rrecthR5Dkzon8Nwu78hRvfCKubJ14M5uBEwF6P"
            | "pAMMBay6oceH9fJKBRHGP5D4bD4sWpmSwMn52FMfXEA"
            | "PhoeNiXZ8ByJGLkxNfZRnkUfjvmuYqLR89jjFHGqdXY"
            | "opnb2LAfJYbRMAHHvqjCwQxanZn7ReEHp1k81EohpZb"
            | "SoLFiHG9TfgtdUXUjWAxi3LtvYuFyDLVhBWxdMZxyCe"
            | "ZERor4xhbUycZ6gb9ntrhqscUcZmAbQDjEAtCf4hbZY"
    )
}

/// 解析一笔主网交易：还原 ALT 扩展后的完整账户表、CPI 调用树、SOL/Token 净变动和 Swap 摘要
pub fn parse_transaction(tx: &RawTransaction) -> Result<ParsedTx> {
    let meta = tx
        .meta
        .as_ref()
        .ok_or_else(|| anyhow!("transaction has no meta field"))?;

    let signature = tx
        .transaction
        .signatures
        .first()
        .cloned()
        .unwrap_or_default();

    // 关键细节（对应前面讲的 ALT 原理）：
    // v0 交易的完整 account_keys = 静态 accountKeys + ALT(loadedAddresses.writable) + ALT(loadedAddresses.readonly)
    let static_keys = &tx.transaction.message.account_keys;
    let (alt_w, alt_r) = match &meta.loaded_addresses {
        Some(loaded) => (loaded.writable.as_slice(), loaded.readonly.as_slice()),
        None => (&[][..], &[][..]),
    };

    let mut full_keys: Vec<&str> =
        Vec::with_capacity(static_keys.len() + alt_w.len() + alt_r.len());
    full_keys.extend(static_keys.iter().map(String::as_str));
    full_keys.extend(alt_w.iter().map(String::as_str));
    full_keys.extend(alt_r.iter().map(String::as_str));

    let fee_payer = full_keys
        .first()
        .copied()
        .ok_or_else(|| anyhow!("transaction has empty accountKeys"))?
        .to_string();

    let jito_tip_detected = full_keys
        .iter()
        .any(|addr| JITO_TIP_ACCOUNTS.contains(addr));

    // 构建顶层指令 -> 嵌套 CPI (innerInstructions) 调用树，并收集涉及的 DEX 协议
    let mut inner_map: BTreeMap<usize, Vec<CpiCall>> = BTreeMap::new();
    let mut dex_protocols: BTreeSet<&'static str> = BTreeSet::new();

    if let Some(groups) = &meta.inner_instructions {
        for group in groups {
            let mut calls = Vec::with_capacity(group.instructions.len());
            for ix in &group.instructions {
                let pid = full_keys
                    .get(ix.program_id_index)
                    .copied()
                    .unwrap_or("OUT_OF_RANGE");
                let pname = known_program_name(pid);
                if is_dex_program(pid) {
                    dex_protocols.insert(pname);
                }
                calls.push(CpiCall {
                    stack_height: ix.stack_height.unwrap_or(2),
                    program_id: pid.to_string(),
                    program_name: pname,
                });
            }
            inner_map.insert(group.index, calls);
        }
    }

    let mut call_tree = Vec::with_capacity(tx.transaction.message.instructions.len());
    for (idx, ix) in tx.transaction.message.instructions.iter().enumerate() {
        let pid = full_keys
            .get(ix.program_id_index)
            .copied()
            .unwrap_or("OUT_OF_RANGE");
        let pname = known_program_name(pid);
        if is_dex_program(pid) {
            dex_protocols.insert(pname);
        }
        call_tree.push(ParsedInstructionNode {
            index: idx,
            program_id: pid.to_string(),
            program_name: pname,
            cpi_calls: inner_map.remove(&idx).unwrap_or_default(),
        });
    }

    // 计算 fee_payer 的原生 SOL 净变动
    let pre_sol = *meta.pre_balances.first().unwrap_or(&0) as i128;
    let post_sol = *meta.post_balances.first().unwrap_or(&0) as i128;
    let native_sol_delta = post_sol - pre_sol;
    let native_sol_delta_excl_fee = native_sol_delta + meta.fee as i128;

    // 计算 fee_payer 的所有 SPL Token 净变动（按 Mint 聚合，覆盖新建 ATA 和关闭 ATA 的边界场景）
    let mut token_deltas = compute_owner_token_deltas(
        &fee_payer,
        meta.pre_token_balances.as_deref().unwrap_or(&[]),
        meta.post_token_balances.as_deref().unwrap_or(&[]),
    );

    // 合并原生 SOL 净变动与 WSOL Token 净变动（DEX 交易常在单笔交易里临时 wrap/unwrap SOL）
    let wsol_pos = token_deltas.iter().position(|d| d.mint == WSOL_MINT);
    let combined_sol_delta = match wsol_pos {
        Some(pos) => {
            let wsol = token_deltas.remove(pos);
            native_sol_delta_excl_fee + wsol.delta_raw
        }
        None => native_sol_delta_excl_fee,
    };

    // 过滤掉极小的租金/粉尘噪音（仅针对原生 SOL；真实业务中 > 0.0001 SOL 视为有效资金流）
    let mut all_assets: Vec<TokenDelta> = Vec::new();
    if combined_sol_delta.abs() >= 100_000 {
        all_assets.push(TokenDelta {
            mint: WSOL_MINT.to_string(),
            symbol: "SOL",
            decimals: 9,
            delta_raw: combined_sol_delta,
        });
    }
    all_assets.extend(token_deltas.iter().cloned());

    // 只要交易成功、有至少一种卖出资产和一种买入资产，且涉及 DEX（或发生多币种互换），就归纳出 Swap 摘要
    let succeeded = meta.err.is_none();
    let spent: Vec<TokenDelta> = all_assets
        .iter()
        .filter(|d| d.delta_raw < 0)
        .cloned()
        .collect();
    let received: Vec<TokenDelta> = all_assets
        .iter()
        .filter(|d| d.delta_raw > 0)
        .cloned()
        .collect();

    let swap = if succeeded && !spent.is_empty() && !received.is_empty() && !dex_protocols.is_empty()
    {
        Some(SwapSummary {
            trader: fee_payer.clone(),
            protocols: dex_protocols.into_iter().collect(),
            spent,
            received,
        })
    } else {
        None
    };

    let version = match &tx.version {
        Some(v) => v.to_string().trim_matches('"').to_string(),
        None => "legacy".to_string(),
    };

    Ok(ParsedTx {
        signature,
        slot: tx.slot,
        block_time: tx.block_time,
        version,
        succeeded,
        fee_lamports: meta.fee,
        compute_units: meta.compute_units_consumed,
        fee_payer,
        static_keys_count: static_keys.len(),
        alt_writable_count: alt_w.len(),
        alt_readonly_count: alt_r.len(),
        jito_tip_detected,
        native_sol_delta_lamports: native_sol_delta,
        native_sol_delta_excl_fee,
        token_deltas,
        call_tree,
        swap,
    })
}

fn compute_owner_token_deltas(
    owner: &str,
    pre: &[TokenBalance],
    post: &[TokenBalance],
) -> Vec<TokenDelta> {
    // key = mint -> (decimals, pre_sum, post_sum)
    let mut by_mint: BTreeMap<String, (u8, i128, i128)> = BTreeMap::new();

    for tb in pre {
        if tb.owner.as_deref() == Some(owner) {
            let amt = tb.ui_token_amount.amount.parse::<i128>().unwrap_or(0);
            let entry = by_mint
                .entry(tb.mint.clone())
                .or_insert((tb.ui_token_amount.decimals, 0, 0));
            entry.1 += amt;
        }
    }

    for tb in post {
        if tb.owner.as_deref() == Some(owner) {
            let amt = tb.ui_token_amount.amount.parse::<i128>().unwrap_or(0);
            let entry = by_mint
                .entry(tb.mint.clone())
                .or_insert((tb.ui_token_amount.decimals, 0, 0));
            entry.0 = tb.ui_token_amount.decimals;
            entry.2 += amt;
        }
    }

    by_mint
        .into_iter()
        .filter_map(|(mint, (decimals, pre_sum, post_sum))| {
            let delta_raw = post_sum - pre_sum;
            if delta_raw == 0 {
                None
            } else {
                let symbol = known_mint_symbol(&mint);
                Some(TokenDelta {
                    mint,
                    symbol,
                    decimals,
                    delta_raw,
                })
            }
        })
        .collect()
}

/// 将带正负号的原始整数金额按小数位格式化（避免浮点误差）
pub fn format_signed_amount(delta: i128, decimals: u8) -> String {
    let sign = if delta >= 0 { "+" } else { "-" };
    let abs = delta.unsigned_abs();
    if decimals == 0 {
        return format!("{sign}{abs}");
    }
    let scale = 10u128.pow(decimals as u32);
    let whole = abs / scale;
    let frac = abs % scale;
    let frac_str = format!("{frac:0width$}", width = decimals as usize);
    let trimmed = frac_str.trim_end_matches('0');
    if trimmed.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{trimmed}")
    }
}

pub fn short_addr(addr: &str) -> String {
    if addr.len() <= 12 {
        addr.to_string()
    } else {
        format!("{}..{}", &addr[..4], &addr[addr.len() - 4..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::*;

    #[test]
    fn test_parse_v0_jupiter_swap_with_alt_and_cpi() {
        let tx = RawTransaction {
            slot: 486_000_000,
            block_time: Some(1_766_700_000),
            version: Some(serde_json::json!(0)),
            transaction: EncodedTransaction {
                signatures: vec!["5FakeSig11111111111111111111111111111111".into()],
                message: TxMessage {
                    account_keys: vec![
                        "TraderWallet1111111111111111111111111111111".into(),
                        "ComputeBudget111111111111111111111111111111".into(),
                        JUPITER_V6_PROGRAM.into(),
                    ],
                    instructions: vec![
                        CompiledInstruction {
                            program_id_index: 1,
                            accounts: vec![],
                            data: "".into(),
                            stack_height: Some(1),
                        },
                        CompiledInstruction {
                            program_id_index: 2,
                            accounts: vec![0],
                            data: "".into(),
                            stack_height: Some(1),
                        },
                    ],
                },
            },
            meta: Some(TxMeta {
                err: None,
                fee: 15_000, // 5000 base + 10000 priority fee
                pre_balances: vec![2_000_000_000, 1, 1],
                post_balances: vec![999_985_000, 1, 1], // 花掉整 1.0 SOL + 15,000 fee
                pre_token_balances: Some(vec![]), // 新建 USDC ATA，交易前不存在
                post_token_balances: Some(vec![TokenBalance {
                    account_index: 3,
                    mint: USDC_MINT.into(),
                    owner: Some("TraderWallet1111111111111111111111111111111".into()),
                    ui_token_amount: UiTokenAmount {
                        amount: "185250000".into(), // 185.25 USDC
                        decimals: 6,
                        ui_amount_string: Some("185.25".into()),
                    },
                }]),
                inner_instructions: Some(vec![InnerInstructionGroup {
                    index: 1,
                    instructions: vec![
                        CompiledInstruction {
                            program_id_index: 3, // 来自 ALT loadedAddresses.writable[0]
                            accounts: vec![],
                            data: "".into(),
                            stack_height: Some(2),
                        },
                        CompiledInstruction {
                            program_id_index: 4, // 来自 ALT loadedAddresses.readonly[0]
                            accounts: vec![],
                            data: "".into(),
                            stack_height: Some(3),
                        },
                    ],
                }]),
                loaded_addresses: Some(LoadedAddresses {
                    writable: vec!["675kPX9MHTjS2zt1qfr1NYHuzeLXfQM9H24wFSUt1Mp8".into()],
                    readonly: vec!["TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA".into()],
                }),
                compute_units_consumed: Some(92_340),
                log_messages: None,
            }),
        };

        let parsed = parse_transaction(&tx).unwrap();
        assert!(parsed.succeeded);
        assert_eq!(parsed.version, "0");
        assert_eq!(parsed.alt_writable_count, 1);
        assert_eq!(parsed.alt_readonly_count, 1);
        assert_eq!(parsed.call_tree[1].program_name, "Jupiter v6");
        assert_eq!(parsed.call_tree[1].cpi_calls[0].program_name, "Raydium AMM v4");
        assert_eq!(parsed.call_tree[1].cpi_calls[1].program_name, "SPL Token");

        let swap = parsed.swap.expect("should detect DEX swap");
        assert_eq!(swap.spent[0].symbol, "SOL");
        assert_eq!(format_signed_amount(swap.spent[0].delta_raw, 9), "-1");
        assert_eq!(swap.received[0].symbol, "USDC");
        assert_eq!(format_signed_amount(swap.received[0].delta_raw, 6), "+185.25");
    }
}

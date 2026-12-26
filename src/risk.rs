use crate::pubkey::TOKEN_PROGRAM_ID;
use crate::rpc::SolanaRpcClient;
use crate::spl_token::{format_token_amount, SplMint, SPL_MINT_LEN};
use anyhow::{bail, Result};

/// Solana 官方 Token-2022 Program（支持 TransferFee / PermanentDelegate 等扩展字段）
pub const TOKEN_2022_PROGRAM_ID: &str = "TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb";

#[derive(Debug, Clone)]
pub struct RiskPolicy {
    /// 是否拦截保留增发权限（mint_authority != None）的代币
    pub block_mint_authority: bool,
    /// 是否拦截保留冻结权限（freeze_authority != None）的代币（防蜜罐/貔貅盘）
    pub block_freeze_authority: bool,
    /// 是否拦截带扩展字段的 Token-2022（可能含隐性转账税或 PermanentDelegate 强行划转权限）
    pub block_token_2022_extensions: bool,
    /// 单笔交易硬金额上限（lamports），防止配置失误打光钱包
    pub max_sol_per_trade_lamports: u64,
    /// 最大允许滑点（bps，例如 300 = 3%）
    pub max_slippage_bps: u16,
    /// 单笔 Jito Tip 硬熔断上限（lamports）
    pub max_jito_tip_lamports: u64,
}

impl Default for RiskPolicy {
    fn default() -> Self {
        Self {
            block_mint_authority: true,
            block_freeze_authority: true,
            block_token_2022_extensions: false, // 默认警告不硬拦，由策略按需开启
            max_sol_per_trade_lamports: 500_000_000, // 0.5 SOL 硬上限
            max_slippage_bps: 300,                   // 3.00% 硬上限
            max_jito_tip_lamports: 5_000_000,        // 0.005 SOL 硬熔断上限
        }
    }
}

#[derive(Debug, Clone)]
pub struct TokenRiskReport {
    pub mint: String,
    pub token_program: String,
    pub is_token_2022: bool,
    pub has_extensions: bool,
    pub decimals: u8,
    pub total_supply_ui: String,
    pub mint_authority: Option<String>,
    pub freeze_authority: Option<String>,
    pub passed: bool,
    pub block_reasons: Vec<String>,
    pub warnings: Vec<String>,
}

/// 交易前强制参数熔断校验（纯本地，零网络延迟）
pub fn check_trade_limits(
    sol_lamports: u64,
    slippage_bps: u16,
    jito_tip_lamports: u64,
    policy: &RiskPolicy,
) -> Result<()> {
    if sol_lamports == 0 {
        bail!("风控拦截: 交易金额不能为 0");
    }
    if sol_lamports > policy.max_sol_per_trade_lamports {
        bail!(
            "风控拦截: 单笔金额 {} SOL 超过硬上限 {} SOL",
            format_token_amount(sol_lamports, 9),
            format_token_amount(policy.max_sol_per_trade_lamports, 9)
        );
    }
    if slippage_bps > policy.max_slippage_bps {
        bail!(
            "风控拦截: 滑点 {} bps 超过硬上限 {} bps",
            slippage_bps,
            policy.max_slippage_bps
        );
    }
    if jito_tip_lamports > policy.max_jito_tip_lamports {
        bail!(
            "风控拦截: Jito Tip {} lamports 超过硬熔断上限 {} lamports",
            jito_tip_lamports,
            policy.max_jito_tip_lamports
        );
    }
    Ok(())
}

/// 链上 Mint 权限安全体检（拉取 82B Mint Account 检查增发/冻结/Token-2022 扩展风险）
pub async fn inspect_token_risk(
    rpc: &SolanaRpcClient,
    mint_str: &str,
    policy: &RiskPolicy,
) -> Result<TokenRiskReport> {
    let (_, acc_opt) = rpc.get_account_info(mint_str).await?;
    let Some(acc) = acc_opt else {
        bail!("链上未找到 Mint Account: {mint_str}");
    };

    evaluate_mint_bytes(mint_str, &acc.owner, &acc.data, policy)
}

/// 纯函数风险评估（与网络解耦，方便单测覆盖各种蜜罐/权限组合）
pub fn evaluate_mint_bytes(
    mint_str: &str,
    account_owner: &str,
    data: &[u8],
    policy: &RiskPolicy,
) -> Result<TokenRiskReport> {
    if account_owner != TOKEN_PROGRAM_ID && account_owner != TOKEN_2022_PROGRAM_ID {
        bail!(
            "账户 {mint_str} 的 owner={account_owner} 既不是 SPL Token 也不是 Token-2022，不是合法 Mint"
        );
    }

    let parsed = SplMint::unpack(data)?;
    let is_token_2022 = account_owner == TOKEN_2022_PROGRAM_ID;
    let has_extensions = is_token_2022 && data.len() > SPL_MINT_LEN;

    let mut block_reasons = Vec::new();
    let mut warnings = Vec::new();

    let mint_authority = parsed.mint_authority.map(|p| p.to_string());
    let freeze_authority = parsed.freeze_authority.map(|p| p.to_string());

    if let Some(auth) = &mint_authority {
        let msg = format!("未丢弃增发权限 mint_authority={auth}（随时可无限印币砸盘）");
        if policy.block_mint_authority {
            block_reasons.push(msg);
        } else {
            warnings.push(msg);
        }
    }

    if let Some(auth) = &freeze_authority {
        let msg = format!("未丢弃冻结权限 freeze_authority={auth}（随时可冻结你的 ATA 变蜜罐）");
        if policy.block_freeze_authority {
            block_reasons.push(msg);
        } else {
            warnings.push(msg);
        }
    }

    if has_extensions {
        let msg = format!(
            "Token-2022 带有扩展区（总长 {}B > 82B），可能含转账税或 PermanentDelegate 划转权限",
            data.len()
        );
        if policy.block_token_2022_extensions {
            block_reasons.push(msg);
        } else {
            warnings.push(msg);
        }
    }

    Ok(TokenRiskReport {
        mint: mint_str.to_string(),
        token_program: account_owner.to_string(),
        is_token_2022,
        has_extensions,
        decimals: parsed.decimals,
        total_supply_ui: format_token_amount(parsed.supply, parsed.decimals),
        mint_authority,
        freeze_authority,
        passed: block_reasons.is_empty(),
        block_reasons,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pubkey::{Pubkey, USDC_MINT_MAINNET};
    use std::str::FromStr;

    #[test]
    fn test_risk_blocks_mint_and_freeze_authorities() {
        let authority = Pubkey::from_str("vines1vzrYbzLMRdu58ou5XTby4qAqVRLmqo36NKPTg").unwrap();
        let mut buf = [0u8; SPL_MINT_LEN];
        // 开启 mint_authority (Some)
        buf[0..4].copy_from_slice(&1u32.to_le_bytes());
        buf[4..36].copy_from_slice(authority.as_bytes());
        // supply & decimals
        buf[36..44].copy_from_slice(&1_000_000_000u64.to_le_bytes());
        buf[44] = 6;
        buf[45] = 1;
        // 开启 freeze_authority (Some)
        buf[46..50].copy_from_slice(&1u32.to_le_bytes());
        buf[50..82].copy_from_slice(authority.as_bytes());

        let report =
            evaluate_mint_bytes(USDC_MINT_MAINNET, TOKEN_PROGRAM_ID, &buf, &RiskPolicy::default())
                .unwrap();
        assert!(!report.passed);
        assert_eq!(report.block_reasons.len(), 2);
    }

    #[test]
    fn test_risk_passes_renounced_meme_token() {
        let mut buf = [0u8; SPL_MINT_LEN];
        buf[36..44].copy_from_slice(&1_000_000_000_000u64.to_le_bytes());
        buf[44] = 6;
        buf[45] = 1;
        // mint_authority = None (0), freeze_authority = None (0)

        let report =
            evaluate_mint_bytes("RenouncedMint111", TOKEN_PROGRAM_ID, &buf, &RiskPolicy::default())
                .unwrap();
        assert!(report.passed);
        assert!(report.block_reasons.is_empty());
    }

    #[test]
    fn test_trade_limit_circuit_breaker() {
        let policy = RiskPolicy::default();
        assert!(check_trade_limits(100_000_000, 100, 10_000, &policy).is_ok());
        assert!(check_trade_limits(900_000_000, 100, 10_000, &policy).is_err()); // 超过 0.5 SOL
        assert!(check_trade_limits(100_000_000, 500, 10_000, &policy).is_err()); // 超过 300 bps
        assert!(check_trade_limits(100_000_000, 100, 9_000_000, &policy).is_err()); // 超过小费熔断
    }
}

use crate::pubkey::Pubkey;
use anyhow::{bail, Result};

/// SPL Token Mint Account 固定长度（82 字节）
pub const SPL_MINT_LEN: usize = 82;

/// SPL Token Account (ATA) 固定长度（165 字节）
pub const SPL_TOKEN_ACCOUNT_LEN: usize = 165;

/// 某一种代币的全局定义行（Mint Account, 82 bytes）
///
/// 二进制布局（小端序 Little-Endian）：
/// - [0..4]   mint_authority_option (u32: 0=None, 1=Some)
/// - [4..36]  mint_authority (Pubkey)
/// - [36..44] supply (u64)
/// - [44]     decimals (u8)
/// - [45]     is_initialized (u8: 0/1)
/// - [46..50] freeze_authority_option (u32)
/// - [50..82] freeze_authority (Pubkey)
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct SplMint {
    pub mint_authority: Option<Pubkey>,
    pub supply: u64,
    pub decimals: u8,
    pub is_initialized: bool,
    pub freeze_authority: Option<Pubkey>,
}

impl SplMint {
    pub fn unpack(data: &[u8]) -> Result<Self> {
        if data.len() < SPL_MINT_LEN {
            bail!(
                "invalid Mint Account data length: expected at least {SPL_MINT_LEN} bytes, got {}",
                data.len()
            );
        }

        let mint_authority = read_c_option_pubkey(&data[0..36])?;
        let supply = u64::from_le_bytes(data[36..44].try_into()?);
        let decimals = data[44];
        let is_initialized = data[45] != 0;
        let freeze_authority = read_c_option_pubkey(&data[46..82])?;

        Ok(Self {
            mint_authority,
            supply,
            decimals,
            is_initialized,
            freeze_authority,
        })
    }
}

/// 单个用户持有某种代币的余额行（SPL Token Account / ATA, 165 bytes）
///
/// 二进制布局（小端序 Little-Endian）：
/// - [0..32]    mint (Pubkey: 这是什么币)
/// - [32..64]   owner (Pubkey: 谁拥有花这笔余额的权限，即用户钱包地址)
/// - [64..72]   amount (u64: 原始整数余额，需除以 10^decimals)
/// - [72..108]  delegate (COption<Pubkey>: 授权代扣地址)
/// - [108]      state (u8: 0=Uninitialized, 1=Initialized, 2=Frozen)
/// - [109..121] is_native (COption<u64>: 如果是 WSOL 则有值)
/// - [121..129] delegated_amount (u64)
/// - [129..165] close_authority (COption<Pubkey>)
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct SplTokenAccount {
    pub mint: Pubkey,
    pub owner: Pubkey,
    pub amount: u64,
    pub delegate: Option<Pubkey>,
    pub state: TokenAccountState,
    pub is_native: Option<u64>,
    pub delegated_amount: u64,
    pub close_authority: Option<Pubkey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenAccountState {
    Uninitialized,
    Initialized,
    Frozen,
}

impl SplTokenAccount {
    pub fn unpack(data: &[u8]) -> Result<Self> {
        if data.len() < SPL_TOKEN_ACCOUNT_LEN {
            bail!(
                "invalid SPL Token Account data length: expected at least {SPL_TOKEN_ACCOUNT_LEN} bytes, got {}",
                data.len()
            );
        }

        let mint = Pubkey::from_slice(&data[0..32])?;
        let owner = Pubkey::from_slice(&data[32..64])?;
        let amount = u64::from_le_bytes(data[64..72].try_into()?);
        let delegate = read_c_option_pubkey(&data[72..108])?;
        let state = match data[108] {
            0 => TokenAccountState::Uninitialized,
            1 => TokenAccountState::Initialized,
            2 => TokenAccountState::Frozen,
            other => bail!("unknown SPL Token Account state byte: {other}"),
        };
        let is_native = read_c_option_u64(&data[109..121])?;
        let delegated_amount = u64::from_le_bytes(data[121..129].try_into()?);
        let close_authority = read_c_option_pubkey(&data[129..165])?;

        Ok(Self {
            mint,
            owner,
            amount,
            delegate,
            state,
            is_native,
            delegated_amount,
            close_authority,
        })
    }
}

/// 将原始整数余额按小数位格式化（避免浮点精度误差）
pub fn format_token_amount(raw: u64, decimals: u8) -> String {
    if decimals == 0 {
        return raw.to_string();
    }
    let scale = 10u128.pow(decimals as u32);
    let raw_u128 = raw as u128;
    let whole = raw_u128 / scale;
    let frac = raw_u128 % scale;
    format!("{whole}.{frac:0width$}", width = decimals as usize)
}

fn read_c_option_pubkey(slice: &[u8]) -> Result<Option<Pubkey>> {
    let tag = u32::from_le_bytes(slice[0..4].try_into()?);
    match tag {
        0 => Ok(None),
        1 => Ok(Some(Pubkey::from_slice(&slice[4..36])?)),
        other => bail!("invalid COption<Pubkey> tag: {other}"),
    }
}

fn read_c_option_u64(slice: &[u8]) -> Result<Option<u64>> {
    let tag = u32::from_le_bytes(slice[0..4].try_into()?);
    match tag {
        0 => Ok(None),
        1 => Ok(Some(u64::from_le_bytes(slice[4..12].try_into()?))),
        other => bail!("invalid COption<u64> tag: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pubkey::USDC_MINT_MAINNET;
    use std::str::FromStr;

    #[test]
    fn test_unpack_token_account_165_bytes() {
        let mint = Pubkey::from_str(USDC_MINT_MAINNET).unwrap();
        let owner = Pubkey::from_str("vines1vzrYbzLMRdu58ou5XTby4qAqVRLmqo36NKPTg").unwrap();

        let mut buf = [0u8; SPL_TOKEN_ACCOUNT_LEN];
        buf[0..32].copy_from_slice(mint.as_bytes());
        buf[32..64].copy_from_slice(owner.as_bytes());
        buf[64..72].copy_from_slice(&123_456_789u64.to_le_bytes()); // 123.456789 USDC
        buf[108] = 1; // Initialized

        let parsed = SplTokenAccount::unpack(&buf).unwrap();
        assert_eq!(parsed.mint, mint);
        assert_eq!(parsed.owner, owner);
        assert_eq!(parsed.amount, 123_456_789);
        assert_eq!(parsed.state, TokenAccountState::Initialized);
        assert_eq!(format_token_amount(parsed.amount, 6), "123.456789");
    }

    #[test]
    fn test_unpack_mint_82_bytes() {
        let mut buf = [0u8; SPL_MINT_LEN];
        buf[36..44].copy_from_slice(&1_000_000_000u64.to_le_bytes());
        buf[44] = 6;
        buf[45] = 1;

        let mint = SplMint::unpack(&buf).unwrap();
        assert_eq!(mint.supply, 1_000_000_000);
        assert_eq!(mint.decimals, 6);
        assert!(mint.is_initialized);
        assert!(mint.mint_authority.is_none());
    }
}

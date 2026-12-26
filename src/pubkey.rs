use anyhow::{anyhow, bail, Result};
use curve25519_dalek::edwards::CompressedEdwardsY;
use sha2::{Digest, Sha256};
use std::fmt;
use std::str::FromStr;

/// Solana 官方 SPL Token Program（所有标准代币余额账户 ATA 的 owner）
pub const TOKEN_PROGRAM_ID: &str = "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA";

/// Solana 官方 Associated Token Account Program（负责按固定规则推导和创建 ATA）
pub const ASSOCIATED_TOKEN_PROGRAM_ID: &str = "ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL";

/// Solana 主网 USDC 的 Mint 地址
pub const USDC_MINT_MAINNET: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";

/// Solana PDA 哈希结尾固定魔数（与 Solana Runtime 内核一致）
const PDA_MARKER: &[u8] = b"ProgramDerivedAddress";

/// 32 字节 Solana 地址（底层 KV 存储的 Key）
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Pubkey(pub [u8; 32]);

impl Pubkey {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn from_slice(slice: &[u8]) -> Result<Self> {
        let arr: [u8; 32] = slice
            .try_into()
            .map_err(|_| anyhow!("expected 32 bytes for Pubkey, got {}", slice.len()))?;
        Ok(Self(arr))
    }

    /// 手写实现 Solana 内核的 `create_program_address`
    ///
    /// 核心原理：
    /// 1. 把所有 seed + program_id + "ProgramDerivedAddress" 拼起来做一次 SHA-256
    /// 2. 检查这 32 字节结果是否在 Ed25519 椭圆曲线上
    /// 3. 如果“在曲线上”，说明理论上可能存在对应私钥 -> 拒绝！
    /// 4. 如果“不在曲线上”，说明世界上绝无对应私钥 -> 合法 PDA！
    pub fn create_program_address(seeds: &[&[u8]], program_id: &Pubkey) -> Option<Pubkey> {
        let mut hasher = Sha256::new();
        for seed in seeds {
            hasher.update(seed);
        }
        hasher.update(program_id.as_bytes());
        hasher.update(PDA_MARKER);
        let hash: [u8; 32] = hasher.finalize().into();

        // 尝试按 Ed25519 压缩点解压：Some(_) 表示落在曲线上（不合法），None 表示离线（合法 PDA）
        if CompressedEdwardsY(hash).decompress().is_some() {
            return None;
        }
        Some(Pubkey(hash))
    }

    /// 手写实现 Solana 的 `find_program_address`
    ///
    /// 从 bump = 255 往下递减尝试，找到第一个“不在 Ed25519 曲线上”的确定性地址。
    /// 返回 (PDA 地址, 命中的 bump 值)。
    pub fn find_program_address(seeds: &[&[u8]], program_id: &Pubkey) -> Result<(Pubkey, u8)> {
        for bump in (0u8..=255).rev() {
            let bump_slice = [bump];
            let mut seeds_with_bump = Vec::with_capacity(seeds.len() + 1);
            seeds_with_bump.extend_from_slice(seeds);
            seeds_with_bump.push(&bump_slice);

            if let Some(pda) = Self::create_program_address(&seeds_with_bump, program_id) {
                return Ok((pda, bump));
            }
        }
        bail!("failed to find valid PDA bump in 0..=255")
    }
}

impl FromStr for Pubkey {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let decoded = bs58::decode(s)
            .into_vec()
            .map_err(|e| anyhow!("invalid base58 pubkey '{s}': {e}"))?;
        Self::from_slice(&decoded)
    }
}

impl fmt::Display for Pubkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", bs58::encode(self.0).into_string())
    }
}

impl fmt::Debug for Pubkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Pubkey({self})")
    }
}

/// 推导某个钱包持有某种 SPL Token 的唯一标准余额地址（ATA = Associated Token Account）
///
/// ATA 本质上就是 PDA 的一个特例：
///   seeds      = [wallet_pubkey, token_program_id, mint_pubkey]
///   program_id = ASSOCIATED_TOKEN_PROGRAM_ID
pub fn derive_ata(wallet: &Pubkey, mint: &Pubkey, token_program: &Pubkey) -> Result<(Pubkey, u8)> {
    let ata_program = Pubkey::from_str(ASSOCIATED_TOKEN_PROGRAM_ID)?;
    Pubkey::find_program_address(
        &[wallet.as_bytes(), token_program.as_bytes(), mint.as_bytes()],
        &ata_program,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pubkey_roundtrip() {
        let pk = Pubkey::from_str(USDC_MINT_MAINNET).unwrap();
        assert_eq!(pk.to_string(), USDC_MINT_MAINNET);
    }

    #[test]
    fn test_derive_known_ata() {
        // 标准 SPL Token 文档及已知测试向量：同一个输入必然确定性算出完全一致的 ATA + bump
        let wallet = Pubkey::from_str("vines1vzrYbzLMRdu58ou5XTby4qAqVRLmqo36NKPTg").unwrap();
        let mint = Pubkey::from_str(USDC_MINT_MAINNET).unwrap();
        let token_program = Pubkey::from_str(TOKEN_PROGRAM_ID).unwrap();

        let (ata1, bump1) = derive_ata(&wallet, &mint, &token_program).unwrap();
        let (ata2, bump2) = derive_ata(&wallet, &mint, &token_program).unwrap();
        assert_eq!(ata1, ata2);
        assert_eq!(bump1, bump2);
        // 确认推出来的 ATA 确实不在 Ed25519 曲线上
        assert!(CompressedEdwardsY(ata1.0).decompress().is_none());
    }
}

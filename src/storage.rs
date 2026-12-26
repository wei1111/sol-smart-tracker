use crate::tx_parser::{format_signed_amount, ParsedTx};
use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// 本地 SQLite 持久化账本（WAL 模式 + 主键幂等去重，防止 WS 重连或网络重试导致重复下单）
pub struct TrackerStore {
    conn: Connection,
}

impl TrackerStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create db directory '{}'", parent.display())
                })?;
            }
        }
        let conn = Connection::open(path.as_ref())
            .with_context(|| format!("failed to open SQLite db '{}'", path.as_ref().display()))?;

        // 开启 WAL 模式：读写并发不互锁，适合后端异步落盘
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS swaps (
                signature    TEXT PRIMARY KEY,
                slot         INTEGER NOT NULL,
                trader       TEXT NOT NULL,
                protocols    TEXT NOT NULL,
                spent        TEXT NOT NULL,
                received     TEXT NOT NULL,
                fee_lamports INTEGER NOT NULL,
                jito_tip     INTEGER NOT NULL,
                created_at   INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS dry_run_orders (
                id            INTEGER PRIMARY KEY AUTOINCREMENT,
                trigger_sig   TEXT NOT NULL,
                input_mint    TEXT NOT NULL,
                output_mint   TEXT NOT NULL,
                in_amount     TEXT NOT NULL,
                out_amount    TEXT NOT NULL,
                route_labels  TEXT NOT NULL,
                sim_cu        INTEGER,
                sim_ok        INTEGER NOT NULL,
                sim_error     TEXT,
                created_at    INTEGER NOT NULL
            );
            ",
        )?;

        Ok(Self { conn })
    }

    /// 检查某笔交易签名是否已处理过（幂等防重第一步，在调昂贵的 getTransaction 之前拦截）
    pub fn has_signature(&self, signature: &str) -> Result<bool> {
        let mut stmt = self
            .conn
            .prepare("SELECT 1 FROM swaps WHERE signature = ?1 LIMIT 1")?;
        let exists = stmt.exists(params![signature])?;
        Ok(exists)
    }

    /// 幂等写入解析好的 Swap 记录：返回 true 表示首次插入，false 表示已存在（跳过重复）
    pub fn record_swap(&self, tx: &ParsedTx) -> Result<bool> {
        let Some(swap) = &tx.swap else {
            return Ok(false);
        };

        let spent = swap
            .spent
            .iter()
            .map(|d| format!("{} {}", format_signed_amount(d.delta_raw, d.decimals), d.symbol))
            .collect::<Vec<_>>()
            .join(", ");
        let received = swap
            .received
            .iter()
            .map(|d| format!("{} {}", format_signed_amount(d.delta_raw, d.decimals), d.symbol))
            .collect::<Vec<_>>()
            .join(", ");

        let changed = self.conn.execute(
            "INSERT OR IGNORE INTO swaps
                (signature, slot, trader, protocols, spent, received, fee_lamports, jito_tip, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                tx.signature,
                tx.slot as i64,
                swap.trader,
                swap.protocols.join(" -> "),
                spent,
                received,
                tx.fee_lamports as i64,
                if tx.jito_tip_detected { 1 } else { 0 },
                now_unix()
            ],
        )?;
        Ok(changed > 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_dry_run(
        &self,
        trigger_sig: &str,
        input_mint: &str,
        output_mint: &str,
        in_amount: &str,
        out_amount: &str,
        route_labels: &[String],
        sim_cu: Option<u64>,
        sim_ok: bool,
        sim_error: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO dry_run_orders
                (trigger_sig, input_mint, output_mint, in_amount, out_amount, route_labels, sim_cu, sim_ok, sim_error, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                trigger_sig,
                input_mint,
                output_mint,
                in_amount,
                out_amount,
                route_labels.join(" -> "),
                sim_cu.map(|c| c as i64),
                if sim_ok { 1 } else { 0 },
                sim_error,
                now_unix()
            ],
        )?;
        Ok(())
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tx_parser::{SwapSummary, TokenDelta, USDC_MINT, WSOL_MINT};

    #[test]
    fn test_idempotent_swap_insert() {
        let store = TrackerStore::open(":memory:").unwrap();
        let tx = ParsedTx {
            signature: "SigDedupTest111".into(),
            slot: 123,
            block_time: None,
            version: "1".into(),
            succeeded: true,
            fee_lamports: 5000,
            compute_units: Some(80_000),
            fee_payer: "TraderA".into(),
            static_keys_count: 10,
            alt_writable_count: 0,
            alt_readonly_count: 0,
            jito_tip_detected: true,
            native_sol_delta_lamports: -1_000_005_000,
            native_sol_delta_excl_fee: -1_000_000_000,
            token_deltas: vec![],
            call_tree: vec![],
            swap: Some(SwapSummary {
                trader: "TraderA".into(),
                protocols: vec!["Jupiter v6"],
                spent: vec![TokenDelta {
                    mint: WSOL_MINT.into(),
                    symbol: "SOL",
                    decimals: 9,
                    delta_raw: -1_000_000_000,
                }],
                received: vec![TokenDelta {
                    mint: USDC_MINT.into(),
                    symbol: "USDC",
                    decimals: 6,
                    delta_raw: 150_000_000,
                }],
            }),
        };

        assert!(!store.has_signature("SigDedupTest111").unwrap());
        assert!(store.record_swap(&tx).unwrap()); // 第一次写入成功
        assert!(store.has_signature("SigDedupTest111").unwrap());
        assert!(!store.record_swap(&tx).unwrap()); // 第二次幂等跳过
    }
}

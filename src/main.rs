mod jito;
mod jupiter;
mod notify;
mod pubkey;
mod risk;
mod rpc;
mod spl_token;
mod storage;
mod tx_parser;
mod ws_watcher;

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use jito::{JitoClient, DEFAULT_JITO_BLOCK_ENGINE_URL};
use jupiter::{JupiterClient, DEFAULT_JUPITER_API_URL};
use notify::TelegramNotifier;
use pubkey::{derive_ata, Pubkey, TOKEN_PROGRAM_ID, USDC_MINT_MAINNET};
use risk::{check_trade_limits, inspect_token_risk, RiskPolicy};
use rpc::SolanaRpcClient;
use spl_token::{format_token_amount, SplMint, SplTokenAccount};
use std::str::FromStr;
use std::time::Duration;
use storage::TrackerStore;
use tx_parser::{
    format_signed_amount, parse_transaction, short_addr, ParsedTx, JUPITER_V6_PROGRAM, WSOL_MINT,
};
use ws_watcher::{run_ws_watcher, WatchConfig, DEFAULT_WS_URL};

const DEFAULT_RPC_URL: &str = "https://api.mainnet-beta.solana.com";
const LAMPORTS_PER_SOL: u8 = 9;

#[derive(Parser)]
#[command(
    name = "sol-smart-tracker",
    about = "Solana off-chain Rust tracker (Phase 1: KV/PDA, Phase 2: Swap/CPI, Phase 3: Live WS & Jupiter Dry-Run)"
)]
struct Cli {
    /// Solana HTTP JSON-RPC URL
    #[arg(long, global = true, env = "SOLANA_RPC_URL", default_value = DEFAULT_RPC_URL)]
    rpc_url: String,

    /// Solana WebSocket URL (Phase 3 实时监听)
    #[arg(long, global = true, env = "SOLANA_WS_URL", default_value = DEFAULT_WS_URL)]
    ws_url: String,

    /// Jupiter Swap API Base URL
    #[arg(long, global = true, env = "JUPITER_API_URL", default_value = DEFAULT_JUPITER_API_URL)]
    jupiter_url: String,

    /// 可选 Jupiter API Key（切到 api.jup.ag 生产节点时使用）
    #[arg(long, global = true, env = "JUPITER_API_KEY")]
    jupiter_api_key: Option<String>,

    /// 本地 SQLite 持久化路径（幂等去重 + 账本落库）
    #[arg(long, global = true, env = "DB_PATH", default_value = "./data/tracker.db")]
    db_path: String,

    /// 可选 Telegram Bot Token（告警推送）
    #[arg(long, global = true, env = "TG_BOT_TOKEN")]
    tg_bot_token: Option<String>,

    /// 可选 Telegram Chat ID
    #[arg(long, global = true, env = "TG_CHAT_ID")]
    tg_chat_id: Option<String>,

    /// Jito Block Engine Bundle RPC URL
    #[arg(long, global = true, env = "JITO_BLOCK_ENGINE_URL", default_value = DEFAULT_JITO_BLOCK_ENGINE_URL)]
    jito_url: String,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Phase 1: 本地手算 PDA 推导 ATA 地址，并直连主网拉取 82B Mint / 165B ATA 原始字节反序列化
    InspectAta {
        /// 要查询的 Solana 钱包地址
        #[arg(long)]
        wallet: String,

        /// SPL Token 的 Mint 地址（默认主网 USDC）
        #[arg(long, default_value = USDC_MINT_MAINNET)]
        mint: String,
    },

    /// 风控体检: 检查任意代币 82B Mint 权限（增发/冻结/Token-2022 扩展）防范蜜罐与砸盘
    CheckToken {
        /// 要体检的代币 Mint 地址
        #[arg(long)]
        mint: String,
    },

    /// Jito 拍卖行情: 实时查询主网 Jito Tip Floor 各分位小费水位并挑选防写锁冲突的 Tip 收款账户
    JitoTip {
        /// 使用 95 分位激进出价（默认 75 分位）
        #[arg(long, default_value_t = false)]
        p95: bool,

        /// 单笔小费硬熔断上限（lamports，默认 5,000,000 = 0.005 SOL）
        #[arg(long, default_value_t = 5_000_000)]
        max_tip_lamports: u64,
    },

    /// Phase 2: 拉取单笔主网交易，拆解 ALT 账户表、CPI 调用树、CU/手续费与 Swap 余额变化
    ParseTx {
        /// Solana 交易签名（Base58）
        #[arg(long)]
        sig: String,
    },

    /// Phase 2: 拉取指定地址（默认 Jupiter v6 聚合器）最近几笔真实交易并自动解析 Swap
    RecentSwaps {
        /// 要查询的钱包地址或 DEX Program ID（默认 Jupiter v6 主网地址）
        #[arg(long, default_value = JUPITER_V6_PROGRAM)]
        address: String,

        /// 最多扫描最近多少笔成功交易
        #[arg(long, default_value_t = 3)]
        limit: usize,

        /// 是否打印每笔交易的完整 CPI 调用树
        #[arg(long, default_value_t = false)]
        verbose: bool,
    },

    /// Phase 3: 风控体检 -> Jito 小费评估 -> Jupiter 询价/签名 -> simulateTransaction 干跑（零成本）
    SimulateSwap {
        /// 卖出代币 Mint（默认 WSOL）
        #[arg(long, default_value = WSOL_MINT)]
        input_mint: String,

        /// 买入代币 Mint（默认主网 USDC）
        #[arg(long, default_value = USDC_MINT_MAINNET)]
        output_mint: String,

        /// 卖出金额（SOL 数量，默认 0.1 SOL；当 input_mint 非 WSOL 时按 --raw-amount 优先）
        #[arg(long, default_value_t = 0.1)]
        sol_amount: f64,

        /// 原始最小单位整数金额（若指定则覆盖 --sol-amount）
        #[arg(long)]
        raw_amount: Option<u64>,

        /// 最大允许滑点（bps，50 = 0.5%）
        #[arg(long, default_value_t = 50)]
        slippage_bps: u16,

        /// 放行带增发/冻结权限的代币（比如购买 USDC/USDT 稳定币时开启；土狗币建议保持 false）
        #[arg(long, default_value_t = false)]
        allow_authorities: bool,

        /// 可选：以某个主网有 SOL 余额的地址作为干跑主体（sigVerify=false，可测真实成功 CU 与完整执行日志）；
        /// 不填则生成本地临时零资产密钥，演练真实 Ed25519 本地签名 + sigVerify=true 验签。
        #[arg(long)]
        simulate_as: Option<String>,
    },

    /// Phase 3: WebSocket 实时监听目标钱包/DEX（自动心跳+重连+SQLite幂等+风控体检+Jito评估+模拟跟单）
    Watch {
        /// 要实时监听的钱包地址或 DEX Program ID（默认 Jupiter v6，方便立即看到实时流水）
        #[arg(long, default_value = JUPITER_V6_PROGRAM)]
        address: String,

        /// 捕获多少笔实时 Swap 后退出（0 = 7x24 持续运行）
        #[arg(long, default_value_t = 0)]
        max_events: usize,

        /// 若指定（如 0.05），捕获到买入信号时自动跑一遍风控体检 + Jupiter Dry-run 模拟下单
        #[arg(long)]
        dry_run_sol: Option<f64>,

        /// Dry-run 允许滑点（bps）
        #[arg(long, default_value_t = 100)]
        slippage_bps: u16,

        /// 放行带增发/冻结权限的代币（默认 false：拦截一切未丢弃权限的币）
        #[arg(long, default_value_t = false)]
        allow_authorities: bool,

        /// 可选：Dry-run 模拟主体地址
        #[arg(long)]
        simulate_as: Option<String>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let rpc = SolanaRpcClient::new(cli.rpc_url)?;
    let jupiter = JupiterClient::new(cli.jupiter_url, cli.jupiter_api_key)?;
    let jito = JitoClient::new(cli.jito_url)?;
    let notifier = TelegramNotifier::new(cli.tg_bot_token, cli.tg_chat_id);

    match cli.command {
        Commands::InspectAta { wallet, mint } => inspect_ata(&rpc, &wallet, &mint).await?,
        Commands::CheckToken { mint } => run_check_token(&rpc, &mint).await?,
        Commands::JitoTip {
            p95,
            max_tip_lamports,
        } => run_jito_tip(&jito, p95, max_tip_lamports).await?,
        Commands::ParseTx { sig } => parse_single_tx(&rpc, &sig).await?,
        Commands::RecentSwaps {
            address,
            limit,
            verbose,
        } => recent_swaps(&rpc, &address, limit, verbose).await?,
        Commands::SimulateSwap {
            input_mint,
            output_mint,
            sol_amount,
            raw_amount,
            slippage_bps,
            allow_authorities,
            simulate_as,
        } => {
            let amount_raw = raw_amount.unwrap_or((sol_amount * 1_000_000_000.0).round() as u64);
            let mut policy = RiskPolicy::default();
            if allow_authorities {
                policy.block_mint_authority = false;
                policy.block_freeze_authority = false;
            }
            run_simulate_swap(
                &rpc,
                &jupiter,
                &jito,
                &input_mint,
                &output_mint,
                amount_raw,
                slippage_bps,
                simulate_as.as_deref(),
                &policy,
            )
            .await?
        }
        Commands::Watch {
            address,
            max_events,
            dry_run_sol,
            slippage_bps,
            allow_authorities,
            simulate_as,
        } => {
            let store = TrackerStore::open(&cli.db_path)?;
            let dry_run_sol_lamports =
                dry_run_sol.map(|s| (s * 1_000_000_000.0).round() as u64);
            let mut policy = RiskPolicy::default();
            if allow_authorities {
                policy.block_mint_authority = false;
                policy.block_freeze_authority = false;
            }
            let cfg = WatchConfig {
                ws_url: cli.ws_url,
                target_address: address,
                max_events,
                dry_run_sol_lamports,
                slippage_bps,
                simulate_as_pubkey: simulate_as,
                risk_policy: policy,
            };
            run_ws_watcher(cfg, &rpc, &jupiter, &jito, &store, &notifier).await?;
        }
    }

    Ok(())
}

async fn run_check_token(rpc: &SolanaRpcClient, mint: &str) -> Result<()> {
    let policy = RiskPolicy::default();
    let report = inspect_token_risk(rpc, mint, &policy).await?;

    println!("=== 代币链上安全体检 (82B Mint Account) ===");
    println!("Mint Address   : {}", report.mint);
    println!(
        "Token Program  : {} ({})",
        report.token_program,
        if report.is_token_2022 { "Token-2022" } else { "SPL Token" }
    );
    println!("Decimals       : {}", report.decimals);
    println!("Total Supply   : {}", report.total_supply_ui);
    println!(
        "Mint Authority : {}",
        report
            .mint_authority
            .as_deref()
            .unwrap_or("None (已永久丢弃，不可增发)")
    );
    println!(
        "Freeze Auth    : {}",
        report
            .freeze_authority
            .as_deref()
            .unwrap_or("None (已永久丢弃，无法拉黑冻结)")
    );
    println!(
        "Extensions     : {}",
        if report.has_extensions { "YES (需核查扩展项)" } else { "NO" }
    );
    println!(
        "Result         : {}",
        if report.passed {
            "PASS (通过默认土狗风控)"
        } else {
            "BLOCKED (触发风控拦截)"
        }
    );
    for reason in &report.block_reasons {
        println!("  [拦截原因] {reason}");
    }
    for warn in &report.warnings {
        println!("  [提示]     {warn}");
    }
    Ok(())
}

async fn run_jito_tip(jito: &JitoClient, use_p95: bool, max_tip_lamports: u64) -> Result<()> {
    let floor = jito.fetch_tip_floor().await?;
    let rec = JitoClient::recommend_tip(&floor, use_p95, max_tip_lamports);

    println!("=== Jito 主网实时 Tip Floor 拍卖水位 ===");
    println!("Sample Time     : {}", floor.time);
    println!("p25 (低峰)      : {:.9} SOL", floor.landed_tips_25th_percentile);
    println!("p50 (中位数)    : {:.9} SOL", floor.landed_tips_50th_percentile);
    println!(
        "p75 (常规推荐)  : {:.9} SOL ({} lamports)",
        floor.landed_tips_75th_percentile, rec.raw_p75_lamports
    );
    println!(
        "p95 (拥堵抢跑)  : {:.9} SOL ({} lamports)",
        floor.landed_tips_95th_percentile, rec.raw_p95_lamports
    );
    println!("p99 (极度抢锁)  : {:.9} SOL", floor.landed_tips_99th_percentile);
    println!();
    println!("--- 本次发包建议（已过熔断保护） ---");
    println!(
        "策略分位        : {}",
        if use_p95 { "p95" } else { "p75" }
    );
    println!("风控熔断上限    : {} lamports", max_tip_lamports);
    println!("最终建议小费    : {} lamports", rec.clamped_tip_lamports);
    println!("随机 Tip 账户   : {} (8 选 1 避免写锁热点)", rec.tip_account);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_simulate_swap(
    rpc: &SolanaRpcClient,
    jupiter: &JupiterClient,
    jito: &JitoClient,
    input_mint: &str,
    output_mint: &str,
    amount_raw: u64,
    slippage_bps: u16,
    simulate_as: Option<&str>,
    policy: &RiskPolicy,
) -> Result<()> {
    println!("=== Phase 3: 风控体检 + Jito 评估 + Jupiter 主网模拟执行 (Dry-Run) ===");
    println!("Input Mint  : {input_mint} (raw = {amount_raw})");
    println!("Output Mint : {output_mint}");
    println!("Slippage    : {} bps ({:.2}%)", slippage_bps, slippage_bps as f64 / 100.0);
    println!();

    // 1. 下单前风控体检（Mint 权限 + 金额/滑点/小费硬熔断）
    if output_mint != WSOL_MINT {
        let risk = inspect_token_risk(rpc, output_mint, policy).await?;
        println!(
            "[0. Mint 权限风控体检] {}",
            if risk.passed { "PASS" } else { "BLOCKED" }
        );
        for w in &risk.warnings {
            println!("  [警告] {w}");
        }
        if !risk.passed {
            for r in &risk.block_reasons {
                println!("  [拦截] {r}");
            }
            bail!("已由风控网关拦截下单（若明确买入合规稳定币如 USDC，请显式加 --allow-authorities）");
        }
    }

    let tip_rec = match jito.fetch_tip_floor().await {
        Ok(floor) => {
            let rec = JitoClient::recommend_tip(&floor, false, policy.max_jito_tip_lamports);
            println!(
                "[0.5 Jito 实时小费] p75={} lamports -> 熔断后={} lamports | Tip 账户={}",
                rec.raw_p75_lamports,
                rec.clamped_tip_lamports,
                short_addr(rec.tip_account)
            );
            rec.clamped_tip_lamports
        }
        Err(e) => {
            println!("[0.5 Jito 实时小费查询跳过] {e}");
            10_000
        }
    };

    if input_mint == WSOL_MINT {
        check_trade_limits(amount_raw, slippage_bps, tip_rec, policy)?;
    }
    println!();

    println!(
        "Sim Mode    : {}",
        match simulate_as {
            Some(pk) => format!("以真实有余额地址 {pk} 干跑 (sigVerify=false，测真实 CU)"),
            None => "本地临时零资产密钥真实 Ed25519 签名 + sigVerify=true 验签".into(),
        }
    );
    println!();

    let report = jupiter
        .dry_run_swap(
            rpc,
            input_mint,
            output_mint,
            amount_raw,
            slippage_bps,
            simulate_as,
        )
        .await?;

    println!("[1. Jupiter 最优路由报价]");
    println!("  In Amount (raw)      : {}", report.quote.in_amount);
    println!("  Out Amount (raw)     : {}", report.quote.out_amount);
    println!(
        "  Min Out (滑点保底)   : {}",
        report.quote.other_amount_threshold
    );
    println!("  Price Impact Pct     : {}%", report.quote.price_impact_pct);
    println!("  DEX Route Hops       : {}", report.route_labels.join(" -> "));
    println!(
        "  Wire Tx Size         : {} bytes (上限 1232B 单包 MTU)",
        report.tx_size_bytes
    );
    println!(
        "  Local Ed25519 Signed : {}",
        if report.signed_locally { "YES" } else { "NO (sigVerify=false 干跑)" }
    );
    println!();

    println!(
        "[2. Solana 主网 simulateTransaction 结果 (Slot {})]",
        report.simulation.slot
    );
    println!(
        "  Status               : {}",
        match &report.simulation.err {
            None => "SUCCESS (主网模拟完全通过！)".to_string(),
            Some(e) => format!("SIMULATION_ERR: {e}"),
        }
    );
    println!(
        "  Compute Units Used   : {}",
        report
            .simulation
            .units_consumed
            .map(|c| c.to_string())
            .unwrap_or_else(|| "-".into())
    );
    println!("  Program Logs (前 12 行):");
    for line in report.simulation.logs.iter().take(12) {
        println!("    {line}");
    }

    Ok(())
}

async fn inspect_ata(rpc: &SolanaRpcClient, wallet_str: &str, mint_str: &str) -> Result<()> {
    let wallet = Pubkey::from_str(wallet_str)?;
    let mint = Pubkey::from_str(mint_str)?;
    let token_program = Pubkey::from_str(TOKEN_PROGRAM_ID)?;

    // 1. 纯本地数学计算 ATA（PDA 的特例），不发任何网络请求！
    let (ata, bump) = derive_ata(&wallet, &mint, &token_program)?;

    println!("=== 1. 本地 PDA 推导结果 (零网络请求) ===");
    println!("Wallet (用户钱包)  : {wallet}");
    println!("Mint   (代币定义)  : {mint}");
    println!("ATA    (推导结果)  : {ata}  (bump = {bump})");
    println!();

    // 2. 并行拉取 3 行链上 KV Account：钱包本身、Mint 定义行、ATA 余额行
    let wallet_b58 = wallet.to_string();
    let mint_b58 = mint.to_string();
    let ata_b58 = ata.to_string();
    let (wallet_res, mint_res, ata_res) = tokio::try_join!(
        rpc.get_account_info(&wallet_b58),
        rpc.get_account_info(&mint_b58),
        rpc.get_account_info(&ata_b58),
    )?;

    let (slot, wallet_acc) = wallet_res;
    println!("=== 2. 钱包 Account (Slot {slot}) ===");
    match wallet_acc {
        Some(acc) => {
            println!("  owner      : {} (原生钱包默认归 System Program 管)", acc.owner);
            println!("  executable : {}", acc.executable);
            println!("  data_len   : {} bytes", acc.data.len());
            println!(
                "  lamports   : {} ({} SOL)",
                acc.lamports,
                format_token_amount(acc.lamports, LAMPORTS_PER_SOL)
            );
        }
        None => println!("  [未在链上找到该钱包账户]"),
    }
    println!();

    let (_, mint_acc) = mint_res;
    let decimals = match mint_acc {
        Some(acc) => {
            let parsed_mint = SplMint::unpack(&acc.data)?;
            println!("=== 3. Mint Account (代币元信息, {} bytes) ===", acc.data.len());
            println!("  owner          : {}", acc.owner);
            println!("  decimals       : {}", parsed_mint.decimals);
            println!(
                "  total_supply   : {}",
                format_token_amount(parsed_mint.supply, parsed_mint.decimals)
            );
            println!(
                "  mint_authority : {}",
                parsed_mint
                    .mint_authority
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "None (不可增发)".to_string())
            );
            println!(
                "  freeze_auth    : {}",
                parsed_mint
                    .freeze_authority
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "None".to_string())
            );
            parsed_mint.decimals
        }
        None => {
            println!("=== 3. Mint Account 不存在 ===");
            0
        }
    };
    println!();

    let (_, ata_acc) = ata_res;
    println!("=== 4. ATA Account (本地算出的 PDA 查链上 AccountsDB) ===");
    match ata_acc {
        Some(acc) => {
            let parsed = SplTokenAccount::unpack(&acc.data)?;
            println!("  [底层 KV 外壳]");
            println!("    owner      : {} (归 SPL Token Program 管)", acc.owner);
            println!("    executable : {}", acc.executable);
            println!("    data_len   : {} bytes (标准 SPL Token Account = 165B)", acc.data.len());
            println!(
                "    rent_lock  : {} lamports ({} SOL 存储押金)",
                acc.lamports,
                format_token_amount(acc.lamports, LAMPORTS_PER_SOL)
            );
            println!("  [手动按字节偏移反序列化 165B data]");
            println!("    [0..32]   mint   : {}", parsed.mint);
            println!("    [32..64]  owner  : {} (实际花钱权限人)", parsed.owner);
            println!(
                "    [64..72]  amount : {} (raw = {})",
                format_token_amount(parsed.amount, decimals),
                parsed.amount
            );
            println!("    [108]     state  : {:?}", parsed.state);
        }
        None => {
            println!("  该钱包目前没有初始化过此代币的 ATA（余额为 0，未占用链上 165B 空间）");
        }
    }

    Ok(())
}

async fn parse_single_tx(rpc: &SolanaRpcClient, sig: &str) -> Result<()> {
    let raw = match rpc.get_transaction(sig).await? {
        Some(tx) => tx,
        None => bail!("未找到交易 {sig}（可能未确认或节点历史窗口已过期）"),
    };
    let parsed = parse_transaction(&raw)?;
    print_parsed_tx(&parsed, true);
    Ok(())
}

async fn recent_swaps(
    rpc: &SolanaRpcClient,
    address: &str,
    limit: usize,
    verbose: bool,
) -> Result<()> {
    let fetch_n = (limit * 3).min(20);
    let sigs = rpc.get_signatures_for_address(address, fetch_n).await?;

    let ok_sigs: Vec<_> = sigs
        .into_iter()
        .filter(|s| s.err.is_none())
        .take(limit)
        .collect();

    println!(
        "=== 扫描地址 {} 最近 {} 笔成功交易 ===",
        address,
        ok_sigs.len()
    );
    println!();

    for (i, sig_info) in ok_sigs.iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        match rpc.get_transaction(&sig_info.signature).await {
            Ok(Some(raw)) => {
                let parsed = parse_transaction(&raw)?;
                print_parsed_tx(&parsed, verbose);
                println!("------------------------------------------------------------");
            }
            Ok(None) => println!("[跳过] 未拉到交易详情: {}", sig_info.signature),
            Err(e) => println!("[RPC 跳过] {}: {e}", short_addr(&sig_info.signature)),
        }
    }

    Ok(())
}

fn print_parsed_tx(tx: &ParsedTx, show_call_tree: bool) {
    println!("Signature : {}", tx.signature);
    println!("Solscan   : https://solscan.io/tx/{}", tx.signature);
    println!(
        "Slot      : {} | Version: {} | Status: {} | BlockTime: {}",
        tx.slot,
        tx.version,
        if tx.succeeded { "SUCCESS" } else { "FAILED" },
        tx.block_time
            .map(|t| t.to_string())
            .unwrap_or_else(|| "-".into())
    );
    println!(
        "Fee / CU  : {} lamports ({} SOL) | CU: {} | Jito Tip: {}",
        tx.fee_lamports,
        format_token_amount(tx.fee_lamports, LAMPORTS_PER_SOL),
        tx.compute_units
            .map(|c| c.to_string())
            .unwrap_or_else(|| "-".into()),
        if tx.jito_tip_detected { "YES" } else { "NO" }
    );
    println!(
        "Accounts  : static={} + ALT(writable={}, readonly={}) = {} total",
        tx.static_keys_count,
        tx.alt_writable_count,
        tx.alt_readonly_count,
        tx.static_keys_count + tx.alt_writable_count + tx.alt_readonly_count
    );
    println!("Fee Payer : {}", tx.fee_payer);

    if show_call_tree {
        println!("\n[指令与 CPI 调用树]");
        for node in &tx.call_tree {
            println!(
                "  #{} {} ({})",
                node.index,
                node.program_name,
                short_addr(&node.program_id)
            );
            for cpi in &node.cpi_calls {
                let indent = "  ".repeat(cpi.stack_height as usize);
                println!(
                    "{indent}↳ [CPI L{}] {} ({})",
                    cpi.stack_height,
                    cpi.program_name,
                    short_addr(&cpi.program_id)
                );
            }
        }
    }

    println!("\n[Fee Payer 余额净变化]");
    println!(
        "  Native SOL : {} SOL (扣手续费前净变动: {} SOL)",
        format_signed_amount(tx.native_sol_delta_lamports, LAMPORTS_PER_SOL),
        format_signed_amount(tx.native_sol_delta_excl_fee, LAMPORTS_PER_SOL)
    );
    for td in &tx.token_deltas {
        println!(
            "  SPL Token  : {} {} (mint: {})",
            format_signed_amount(td.delta_raw, td.decimals),
            td.symbol,
            td.mint
        );
    }

    if let Some(swap) = &tx.swap {
        let spent_str: Vec<String> = swap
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
            .collect();
        let recv_str: Vec<String> = swap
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
            .collect();

        println!("\n[Swap 账单还原]");
        println!("  Trader    : {}", swap.trader);
        println!("  Protocols : {}", swap.protocols.join(" -> "));
        println!("  Spent     : {}", spent_str.join(", "));
        println!("  Received  : {}", recv_str.join(", "));
    } else {
        println!("\n[Swap 账单还原] 非标准单钱包 DEX Swap（可能是纯转账/套利池内路由/多签合约调用）");
    }
}

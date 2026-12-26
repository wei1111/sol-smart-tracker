# CHANGELOG

本文件记录 `sol-smart-tracker` 每次迭代改动的关键信息，作为仓库级"迭代账本"。

> **维护规则：** 每次功能迭代、缺陷修复、风控策略调整或配置变更合入 `main` 分支时，必须在本文件「版本记录」顶部追加一条记录，与代码提交保持同步。

---

## 记录格式

每条记录由以下字段组成：

| 字段 | 说明 |
| --- | --- |
| **日期** | 合入 `main` 分支的日期（`YYYY-MM-DD`） |
| **变更主题** | 一句话概括本次版本/迭代主题 |
| **关联文档 / Issue** | 关联的 `README` / 设计说明 / GitHub Issue 链接（无则填 `N/A`） |
| **提交 / PR** | GitHub Commit / PR 链接（无则注明提交说明） |
| **改动描述** | 为什么做、业务/技术背景与关键设计决策 |
| **改动简要** | 技术侧要点（新增或修改的模块、CLI 子命令、数据结构、算法与依赖） |
| **配置变更** | `.env.example` / `Cargo.toml` / `Dockerfile` / `docker-compose.yml` 等配套变更（可选） |
| **影响面** | 对对外 CLI 命令、运行时行为、持久化 Schema 或外部接口的影响范围（可选） |
| **负责人** | 维护者（GitHub Handle） |

---

## 版本记录

### [2026-12-26] v0.1.0 初始化 sol-smart-tracker（Phase 1–3 全链路）

- **关联文档 / Issue：** [README.md](./README.md)
- **提交 / PR：** 初始提交（`main` 分支，`v0.1.0` 基线）
- **改动描述：** 构建零重型 Solana SDK 依赖的链下 Rust 监控与模拟交易工具，打通从底层账号模型到实时监听与模拟下单的完整闭环。核心设计决策：① 用 `sha2` + `curve25519-dalek` / `ed25519-dalek` + 原生 JSON-RPC/WebSocket 替代重型 `solana-sdk`，保持二进制轻量和快速编译；② 监听链路采用内存有界去重 + SQLite WAL 主键幂等双层防重，避免 WS 断线重连导致的重复跟单；③ 下单前强制经过 82B Mint 权限体检与金额/滑点/Jito Tip 硬熔断，并通过 `simulateTransaction` 零成本干跑验证路由与 CU 消耗。
- **改动简要：**
  - **Phase 1（底层 KV 与 PDA/ATA）**：新增 `src/pubkey.rs`（手写 `create_program_address` / `find_program_address` 离曲线校验与 `derive_ata`）、`src/spl_token.rs`（手动小端序反序列化 82B `SplMint` 与 165B `SplTokenAccount`）、`src/rpc.rs`（基于 `reqwest` + `rustls-tls` 的轻量 JSON-RPC 客户端）。
  - **Phase 2（DEX 交易与 CPI 解析）**：新增 `src/tx_parser.rs`，兼容交易版本 `v0/v1`，解析 ALT 扩展账户表（`loadedAddresses`）、`innerInstructions` 多层 CPI 调用树、主流 DEX/Token 标识、Jito Tip 检测及基于 `pre/postTokenBalances` 的 Swap 净额账单还原。
  - **Phase 3（实时监听、风控、模拟执行与部署）**：新增 `src/ws_watcher.rs`（`logsSubscribe` + 20s 心跳 Ping + 1s–30s 指数退避重连 + 2048 容量内存去重）、`src/storage.rs`（SQLite WAL 模式 `swaps` 与 `dry_run_orders` 持久化账本）、`src/risk.rs`（Mint 增发/冻结权限拦截、Token-2022 扩展检测及单笔 0.5 SOL / 滑点 300 bps / Jito Tip 0.005 SOL 硬熔断）、`src/jito.rs`（实时 `tip_floor` 分位水位查询、p75/p95 熔断出价与 8 个官方 Tip 账户随机轮选）、`src/jupiter.rs`（Jupiter Swap v1 询价、交易构建、本地 Ed25519 签名与主网 Dry-run 模拟）、`src/notify.rs`（可选 Telegram Bot 告警推送）；`src/main.rs` 提供统一 CLI 入口。
  - **仓库与开源基础**：新增 `README.md`、`CHANGELOG.md`、MIT `LICENSE`，补全 `.gitignore`（忽略 `/target`、`.env`、`.idea/`、`*.db*`、`*.sqlite`、`.DS_Store`）。
- **配置变更：** 新增 `Cargo.toml`（`v0.1.0`，Rust 2021）与 `Cargo.lock`；新增 `.env.example`（`SOLANA_RPC_URL`、`SOLANA_WS_URL`、`JUPITER_API_URL`、`JUPITER_API_KEY`、`JITO_BLOCK_ENGINE_URL`、`WATCH_ADDRESS`、`DRY_RUN_SOL`、`SLIPPAGE_BPS`、`DB_PATH`、`TG_BOT_TOKEN`、`TG_CHAT_ID`）；新增多阶段构建 `Dockerfile`（`rust:1.90-slim` → `debian:bookworm-slim`）与 `docker-compose.yml`（默认挂载 `./data:/app/data` 并启动 `watch`）。
- **影响面：** 对外提供 7 个 CLI 子命令：`inspect-ata`、`check-token`、`jito-tip`、`parse-tx`、`recent-swaps`、`simulate-swap`、`watch`；首次运行 `watch` 会在 `DB_PATH` 自动初始化 SQLite WAL 数据库；仅执行只读查询与 `simulateTransaction` 干跑，默认不广播真实主网交易。
- **负责人：** 开发 @wei1111

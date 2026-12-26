# sol-smart-tracker

零重型 SDK 依赖的 Solana 链下 Rust 监控与模拟交易工具，涵盖 **PDA/ATA 底层 KV 推导 → 交易 ALT/CPI 与 Swap 解析 → WebSocket 实时监听（心跳 + 退避重连 + SQLite 幂等）→ Jupiter 询价/本地签名/主网 Dry-run 模拟下单 → Docker Compose 一键部署**。

## 术语速查

- **Account**：Solana 全网 KV 存储里的一行记录（Key = 32B 地址；Value = `lamports` + `data` + `owner` + `executable` + `rent_epoch`）。
- **PDA (Program Derived Address)**：由 `[seeds..., bump, program_id]` 做 SHA-256 且故意落点在 Ed25519 椭圆曲线**之外**的确定性地址（复合主键 + 无私钥，由对应 Program 控制）。
- **ATA (Associated Token Account)**：PDA 的特例，专门存某个钱包持有某种 SPL Token 的余额（固定 **165 字节**）。
- **Mint Account**：某种代币的元信息行（总发行量、小数位数 `decimals`、增发/冻结权限，固定 **82 字节**）。

## 完成进度

- [x] **Phase 1**：手写 PDA / ATA 推导 + 主网 RPC 拉取 82B Mint 与 165B ATA 原始字节反序列化
- [x] **Phase 2**：拉取真实主网 DEX 交易（兼容 tx v1），解析 ALT 扩展账户表、`innerInstructions` (CPI 调用树) 与 `pre/postTokenBalances` 还原 Swap 账单
- [x] **Phase 3**：WebSocket 实时监听（心跳 + 指数退避重连）+ SQLite WAL 幂等去重 + Mint 权限风控体检（增发/冻结/Token-2022 扩展）+ Jito Tip Floor 拍卖水位与 Bundle 发包客户端 + Jupiter 干跑 + Docker Compose 部署

## 快速运行

```bash
# Phase 1: 本地手算 PDA/ATA + 主网 165B 反序列化
cargo run -- inspect-ata --wallet 5tzFkiKscXHK5ZXCGbXZxdw7gTjjD1mBwuoFbhUvuAi9

# 风控体检: 检查任意代币 82B Mint 权限（示例：已丢弃权限的 BONK vs 保留权限的 USDC）
cargo run -- check-token --mint DezXAZ8z7PnrnRJjz3wXBoRgixCa6xjnB7YaB1pPB263
cargo run -- check-token --mint EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v

# Jito 实时小费拍卖水位 + 随机防写锁 Tip 收款地址
cargo run -- jito-tip

# Phase 2: 拉取 Jupiter v6 最近 3 笔主网交易，打印 4 层 CPI 调用树与 Swap 账单
cargo run -- recent-swaps --limit 3 --verbose
cargo run -- parse-tx --sig <TX_SIGNATURE>

# Phase 3a: 风控体检 + Jito 小费评估 + Jupiter 模拟下单（买合规稳定币 USDC 需显式加 --allow-authorities）
cargo run -- simulate-swap --sol-amount 0.05 --allow-authorities --simulate-as 64fcNUtAAockLpMJZ1DudHCMHJhLRBmgrmGvbrwmQzQw

# Phase 3b: WebSocket 实时监听主网 Swap + 自动风控过滤 + 模拟跟单（捕获 2 笔后退出；0 = 7x24 运行）
cargo run -- watch --max-events 2 --dry-run-sol 0.05 --simulate-as 64fcNUtAAockLpMJZ1DudHCMHJhLRBmgrmGvbrwmQzQw
```

## Docker 部署

```bash
cp .env.example .env
# 按需填入你的 Helius/QuickNode RPC/WS URL、WATCH_ADDRESS 与可选 TG 配置
docker compose up -d --build
docker compose logs -f
```

use anyhow::Result;
use reqwest::Client;
use serde_json::json;
use std::time::Duration;

/// 可选的 Telegram Bot 告警推送器（未配置环境变量时静默跳过，不影响主流程）
pub struct TelegramNotifier {
    http: Client,
    bot_token: Option<String>,
    chat_id: Option<String>,
}

impl TelegramNotifier {
    pub fn new(bot_token: Option<String>, chat_id: Option<String>) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            http,
            bot_token: bot_token.filter(|s| !s.trim().is_empty()),
            chat_id: chat_id.filter(|s| !s.trim().is_empty()),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.bot_token.is_some() && self.chat_id.is_some()
    }

    pub async fn send(&self, text: &str) -> Result<()> {
        let (Some(token), Some(chat_id)) = (&self.bot_token, &self.chat_id) else {
            return Ok(());
        };
        let url = format!("https://api.telegram.org/bot{token}/sendMessage");
        let resp = self
            .http
            .post(url)
            .json(&json!({
                "chat_id": chat_id,
                "text": text,
                "disable_web_page_preview": true
            }))
            .send()
            .await?;

        if !resp.status().is_success() {
            eprintln!("[TG 告警发送失败] HTTP {}", resp.status());
        }
        Ok(())
    }
}

use super::*;

pub(in crate::router) fn token(v: &str) -> bool {
    v.split_once(':').is_some_and(|(id, key)| {
        (5..=16).contains(&id.len())
            && id.bytes().all(|c| c.is_ascii_digit())
            && (30..=64).contains(&key.len())
            && key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    })
}
pub(in crate::router) fn chat(v: &str) -> bool {
    if let Some(name) = v.strip_prefix('@') {
        return (5..=64).contains(&name.len())
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_');
    }
    let n = v.strip_prefix('-').unwrap_or(v);
    (1..=20).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_digit())
}
pub(in crate::router) fn webhook(v: &str) -> bool {
    let Some(url) = v
        .strip_prefix("http://")
        .or_else(|| v.strip_prefix("https://"))
    else {
        return false;
    };
    let host = url.split('/').next().unwrap_or_default();
    v.len() <= 1024
        && !host.is_empty()
        && host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"[].:-".contains(&c))
        && !v
            .bytes()
            .any(|c| c.is_ascii_control() || matches!(c, b' ' | b'"' | b'\\'))
}
pub(super) struct Config {
    pub enabled: bool,
    pub token: String,
    pub chat: String,
    pub webhook: String,
    pub plain: bool,
    pub proxy: Option<String>,
    pub categories: Value,
    pub days: u64,
    pub resolvers: String,
}
impl Config {
    pub(super) fn load(router: &Router) -> Result<Self> {
        let s = router.settings()?;
        let proxy =
            (s.on("notify_via_proxy") && !s.s("notify_via_proxy_section").is_empty()).then(|| {
                format!(
                    "{}:{}",
                    env_or("SB_SERVICE_MIXED_INBOUND_ADDRESS", "127.0.0.1"),
                    number_env("SB_SERVICE_MIXED_INBOUND_PORT", 4534).saturating_sub(1)
                )
            });
        let categories = json!({"rollback":s.flag("notify_on_rollback",true),"node":s.flag("notify_on_node",true),
            "subscription":s.flag("notify_on_subscription",true)});
        Ok(Self {
            enabled: s.on("notify_enabled"),
            token: s.s("notify_telegram_token").trim().into(),
            chat: s.s("notify_telegram_chat_id").trim().into(),
            webhook: s.s("notify_webhook_url").trim().into(),
            plain: s["notify_webhook_format"] == "text",
            proxy,
            categories,
            days: decimal(&s.s("notify_subscription_expire_days"))
                .filter(|v| (1..=30).contains(v))
                .unwrap_or(3),
            resolvers: s.s("bootstrap_dns_server"),
        })
    }
    pub(super) fn channels(&self) -> Vec<&'static str> {
        let mut channels = Vec::new();
        if token(&self.token) && chat(&self.chat) {
            channels.push("telegram")
        }
        if webhook(&self.webhook) {
            channels.push("webhook")
        }
        channels
    }
    pub(super) fn active(&self) -> bool {
        self.enabled && (token(&self.token) && chat(&self.chat) || webhook(&self.webhook))
    }
    pub(super) fn wants(&self, category: &str) -> bool {
        self.active() && self.categories[category] == true
    }
}

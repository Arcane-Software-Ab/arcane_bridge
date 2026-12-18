//! In-memory hub state — Monitor publishes; Caster publishes feed focus.

use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Default)]
struct WatchlistState {
    symbols: Vec<String>,
    manual_focus_symbol: Option<String>,
    feed_focus_symbol: Option<String>,
    active_stocks: Vec<Value>,
    active_ticker: Option<String>,
    active_hero_mode_enabled: bool,
    publisher_user_id: Option<String>,
}

struct SharedFeed {
    publisher_id: Option<String>,
    data: Value,
}

#[derive(Default)]
struct VaultState {
    symbols: Vec<String>,
    publisher_user_id: Option<String>,
}

pub struct HubState {
    watchlist: WatchlistState,
    vault: VaultState,
    caster_account: Option<Value>,
    caster_journal: Option<Value>,
    guilds_feed: Option<Value>,
    monitor_token: Option<String>,
    news_subscriptions: Value,
    installed_template: String,
    monitor_views: Vec<Value>,
    monitor_active_pool: bool,
    glass_stories: Value,
    infobar_posts: Value,
    glass_market: Option<(f64, f64, f64)>,
    glass_resonance: Option<Value>,
    market_temp: Option<String>,
    market_session: Option<String>,
    shares: HashMap<String, SharedFeed>,
}

impl Default for HubState {
    fn default() -> Self {
        Self {
            watchlist: WatchlistState {
                active_hero_mode_enabled: true,
                ..Default::default()
            },
            vault: VaultState::default(),
            caster_account: None,
            caster_journal: None,
            guilds_feed: None,
            monitor_token: None,
            news_subscriptions: json!({}),
            installed_template: String::new(),
            monitor_views: Vec::new(),
            monitor_active_pool: false,
            glass_stories: json!([]),
            infobar_posts: json!([]),
            glass_market: None,
            glass_resonance: None,
            market_temp: None,
            market_session: None,
            shares: HashMap::new(),
        }
    }
}

fn is_invalid_symbol_placeholder(s: &str) -> bool {
    matches!(s, "NULL" | "UNDEFINED" | "NONE" | "NIL")
}

fn normalize_symbol(raw: Option<&Value>) -> Option<String> {
    let v = raw?;
    // JSON null must not become the string "NULL" (serde_json Null Display is "null").
    let t = match v {
        Value::Null => return None,
        Value::String(s) => s.trim().to_uppercase(),
        // Reject non-string ticker values (bool/array/object/number stringify junk).
        _ => return None,
    };
    if t.is_empty() || is_invalid_symbol_placeholder(&t) {
        None
    } else {
        Some(t)
    }
}

fn normalize_symbols(arr: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(items)) = arr else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw in items {
        if let Some(s) = normalize_symbol(Some(raw)) {
            if seen.insert(s.clone()) {
                out.push(s);
            }
        }
    }
    out
}

impl HubState {
    pub fn monitor_views(&self) -> Vec<Value> {
        self.monitor_views.clone()
    }

    pub fn monitor_active_pool(&self) -> bool {
        self.monitor_active_pool
    }

    pub fn set_monitor_active_pool(&mut self, claimed: bool) {
        self.monitor_active_pool = claimed;
    }

    pub fn set_monitor_views(&mut self, payload: &Value) {
        self.monitor_views = payload
            .get("views")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
    }
    pub fn watchlist_payload(&self) -> Value {
        let w = &self.watchlist;
        let symbols: Vec<String> = w
            .symbols
            .iter()
            .filter(|s| !is_invalid_symbol_placeholder(s))
            .cloned()
            .collect();
        let scrub_focus = |opt: &Option<String>| -> Option<String> {
            opt.as_ref().and_then(|s| {
                let t = s.trim().to_uppercase();
                if t.is_empty() || is_invalid_symbol_placeholder(&t) {
                    None
                } else {
                    Some(t)
                }
            })
        };
        let mut payload = json!({
            "symbols": symbols,
            "manualFocusSymbol": scrub_focus(&w.manual_focus_symbol),
            "activeStocks": w.active_stocks,
            "activeTicker": scrub_focus(&w.active_ticker),
            "activeHeroModeEnabled": w.active_hero_mode_enabled,
        });
        if let Some(sym) = scrub_focus(&w.feed_focus_symbol) {
            payload["feedFocusSymbol"] = json!(sym);
        }
        if let Some(uid) = &w.publisher_user_id {
            payload["publisherUserId"] = json!(uid);
        }
        payload
    }

    pub fn vault_payload(&self) -> Value {
        let v = &self.vault;
        let mut payload = json!({ "symbols": v.symbols });
        if let Some(uid) = &v.publisher_user_id {
            payload["publisherUserId"] = json!(uid);
        }
        payload
    }

    pub fn caster_account_payload(&self) -> Option<Value> {
        self.caster_account.clone()
    }

    pub fn merge_caster_account_publish(&mut self, payload: &Value) {
        if payload.is_object() {
            self.caster_account = Some(payload.clone());
        }
    }

    pub fn caster_journal_payload(&self) -> Option<Value> {
        self.caster_journal.clone()
    }

    pub fn merge_caster_journal_publish(&mut self, payload: &Value) {
        if payload.is_object() {
            self.caster_journal = Some(payload.clone());
        }
    }

    pub fn guilds_feed_payload(&self) -> Option<Value> {
        self.guilds_feed.clone()
    }

    pub fn merge_guilds_feed_publish(&mut self, payload: &Value) {
        if payload.is_object() {
            self.guilds_feed = Some(payload.clone());
        }
    }

    pub fn merge_watchlist_publish(&mut self, payload: &Value) {
        let Some(obj) = payload.as_object() else {
            return;
        };
        let w = &mut self.watchlist;
        if obj.contains_key("symbols") {
            w.symbols = normalize_symbols(obj.get("symbols"));
        }
        if obj.contains_key("manualFocusSymbol") {
            w.manual_focus_symbol = normalize_symbol(obj.get("manualFocusSymbol"));
        }
        if obj.contains_key("feedFocusSymbol") {
            w.feed_focus_symbol = normalize_symbol(obj.get("feedFocusSymbol"));
        }
        if let Some(Value::Array(stocks)) = obj.get("activeStocks") {
            w.active_stocks = stocks.clone();
        }
        if obj.contains_key("activeTicker") {
            w.active_ticker = normalize_symbol(obj.get("activeTicker"));
        }
        if obj.contains_key("activeHeroModeEnabled") {
            w.active_hero_mode_enabled = obj
                .get("activeHeroModeEnabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        }
        if let Some(uid) = obj.get("publisherUserId").and_then(|v| v.as_str()) {
            let trimmed = uid.trim();
            if !trimmed.is_empty() {
                w.publisher_user_id = Some(trimmed.to_string());
            }
        }
    }

    pub fn merge_vault_publish(&mut self, payload: &Value) {
        let Some(obj) = payload.as_object() else {
            return;
        };
        if obj.contains_key("symbols") {
            self.vault.symbols = normalize_symbols(obj.get("symbols"));
        }
        if let Some(uid) = obj.get("publisherUserId").and_then(|v| v.as_str()) {
            let trimmed = uid.trim();
            if !trimmed.is_empty() {
                self.vault.publisher_user_id = Some(trimmed.to_string());
            }
        }
    }

    pub fn set_glass_stories(&mut self, stories: Value) {
        if stories.is_array() {
            self.glass_stories = stories;
        }
    }

    pub fn glass_stories_payload(&self) -> Value {
        json!({ "stories": self.glass_stories })
    }

    pub fn set_infobar_posts(&mut self, posts: Value) {
        if posts.is_array() {
            self.infobar_posts = posts;
        }
    }

    pub fn infobar_payload(&self) -> Value {
        json!({ "posts": self.infobar_posts })
    }

    pub fn set_glass_market(&mut self, spy: f64, iwm: f64, relative: f64) {
        self.glass_market = Some((spy, iwm, relative));
    }

    pub fn glass_market_payload(&self) -> Value {
        match self.glass_market {
            Some((spy, iwm, relative)) => json!({ "spy": spy, "iwm": iwm, "relative": relative }),
            None => json!({ "spy": Value::Null, "iwm": Value::Null, "relative": Value::Null }),
        }
    }

    pub fn set_glass_resonance(&mut self, snapshot: Value) {
        self.glass_resonance = Some(snapshot);
    }

    pub fn glass_resonance_payload(&self) -> Value {
        self.glass_resonance.clone().unwrap_or(Value::Null)
    }

    pub fn set_market_temp(&mut self, temp: String) {
        self.market_temp = Some(temp);
    }

    pub fn market_temp_payload(&self) -> Value {
        json!({ "marketTemp": self.market_temp })
    }

    pub fn set_market_session(&mut self, label: String) {
        self.market_session = Some(label);
    }

    pub fn market_session_payload(&self) -> Value {
        json!({ "label": self.market_session })
    }

    pub fn publish_share(&mut self, channel: &str, publisher_id: Option<&str>, data: Value) {
        let publisher_id = publisher_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string);
        self.shares.insert(
            channel.to_string(),
            SharedFeed { publisher_id, data },
        );
    }

    pub fn share_payload(&self, channel: &str) -> Value {
        match self.shares.get(channel) {
            Some(feed) => json!({
                "channel": channel,
                "publisherId": feed.publisher_id,
                "data": feed.data,
            }),
            None => json!({
                "channel": channel,
                "publisherId": Value::Null,
                "data": Value::Null,
            }),
        }
    }

    pub fn set_feed_focus_symbol(&mut self, sym: Option<String>) {
        self.watchlist.feed_focus_symbol = sym;
    }

    pub fn set_monitor_token(&mut self, token: Option<String>) {
        self.monitor_token = token.filter(|t| !t.trim().is_empty());
    }

    pub fn monitor_token(&self) -> Option<&str> {
        self.monitor_token.as_deref()
    }

    pub fn set_news_subscriptions(&mut self, value: Option<Value>) {
        self.news_subscriptions = value.filter(|item| item.is_object()).unwrap_or_else(|| json!({}));
    }

    pub fn news_subscriptions(&self) -> Value {
        self.news_subscriptions.clone()
    }

    pub fn set_installed_template(&mut self, value: &str) {
        self.installed_template = value.trim().to_string();
    }

    pub fn installed_template(&self) -> String {
        self.installed_template.clone()
    }

    pub fn clear_monitor_publisher_state(&mut self) {
        self.watchlist = WatchlistState {
            active_hero_mode_enabled: true,
            ..Default::default()
        };
        self.vault = VaultState::default();
        self.caster_account = None;
        self.caster_journal = None;
        self.guilds_feed = None;
        self.monitor_token = None;
        self.monitor_views.clear();
        self.monitor_active_pool = false;
    }
}

#[cfg(test)]
mod tests {
    use super::HubState;

    #[test]
    fn shared_payloads_start_empty() {
        let state = HubState::default();
        assert_eq!(state.glass_stories_payload()["stories"].as_array().map(|rows| rows.len()), Some(0));
        assert_eq!(state.infobar_payload()["posts"].as_array().map(|rows| rows.len()), Some(0));
        assert!(state.glass_market_payload()["spy"].is_null());
        assert!(state.glass_resonance_payload().is_null());
        assert!(state.market_temp_payload()["marketTemp"].is_null());
        assert!(state.market_session_payload()["label"].is_null());
    }
}

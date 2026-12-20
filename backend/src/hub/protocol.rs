//! JSONL bridge protocol for Monitor, Guilds, and Caster clients.

use crate::bridge_admin::BridgeStatus;
use crate::hub::connections::{infer_role_from_client_id, ClientRole, ConnId, ConnectionRegistry};
use crate::hub::io::{encode_json_line, encode_line_with_payload};
use crate::hub::state::HubState;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub enum HubEvent {
    MonitorConnected,
    GuildsConnected,
    MonitorViewsChanged,
    MonitorZonesRequested,
    ViewUnzoned {
        app_id: String,
        view_id: String,
        cause: String,
    },
    MonitorTraderPoolUnzoned { pool: String },
    MonitorTraderPoolsPublished,
    MarketTempChanged { temp: String },
    MarketSessionChanged { label: String },
    GlassMarketChanged { spy: f64, iwm: f64, relative: f64 },
    GlassResonanceChanged { heat: f64, leader_heat: f64 },
    GlassStoriesChanged { stories: Vec<crate::menu_bar::GlassStory> },
    MonitorSessionChanged,
    OpenStore { category: String },
    StoreStateChanged,
    StoreCatalogChanged,
}

pub(crate) type ConnWriter = Arc<dyn Fn(ConnId, &[u8]) + Send + Sync>;

pub struct HubContext {
    pub host: String,
    pub port: u16,
    pub version: String,
    pub state: Arc<Mutex<HubState>>,
    pub registry: Arc<Mutex<ConnectionRegistry>>,
    pub pending_by_request_id: Arc<Mutex<HashMap<String, ConnId>>>,
    pub(crate) write_bytes: ConnWriter,
    pub(crate) notify_status: Arc<dyn Fn(BridgeStatus) + Send + Sync>,
    pub(crate) notify_event: Arc<dyn Fn(HubEvent) + Send + Sync>,
}

impl HubContext {
    fn enrich_admin_payload(&self, mut payload: Value) -> Value {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("version".to_string(), json!(self.version));
        }
        payload
    }

    fn write(&self, conn: ConnId, obj: &Value) {
        if let Some(bytes) = encode_json_line(obj) {
            (self.write_bytes)(conn, &bytes);
        }
    }

    pub(crate) fn send_to_monitor(
        &self,
        msg_type: &str,
        id: &str,
        payload: Value,
    ) -> Result<(), String> {
        let publisher = self
            .registry
            .lock()
            .ok()
            .and_then(|r| r.monitor_publisher())
            .ok_or_else(|| "Arcane Monitor is not connected".to_string())?;
        self.write(
            publisher,
            &json!({ "schema": 1, "type": msg_type, "id": id, "payload": payload }),
        );
        Ok(())
    }

    pub(crate) fn send_to_role(
        &self,
        role: ClientRole,
        msg_type: &str,
        id: &str,
        payload: Value,
    ) -> Result<(), String> {
        let connection = self
            .registry
            .lock()
            .ok()
            .and_then(|registry| registry.connection_for_role(role))
            .ok_or_else(|| format!("{role:?} is not connected"))?;
        self.write(
            connection,
            &json!({ "schema": 1, "type": msg_type, "id": id, "payload": payload }),
        );
        Ok(())
    }

    pub(crate) fn send_to_guilds(
        &self,
        msg_type: &str,
        id: &str,
        payload: Value,
    ) -> Result<(), String> {
        let connection = self
            .registry
            .lock()
            .ok()
            .and_then(|registry| registry.connection_for_role(ClientRole::Guilds))
            .ok_or_else(|| "Arcane Guilds is not connected".to_string())?;
        self.write(
            connection,
            &json!({ "schema": 1, "type": msg_type, "id": id, "payload": payload }),
        );
        Ok(())
    }

    fn write_raw_line(&self, conn: ConnId, line: &str) {
        let mut bytes = line.as_bytes().to_vec();
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        (self.write_bytes)(conn, &bytes);
    }

    fn error_line(id: Option<&str>, code: &str, message: &str) -> Value {
        json!({
            "schema": 1,
            "type": "error",
            "id": id,
            "payload": { "code": code, "message": message }
        })
    }

    fn fanout(&self, msg_type: &str, payload: Value, subscribers: &[ConnId]) {
        let Some(bytes) = encode_line_with_payload(msg_type, payload) else {
            return;
        };
        for id in subscribers {
            (self.write_bytes)(*id, &bytes);
        }
    }

    fn subscriber_ids<F>(&self, pick: F) -> Vec<ConnId>
    where
        F: FnOnce(&ConnectionRegistry) -> &std::collections::HashSet<ConnId>,
    {
        self.registry
            .lock()
            .map(|r| pick(&r).iter().copied().collect())
            .unwrap_or_default()
    }

    pub fn broadcast_watchlist(&self) {
        let subs = self.subscriber_ids(|r| r.watchlist_subscribers());
        if subs.is_empty() {
            return;
        }
        let payload = self
            .state
            .lock()
            .map(|s| s.watchlist_payload())
            .unwrap_or(json!({}));
        self.fanout("watchlist.update", payload, &subs);
    }

    pub fn broadcast_vault(&self) {
        let subs = self.subscriber_ids(|r| r.vault_subscribers());
        if subs.is_empty() {
            return;
        }
        let payload = self
            .state
            .lock()
            .map(|s| s.vault_payload())
            .unwrap_or(json!({}));
        self.fanout("vault.update", payload, &subs);
    }

    pub fn broadcast_glass_stories(&self) {
        let subs = self.subscriber_ids(|r| r.glass_stories_subscribers());
        if subs.is_empty() {
            return;
        }
        let payload = self
            .state
            .lock()
            .map(|s| s.glass_stories_payload())
            .unwrap_or(json!({ "stories": [] }));
        self.fanout("glass.stories.update", payload, &subs);
    }

    pub fn broadcast_infobar(&self) {
        let subs = self.subscriber_ids(|r| r.infobar_subscribers());
        if subs.is_empty() {
            return;
        }
        let payload = self
            .state
            .lock()
            .map(|s| s.infobar_payload())
            .unwrap_or(json!({ "posts": [] }));
        self.fanout("infobar.update", payload, &subs);
    }

    pub fn broadcast_glass_market(&self) {
        let subs = self.subscriber_ids(|r| r.glass_market_subscribers());
        if subs.is_empty() {
            return;
        }
        let payload = self
            .state
            .lock()
            .map(|s| s.glass_market_payload())
            .unwrap_or(json!({ "spy": null, "iwm": null, "relative": null }));
        self.fanout("glass.market.update", payload, &subs);
    }

    pub fn broadcast_glass_resonance(&self) {
        let subs = self.subscriber_ids(|r| r.glass_resonance_subscribers());
        if subs.is_empty() {
            return;
        }
        let payload = self
            .state
            .lock()
            .map(|s| s.glass_resonance_payload())
            .unwrap_or(Value::Null);
        self.fanout("glass.resonance.update", payload, &subs);
    }

    pub fn broadcast_market_temp(&self) {
        let subs = self.subscriber_ids(|r| r.market_temp_subscribers());
        if subs.is_empty() {
            return;
        }
        let payload = self
            .state
            .lock()
            .map(|s| s.market_temp_payload())
            .unwrap_or(json!({ "marketTemp": null }));
        self.fanout("marketTemp.update", payload, &subs);
    }

    pub fn broadcast_market_session(&self) {
        let subs = self.subscriber_ids(|r| r.market_session_subscribers());
        if subs.is_empty() {
            return;
        }
        let payload = self
            .state
            .lock()
            .map(|s| s.market_session_payload())
            .unwrap_or(json!({ "label": null }));
        self.fanout("marketSession.update", payload, &subs);
    }

    pub fn broadcast_share(&self, channel: &str) {
        let subs = self
            .registry
            .lock()
            .map(|reg| reg.share_subscriber_ids(channel))
            .unwrap_or_default();
        if subs.is_empty() {
            return;
        }
        let payload = self
            .state
            .lock()
            .map(|s| s.share_payload(channel))
            .unwrap_or(json!({
                "channel": channel,
                "publisherId": null,
                "data": null
            }));
        self.fanout("share.update", payload, &subs);
    }

    pub fn broadcast_caster_account(&self) {
        let subs = self.subscriber_ids(|r| r.caster_account_subscribers());
        if subs.is_empty() {
            return;
        }
        let Some(payload) = self
            .state
            .lock()
            .ok()
            .and_then(|s| s.caster_account_payload())
        else {
            return;
        };
        self.fanout("casterAccount.update", payload, &subs);
    }

    pub fn broadcast_caster_journal(&self) {
        let subs = self.subscriber_ids(|r| r.caster_journal_subscribers());
        if subs.is_empty() {
            return;
        }
        let Some(payload) = self
            .state
            .lock()
            .ok()
            .and_then(|s| s.caster_journal_payload())
        else {
            return;
        };
        self.fanout("casterJournal.update", payload, &subs);
    }

    pub fn broadcast_caster_ticket(&self, fill: &Value) {
        if !fill.is_object() {
            return;
        }
        let subs = self.subscriber_ids(|r| r.caster_ticket_subscribers());
        if subs.is_empty() {
            return;
        }
        self.fanout("casterTicket.notify", fill.clone(), &subs);
    }

    pub fn broadcast_caster_blowup(&self, event: &Value) {
        if !event.is_object() {
            return;
        }
        let subs = self.subscriber_ids(|r| r.caster_blowup_subscribers());
        if subs.is_empty() {
            return;
        }
        self.fanout("casterBlowup.notify", event.clone(), &subs);
    }

    pub fn broadcast_admin_status(&self) {
        let (admin_subs, status, payload) = match self.registry.lock() {
            Ok(reg) => {
                let admin_subs: Vec<ConnId> = reg.admin_subscribers().iter().copied().collect();
                let (status, raw) = reg.status_and_admin_payload(&self.host, self.port);
                let payload = self.enrich_admin_payload(raw);
                (admin_subs, status, payload)
            }
            Err(_) => return,
        };
        if let Some(bytes) = encode_line_with_payload("admin.update", payload) {
            for id in admin_subs {
                (self.write_bytes)(id, &bytes);
            }
        }
        (self.notify_status)(status);
    }

    pub fn on_monitor_publisher_disconnect(&self) {
        if let Ok(mut reg) = self.registry.lock() {
            reg.clear_monitor_publisher();
        }
        if let Ok(mut state) = self.state.lock() {
            state.clear_monitor_publisher_state();
        }
        (self.notify_event)(HubEvent::MonitorViewsChanged);
        self.broadcast_watchlist();
        self.broadcast_vault();
        self.broadcast_admin_status();
    }
}

fn msg_id(msg: &Value) -> Option<String> {
    let id = match msg.get("id")? {
        Value::String(value) => value.trim().to_string(),
        Value::Number(value) => value.to_string(),
        _ => return None,
    };
    if id.is_empty() { None } else { Some(id) }
}

fn notify_view_unzoned(ctx: &HubContext, app_id: &str, payload: &Value) {
    let Some(view_id) = payload
        .get("viewId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return;
    };
    (ctx.notify_event)(HubEvent::ViewUnzoned {
        app_id: app_id.to_string(),
        view_id: view_id.to_string(),
        cause: payload
            .get("cause")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string(),
    });
}

fn share_channel_name(payload: &Value) -> Option<String> {
    let name = payload.get("channel").and_then(Value::as_str)?.trim();
    let ok = (1..=64).contains(&name.len())
        && name.contains('.')
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains("..")
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '-');
    if ok { Some(name.to_string()) } else { None }
}

pub fn handle_message(ctx: &HubContext, conn: ConnId, msg: &Value) {
    let Some(obj) = msg.as_object() else {
        ctx.write(
            conn,
            &HubContext::error_line(None, "invalid_envelope", "Expected JSON object"),
        );
        return;
    };

    let schema = obj.get("schema").and_then(|v| v.as_i64());
    let msg_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let id = msg_id(msg);
    let id_ref = id.as_deref().filter(|s| !s.is_empty());
    let payload = obj.get("payload").cloned().unwrap_or(Value::Null);

    if schema != Some(1) {
        ctx.write(
            conn,
            &HubContext::error_line(id_ref, "unsupported_schema", "Only schema 1 is supported"),
        );
        return;
    }

    match msg_type {
        "hello" => {
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "hello.ack",
                    "id": id_ref,
                    "payload": {
                        "app": "arcane-bridge",
                        "protocol": 1,
                        "version": ctx.version
                    }
                }),
            );
        }
        "monitor.register" => {
            if let Ok(mut reg) = ctx.registry.lock() {
                reg.set_monitor_publisher(conn);
                reg.tag(
                    conn,
                    ClientRole::Monitor,
                    id_ref.unwrap_or("monitor-publisher"),
                );
            }
            ctx.broadcast_admin_status();
            (ctx.notify_event)(HubEvent::MonitorConnected);
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "monitor.register.ack",
                    "id": id_ref,
                    "payload": { "ok": true }
                }),
            );
        }
        "session.request" => {
            let token = ctx
                .state
                .lock()
                .ok()
                .and_then(|s| s.monitor_token().map(str::to_string));
            if let Some(token) = token {
                ctx.write(
                    conn,
                    &json!({
                        "schema": 1,
                        "type": "session.response",
                        "id": id_ref,
                        "payload": { "ok": true, "token": token }
                    }),
                );
            } else {
                ctx.write(
                    conn,
                    &json!({
                        "schema": 1,
                        "type": "session.response",
                        "id": id_ref,
                        "payload": { "ok": false, "reason": "not_logged_in" }
                    }),
                );
            }
        }
        "session.publish" => {
            if let Ok(mut state) = ctx.state.lock() {
                let token = payload
                    .get("token")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                state.set_monitor_token(token);
            }
            (ctx.notify_event)(HubEvent::MonitorSessionChanged);
        }
        "store.open" => {
            let category = payload
                .get("category")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string();
            (ctx.notify_event)(HubEvent::OpenStore { category });
        }
        "store.state" => {
            let mut changed = false;
            if let Ok(mut state) = ctx.state.lock() {
                if let Some(subscriptions) = payload.get("subscriptions").filter(|value| value.is_object()) {
                    if state.news_subscriptions() != *subscriptions {
                        state.set_news_subscriptions(Some(subscriptions.clone()));
                        changed = true;
                    }
                }
                if let Some(id) = payload.get("templateId").and_then(|value| value.as_str()) {
                    if state.installed_template() != id {
                        state.set_installed_template(id);
                        changed = true;
                    }
                }
            }
            if changed {
                (ctx.notify_event)(HubEvent::StoreStateChanged);
            }
        }
        "store.refresh" => {
            (ctx.notify_event)(HubEvent::StoreCatalogChanged);
        }
        "watchlist.publish" => {
            if let Ok(mut state) = ctx.state.lock() {
                state.merge_watchlist_publish(&payload);
            }
            ctx.broadcast_watchlist();
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "watchlist.publish.ack",
                    "id": id_ref,
                    "payload": { "ok": true }
                }),
            );
        }
        "vault.publish" => {
            if let Ok(mut state) = ctx.state.lock() {
                state.merge_vault_publish(&payload);
            }
            ctx.broadcast_vault();
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "vault.publish.ack",
                    "id": id_ref,
                    "payload": { "ok": true }
                }),
            );
        }
        "monitor.views.publish" => {
            if let Ok(mut state) = ctx.state.lock() {
                state.set_monitor_views(&payload);
            }
            (ctx.notify_event)(HubEvent::MonitorViewsChanged);
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "monitor.views.publish.ack",
                    "id": id_ref,
                    "payload": { "ok": true }
                }),
            );
        }
        "monitor.view.unzoned" => notify_view_unzoned(ctx, "monitor", &payload),
        "guilds.view.unzoned" => notify_view_unzoned(ctx, "guilds", &payload),
        "monitor.traderPool.unzoned" => {
            if let Some(pool) = payload
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| *id == "active")
            {
                if let Ok(mut state) = ctx.state.lock() {
                    state.set_monitor_active_pool(true);
                }
                (ctx.notify_event)(HubEvent::MonitorTraderPoolUnzoned {
                    pool: pool.to_string(),
                });
            }
        }
        "monitor.traderPools.publish" => {
            let active = payload.get("active").and_then(Value::as_bool).unwrap_or(false);
            if let Ok(mut state) = ctx.state.lock() {
                state.set_monitor_active_pool(active);
            }
            (ctx.notify_event)(HubEvent::MonitorTraderPoolsPublished);
        }
        "monitor.zones.request" => {
            (ctx.notify_event)(HubEvent::MonitorZonesRequested);
        }
        "feedFocus.publish" => {
            let sym = payload
                .get("symbol")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_uppercase());
            if let Ok(mut state) = ctx.state.lock() {
                state.set_feed_focus_symbol(sym.clone());
            }
            ctx.broadcast_watchlist();
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "feedFocus.ack",
                    "id": id_ref,
                    "payload": { "ok": true, "symbol": sym }
                }),
            );
        }
        "casterAccount.publish" => {
            if let Ok(mut state) = ctx.state.lock() {
                state.merge_caster_account_publish(&payload);
            }
            ctx.broadcast_caster_account();
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "casterAccount.ack",
                    "id": id_ref,
                    "payload": { "ok": true }
                }),
            );
        }
        "casterAccount.subscribe" => {
            if let Ok(mut reg) = ctx.registry.lock() {
                reg.caster_account_subscribers_mut().insert(conn);
            }
            if let Some(snapshot) = ctx
                .state
                .lock()
                .ok()
                .and_then(|s| s.caster_account_payload())
            {
                ctx.write(
                    conn,
                    &json!({
                        "schema": 1,
                        "type": "casterAccount.snapshot",
                        "id": id_ref,
                        "payload": snapshot
                    }),
                );
            }
        }
        "casterAccount.request" => {
            let payload = ctx
                .state
                .lock()
                .ok()
                .and_then(|s| s.caster_account_payload())
                .unwrap_or(json!({}));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "casterAccount.response",
                    "id": id_ref,
                    "payload": payload
                }),
            );
        }
        "casterJournal.publish" => {
            if let Ok(mut state) = ctx.state.lock() {
                state.merge_caster_journal_publish(&payload);
            }
            ctx.broadcast_caster_journal();
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "casterJournal.ack",
                    "id": id_ref,
                    "payload": { "ok": true }
                }),
            );
        }
        "casterJournal.subscribe" => {
            if let Ok(mut reg) = ctx.registry.lock() {
                reg.caster_journal_subscribers_mut().insert(conn);
            }
            if let Some(snapshot) = ctx
                .state
                .lock()
                .ok()
                .and_then(|s| s.caster_journal_payload())
            {
                ctx.write(
                    conn,
                    &json!({
                        "schema": 1,
                        "type": "casterJournal.snapshot",
                        "id": id_ref,
                        "payload": snapshot
                    }),
                );
            }
        }
        "casterJournal.request" => {
            let payload = ctx
                .state
                .lock()
                .ok()
                .and_then(|s| s.caster_journal_payload())
                .unwrap_or(json!({}));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "casterJournal.response",
                    "id": id_ref,
                    "payload": payload
                }),
            );
        }
        "casterTicket.notify" => {
            if payload.is_object() {
                ctx.broadcast_caster_ticket(&payload);
            }
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "casterTicket.ack",
                    "id": id_ref,
                    "payload": { "ok": true }
                }),
            );
        }
        "casterTicket.subscribe" => {
            if let Ok(mut reg) = ctx.registry.lock() {
                reg.caster_ticket_subscribers_mut().insert(conn);
            }
        }
        "casterBlowup.notify" => {
            if payload.is_object() {
                ctx.broadcast_caster_blowup(&payload);
            }
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "casterBlowup.ack",
                    "id": id_ref,
                    "payload": { "ok": true }
                }),
            );
        }
        "casterBlowup.subscribe" => {
            if let Ok(mut reg) = ctx.registry.lock() {
                reg.caster_blowup_subscribers_mut().insert(conn);
            }
        }
        "guildsFeed.publish" => {
            if let Ok(mut state) = ctx.state.lock() {
                state.merge_guilds_feed_publish(&payload);
            }
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "guildsFeed.ack",
                    "id": id_ref,
                    "payload": { "ok": true }
                }),
            );
        }
        "guildsFeed.request" => {
            let payload = ctx
                .state
                .lock()
                .ok()
                .and_then(|s| s.guilds_feed_payload())
                .unwrap_or(json!({}));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "guildsFeed.response",
                    "id": id_ref,
                    "payload": payload
                }),
            );
        }
        "watchlist.subscribe" => {
            let role = infer_role_from_client_id(id_ref);
            if let Ok(mut reg) = ctx.registry.lock() {
                reg.watchlist_subscribers_mut().insert(conn);
                reg.tag(conn, role, id_ref.unwrap_or("watchlist-subscriber"));
            }
            ctx.broadcast_admin_status();
            if role == ClientRole::Guilds {
                (ctx.notify_event)(HubEvent::GuildsConnected);
            }
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.watchlist_payload())
                .unwrap_or(json!({}));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "watchlist.snapshot",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "admin.subscribe" => {
            let snapshot = if let Ok(mut reg) = ctx.registry.lock() {
                reg.admin_subscribers_mut().insert(conn);
                reg.tag(
                    conn,
                    ClientRole::BridgeApp,
                    id_ref.unwrap_or("bridge-admin"),
                );
                reg.admin_payload(&ctx.host, ctx.port)
            } else {
                json!({})
            };
            let snapshot = ctx.enrich_admin_payload(snapshot);
            ctx.broadcast_admin_status();
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "admin.snapshot",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "admin.request" => {
            let snapshot = ctx
                .registry
                .lock()
                .map(|r| r.admin_payload(&ctx.host, ctx.port))
                .unwrap_or(json!({}));
            let snapshot = ctx.enrich_admin_payload(snapshot);
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "admin.response",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "watchlist.request" => {
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.watchlist_payload())
                .unwrap_or(json!({}));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "watchlist.response",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "vault.subscribe" => {
            if let Ok(mut reg) = ctx.registry.lock() {
                reg.vault_subscribers_mut().insert(conn);
            }
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.vault_payload())
                .unwrap_or(json!({}));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "vault.snapshot",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "vault.request" => {
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.vault_payload())
                .unwrap_or(json!({}));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "vault.response",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "glass.stories.publish" => {
            let stories = crate::menu_bar::stories_from_glass_payload(&payload);
            if !stories.is_empty() {
                if let Ok(value) = serde_json::to_value(&stories) {
                    if let Ok(mut state) = ctx.state.lock() {
                        state.set_glass_stories(value);
                    }
                }
                ctx.broadcast_glass_stories();
                (ctx.notify_event)(HubEvent::GlassStoriesChanged { stories });
            }
        }
        "glass.stories.subscribe" => {
            if let Ok(mut reg) = ctx.registry.lock() {
                reg.glass_stories_subscribers_mut().insert(conn);
            }
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.glass_stories_payload())
                .unwrap_or(json!({ "stories": [] }));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "glass.stories.snapshot",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "glass.stories.request" => {
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.glass_stories_payload())
                .unwrap_or(json!({ "stories": [] }));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "glass.stories.response",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "infobar.publish" => {
            let stories = crate::menu_bar::posts_from_infobar_payload(&payload);
            if !stories.is_empty() {
                if let Ok(value) = serde_json::to_value(&stories) {
                    if let Ok(mut state) = ctx.state.lock() {
                        state.set_infobar_posts(value);
                    }
                }
                ctx.broadcast_infobar();
                (ctx.notify_event)(HubEvent::GlassStoriesChanged { stories });
            }
        }
        "infobar.subscribe" => {
            if let Ok(mut reg) = ctx.registry.lock() {
                reg.infobar_subscribers_mut().insert(conn);
            }
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.infobar_payload())
                .unwrap_or(json!({ "posts": [] }));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "infobar.snapshot",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "infobar.request" => {
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.infobar_payload())
                .unwrap_or(json!({ "posts": [] }));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "infobar.response",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "glass.market.publish" => {
            let spy = payload.get("spy").and_then(Value::as_f64);
            let iwm = payload.get("iwm").and_then(Value::as_f64);
            let relative = payload
                .get("relative")
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite())
                .or_else(|| match (spy, iwm) {
                    (Some(spy), Some(iwm)) if spy.is_finite() && iwm.is_finite() => {
                        Some(((iwm - spy) * 100.0).round() / 100.0)
                    }
                    _ => None,
                });
            if let (Some(spy), Some(iwm), Some(relative)) = (spy, iwm, relative) {
                if spy.is_finite() && iwm.is_finite() && relative.is_finite() {
                    if let Ok(mut state) = ctx.state.lock() {
                        state.set_glass_market(spy, iwm, relative);
                    }
                    ctx.broadcast_glass_market();
                    (ctx.notify_event)(HubEvent::GlassMarketChanged { spy, iwm, relative });
                }
            }
        }
        "glass.market.subscribe" => {
            if let Ok(mut reg) = ctx.registry.lock() {
                reg.glass_market_subscribers_mut().insert(conn);
            }
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.glass_market_payload())
                .unwrap_or(json!({ "spy": null, "iwm": null, "relative": null }));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "glass.market.snapshot",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "glass.market.request" => {
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.glass_market_payload())
                .unwrap_or(json!({ "spy": null, "iwm": null, "relative": null }));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "glass.market.response",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "glass.resonance.publish" => {
            if payload.get("type").and_then(Value::as_str) == Some("market_resonance")
                || payload.get("heat").and_then(Value::as_f64).is_some()
            {
                if let Ok(mut state) = ctx.state.lock() {
                    state.set_glass_resonance(payload.clone());
                }
                ctx.broadcast_glass_resonance();
                if let Some((heat, leader_heat)) = crate::menu_bar::resonance_values(&payload) {
                    (ctx.notify_event)(HubEvent::GlassResonanceChanged { heat, leader_heat });
                }
            }
        }
        "glass.resonance.subscribe" => {
            if let Ok(mut reg) = ctx.registry.lock() {
                reg.glass_resonance_subscribers_mut().insert(conn);
            }
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.glass_resonance_payload())
                .unwrap_or(Value::Null);
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "glass.resonance.snapshot",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "glass.resonance.request" => {
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.glass_resonance_payload())
                .unwrap_or(Value::Null);
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "glass.resonance.response",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "marketTemp.publish" => {
            if let Some(temp) = crate::menu_bar::normalize_market_temp(
                payload
                    .get("marketTemp")
                    .or_else(|| payload.get("market_temp"))
                    .and_then(|value| value.as_str()),
            ) {
                if let Ok(mut state) = ctx.state.lock() {
                    state.set_market_temp(temp.to_string());
                }
                ctx.broadcast_market_temp();
                (ctx.notify_event)(HubEvent::MarketTempChanged {
                    temp: temp.to_string(),
                });
            }
        }
        "marketTemp.subscribe" => {
            if let Ok(mut reg) = ctx.registry.lock() {
                reg.market_temp_subscribers_mut().insert(conn);
            }
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.market_temp_payload())
                .unwrap_or(json!({ "marketTemp": null }));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "marketTemp.snapshot",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "marketTemp.request" => {
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.market_temp_payload())
                .unwrap_or(json!({ "marketTemp": null }));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "marketTemp.response",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "marketSession.publish" => {
            if let Some(label) = crate::menu_bar::normalize_session_label(
                payload.get("label").and_then(|value| value.as_str()),
            ) {
                if let Ok(mut state) = ctx.state.lock() {
                    state.set_market_session(label.to_string());
                }
                ctx.broadcast_market_session();
                (ctx.notify_event)(HubEvent::MarketSessionChanged {
                    label: label.to_string(),
                });
            }
        }
        "marketSession.subscribe" => {
            if let Ok(mut reg) = ctx.registry.lock() {
                reg.market_session_subscribers_mut().insert(conn);
            }
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.market_session_payload())
                .unwrap_or(json!({ "label": null }));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "marketSession.snapshot",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "marketSession.request" => {
            let snapshot = ctx
                .state
                .lock()
                .map(|s| s.market_session_payload())
                .unwrap_or(json!({ "label": null }));
            ctx.write(
                conn,
                &json!({
                    "schema": 1,
                    "type": "marketSession.response",
                    "id": id_ref,
                    "payload": snapshot
                }),
            );
        }
        "share.publish" => match share_channel_name(&payload) {
            Some(channel) => match payload.get("data").cloned() {
                Some(data) => {
                    if let Ok(mut state) = ctx.state.lock() {
                        state.publish_share(&channel, id_ref, data);
                    }
                    ctx.broadcast_share(&channel);
                }
                None => ctx.write(
                    conn,
                    &HubContext::error_line(id_ref, "invalid_payload", "share.publish needs data"),
                ),
            },
            None => ctx.write(
                conn,
                &HubContext::error_line(
                    id_ref,
                    "invalid_channel",
                    "channel must look like app.name and use letters, numbers, dots, and dashes",
                ),
            ),
        },
        "share.subscribe" => match share_channel_name(&payload) {
            Some(channel) => {
                if let Ok(mut reg) = ctx.registry.lock() {
                    reg.share_subscribe(&channel, conn);
                }
                let snapshot = ctx
                    .state
                    .lock()
                    .map(|s| s.share_payload(&channel))
                    .unwrap_or(json!({
                        "channel": channel,
                        "publisherId": null,
                        "data": null
                    }));
                ctx.write(
                    conn,
                    &json!({
                        "schema": 1,
                        "type": "share.snapshot",
                        "id": id_ref,
                        "payload": snapshot
                    }),
                );
            }
            None => ctx.write(
                conn,
                &HubContext::error_line(
                    id_ref,
                    "invalid_channel",
                    "channel must look like app.name and use letters, numbers, dots, and dashes",
                ),
            ),
        },
        "share.request" => match share_channel_name(&payload) {
            Some(channel) => {
                let snapshot = ctx
                    .state
                    .lock()
                    .map(|s| s.share_payload(&channel))
                    .unwrap_or(json!({
                        "channel": channel,
                        "publisherId": null,
                        "data": null
                    }));
                ctx.write(
                    conn,
                    &json!({
                        "schema": 1,
                        "type": "share.response",
                        "id": id_ref,
                        "payload": snapshot
                    }),
                );
            }
            None => ctx.write(
                conn,
                &HubContext::error_line(
                    id_ref,
                    "invalid_channel",
                    "channel must look like app.name and use letters, numbers, dots, and dashes",
                ),
            ),
        },
        _ => {
            ctx.write(
                conn,
                &HubContext::error_line(
                    id_ref,
                    "unknown_type",
                    &format!("Unknown type: {msg_type}"),
                ),
            );
        }
    }
}

const FORWARD_TO_MONITOR: &[&str] = &[
    "watchlist.add",
    "watchlist.remove",
    "activeHero.toggle",
    "activeHero.setEnabled",
    "manualFocus.set",
];

const MONITOR_PUBLISH_TYPES: &[&str] = &[
    "monitor.register",
    "session.publish",
    "watchlist.publish",
    "vault.publish",
    "monitor.views.publish",
    "monitor.view.unzoned",
    "monitor.traderPool.unzoned",
    "monitor.traderPools.publish",
    "monitor.zones.request",
    "marketTemp.publish",
    "marketSession.publish",
    "store.open",
    "store.state",
    "store.refresh",
    "glass.resonance.subscribe",
];

pub fn is_forward_to_monitor(msg_type: &str) -> bool {
    FORWARD_TO_MONITOR.contains(&msg_type)
}

pub fn is_monitor_publish_type(msg_type: &str) -> bool {
    MONITOR_PUBLISH_TYPES.contains(&msg_type)
}

pub fn handle_monitor_publisher_line(ctx: &HubContext, _publisher: ConnId, line: &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
        return;
    };

    let req_id = msg_id(&msg);
    if let Some(ref rid) = req_id {
        if let Ok(mut pending) = ctx.pending_by_request_id.lock() {
            if let Some(client) = pending.remove(rid) {
                ctx.write_raw_line(client, trimmed);
                if msg.get("type").and_then(|v| v.as_str()) == Some("watchlist.response") {
                    if let Some(payload) = msg.get("payload") {
                        if let Ok(mut state) = ctx.state.lock() {
                            state.merge_watchlist_publish(payload);
                        }
                        ctx.broadcast_watchlist();
                    }
                }
                return;
            }
        }
    }

    let msg_type = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if is_monitor_publish_type(msg_type) {
        handle_message(ctx, _publisher, &msg);
    }
}

pub fn handle_client_line(ctx: &HubContext, conn: ConnId, line: &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
        return;
    };

    let msg_type = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let id = msg_id(&msg);

    if is_forward_to_monitor(msg_type) {
        let publisher = ctx.registry.lock().ok().and_then(|r| r.monitor_publisher());
        let Some(publisher) = publisher else {
            ctx.write(
                conn,
                &HubContext::error_line(
                    id.as_deref(),
                    "monitor_unavailable",
                    "Arcane Monitor is not connected",
                ),
            );
            return;
        };
        if let Some(ref rid) = id {
            if let Ok(mut pending) = ctx.pending_by_request_id.lock() {
                pending.insert(rid.clone(), conn);
            }
        }
        ctx.write_raw_line(publisher, trimmed);
        return;
    }

    handle_message(ctx, conn, &msg);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    fn test_ctx(lines: Arc<StdMutex<Vec<(ConnId, String)>>>) -> HubContext {
        HubContext {
            host: "127.0.0.1".into(),
            port: 47991,
            version: "test".into(),
            state: Arc::new(Mutex::new(HubState::default())),
            registry: Arc::new(Mutex::new(ConnectionRegistry::new())),
            pending_by_request_id: Arc::new(Mutex::new(HashMap::new())),
            write_bytes: Arc::new(move |id, bytes| {
                lines
                    .lock()
                    .expect("lines")
                    .push((id, String::from_utf8_lossy(bytes).to_string()));
            }),
            notify_status: Arc::new(|_| {}),
            notify_event: Arc::new(|_| {}),
        }
    }

    fn send(ctx: &HubContext, conn: ConnId, line: &str) {
        let msg: Value = serde_json::from_str(line).expect("json");
        handle_message(ctx, conn, &msg);
    }

    #[test]
    fn shared_feeds_snapshot_after_publish() {
        let lines = Arc::new(StdMutex::new(Vec::new()));
        let ctx = test_ctx(lines.clone());

        send(
            &ctx,
            1,
            r#"{"schema":1,"type":"glass.stories.publish","id":"glass","payload":{"stories":[{"headline":"Fed holds"}]}}"#,
        );
        send(
            &ctx,
            1,
            r#"{"schema":1,"type":"infobar.publish","id":"guilds","payload":{"posts":[{"app":"guilds","text":"Desk note"}]}}"#,
        );
        send(
            &ctx,
            1,
            r#"{"schema":1,"type":"glass.market.publish","id":"glass","payload":{"spy":1.2,"iwm":0.4}}"#,
        );
        send(
            &ctx,
            1,
            r#"{"schema":1,"type":"glass.resonance.publish","id":"glass","payload":{"type":"market_resonance","heat":12.4,"universeSize":99}}"#,
        );
        send(
            &ctx,
            1,
            r#"{"schema":1,"type":"marketTemp.publish","id":"monitor","payload":{"marketTemp":"HOT"}}"#,
        );
        send(
            &ctx,
            1,
            r#"{"schema":1,"type":"marketSession.publish","id":"monitor","payload":{"label":"OPEN MARKET"}}"#,
        );

        send(&ctx, 2, r#"{"schema":1,"type":"glass.stories.subscribe","id":"my-app","payload":{}}"#);
        send(&ctx, 2, r#"{"schema":1,"type":"infobar.request","id":"my-app","payload":{}}"#);
        send(&ctx, 2, r#"{"schema":1,"type":"glass.market.subscribe","id":"my-app","payload":{}}"#);
        send(&ctx, 2, r#"{"schema":1,"type":"glass.resonance.subscribe","id":"my-app","payload":{}}"#);
        send(&ctx, 2, r#"{"schema":1,"type":"marketTemp.subscribe","id":"my-app","payload":{}}"#);
        send(&ctx, 2, r#"{"schema":1,"type":"marketSession.request","id":"my-app","payload":{}}"#);

        let written = lines.lock().expect("lines");
        let mine: Vec<&str> = written
            .iter()
            .filter(|(id, _)| *id == 2)
            .map(|(_, line)| line.as_str())
            .collect();
        let joined = mine.join("\n");
        assert!(joined.contains("glass.stories.snapshot"));
        assert!(joined.contains("Fed holds"));
        assert!(joined.contains("infobar.response"));
        assert!(joined.contains("Desk note"));
        assert!(joined.contains("glass.market.snapshot"));
        assert!(joined.contains("\"relative\":-0.8") || joined.contains("\"relative\": -0.8"));
        assert!(joined.contains("glass.resonance.snapshot"));
        assert!(joined.contains("\"heat\":12.4") || joined.contains("\"heat\": 12.4"));
        assert!(joined.contains("marketTemp.snapshot"));
        assert!(joined.contains("\"hot\""));
        assert!(joined.contains("marketSession.response"));
        assert!(joined.contains("OPEN MARKET"));
    }

    #[test]
    fn shared_feeds_are_empty_until_published() {
        let lines = Arc::new(StdMutex::new(Vec::new()));
        let ctx = test_ctx(lines.clone());
        send(&ctx, 2, r#"{"schema":1,"type":"glass.stories.subscribe","id":"my-app","payload":{}}"#);
        send(&ctx, 2, r#"{"schema":1,"type":"glass.market.request","id":"my-app","payload":{}}"#);
        let written = lines.lock().expect("lines");
        let joined = written
            .iter()
            .map(|(_, line)| line.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("\"stories\":[]"));
        assert!(joined.contains("\"spy\":null"));
    }

    #[test]
    fn share_channel_reaches_subscribers() {
        let lines = Arc::new(StdMutex::new(Vec::new()));
        let ctx = test_ctx(lines.clone());
        send(
            &ctx,
            2,
            r#"{"schema":1,"type":"share.subscribe","id":"reader","payload":{"channel":"glass.widgets"}}"#,
        );
        send(
            &ctx,
            1,
            r#"{"schema":1,"type":"share.publish","id":"glass-app","payload":{"channel":"glass.widgets","data":{"n":3}}}"#,
        );
        send(
            &ctx,
            3,
            r#"{"schema":1,"type":"share.request","id":"once","payload":{"channel":"glass.widgets"}}"#,
        );
        send(
            &ctx,
            4,
            r#"{"schema":1,"type":"share.publish","id":"glass-app","payload":{"channel":"not a channel","data":{}}}"#,
        );

        let written = lines.lock().expect("lines");
        let for_conn = |id: ConnId| -> String {
            written
                .iter()
                .filter(|(conn, _)| *conn == id)
                .map(|(_, line)| line.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let reader = for_conn(2);
        assert!(reader.contains("share.snapshot"));
        assert!(reader.contains("\"data\":null"));
        assert!(reader.contains("share.update"));
        assert!(reader.contains("glass-app"));
        assert!(reader.contains("\"n\":3"));
        let once = for_conn(3);
        assert!(once.contains("share.response"));
        assert!(once.contains("\"n\":3"));
        let bad = for_conn(4);
        assert!(bad.contains("invalid_channel"));
    }

    #[test]
    fn monitor_publisher_can_subscribe_to_glass_resonance() {
        let lines = Arc::new(StdMutex::new(Vec::new()));
        let ctx = test_ctx(lines.clone());
        handle_monitor_publisher_line(
            &ctx,
            1,
            r#"{"schema":1,"type":"monitor.register","id":"monitor-publisher","payload":{}}"#,
        );
        handle_message(
            &ctx,
            2,
            &serde_json::from_str(
                r#"{"schema":1,"type":"glass.resonance.publish","id":"glass","payload":{"type":"market_resonance","heat":12.4,"universeSize":99}}"#,
            )
            .expect("json"),
        );
        handle_monitor_publisher_line(
            &ctx,
            1,
            r#"{"schema":1,"type":"glass.resonance.subscribe","id":"monitor-resonance","payload":{}}"#,
        );
        let written = lines.lock().expect("lines");
        let joined = written
            .iter()
            .filter(|(id, _)| *id == 1)
            .map(|(_, line)| line.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("glass.resonance.snapshot"));
        assert!(joined.contains("\"heat\":12.4") || joined.contains("\"heat\": 12.4"));
    }

    #[test]
    fn manual_focus_set_forwards_to_monitor() {
        assert!(is_forward_to_monitor("manualFocus.set"));
        assert!(!is_forward_to_monitor("watchlist.publish"));
    }
}

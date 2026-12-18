# Arcane Bridge

System tray app with an in-process localhost hub (`127.0.0.1:47991`). One executable — no separate hub process.

Monitor is **not** required. Caster and Guilds connect as TCP clients. Any other app can connect the same way.

## Connect your own app

Start **Arcane Bridge** first. It listens on `127.0.0.1:47991`. Your app opens a TCP socket and sends one JSON object per line, ending with `\n`.

Every line uses the same envelope:

| Field | Meaning |
|-------|---------|
| `schema` | Always `1` |
| `type` | Message name |
| `id` | Your client name. Bridge uses this to label the connection |
| `payload` | Object for that message. Use `{}` when there is nothing to send |

Say hello:

```json
{"schema":1,"type":"hello","id":"my-app","payload":{}}
```

Bridge answers:

```json
{"schema":1,"type":"hello.ack","id":"my-app","payload":{"app":"arcane-bridge","protocol":1,"version":"…"}}
```

Then subscribe to the shared watchlist:

```json
{"schema":1,"type":"watchlist.subscribe","id":"my-app","payload":{}}
```

Bridge answers with `watchlist.snapshot`. The list is empty until Arcane Monitor is running and has published one. The socket stays up either way. Retry the connection if Bridge is not up yet.

Pick an `id` that does not contain `monitor`, `caster`, `guilds`, `glass`, `bridge`, or `admin`. Those words assign a built-in role.

An unknown `type` comes back as `error` with code `unknown_type`.

## API — what you can read

Send `type: "<name>.subscribe"` to stay on the feed. Bridge answers with a snapshot when it has one, then pushes updates on the same socket. Send `type: "<name>.request"` for one reply and no live stream.

| Subscribe | First reply | Later | Payload |
|-----------|-------------|-------|---------|
| `watchlist.subscribe` | `watchlist.snapshot` | `watchlist.update` | Shared list and focus. See below |
| `vault.subscribe` | `vault.snapshot` | `vault.update` | `symbols`, optional `publisherUserId` |
| `casterAccount.subscribe` | `casterAccount.snapshot` | `casterAccount.update` | Last account object Caster published. No snapshot until one exists |
| `casterJournal.subscribe` | `casterJournal.snapshot` | `casterJournal.update` | Last journal object. No snapshot until one exists |
| `casterTicket.subscribe` | — | `casterTicket.notify` | Each fill as it happens. No stored snapshot |
| `casterBlowup.subscribe` | — | `casterBlowup.notify` | Each blowup event. No stored snapshot |
| `admin.subscribe` | `admin.snapshot` | `admin.update` | `listening`, `host`, `port`, `version`, `apps`, `clients` |
| `glass.stories.subscribe` | `glass.stories.snapshot` | `glass.stories.update` | Glass headlines. See below |
| `infobar.subscribe` | `infobar.snapshot` | `infobar.update` | Infobar posts. See below |
| `glass.market.subscribe` | `glass.market.snapshot` | `glass.market.update` | `spy`, `iwm`, `relative`. `null` until Glass publishes |
| `glass.resonance.subscribe` | `glass.resonance.snapshot` | `glass.resonance.update` | Latest Market Resonance snapshot. `null` until Glass publishes |
| `marketTemp.subscribe` | `marketTemp.snapshot` | `marketTemp.update` | `marketTemp`: `hot`, `warm`, `cool`, `cold`, or `normal`. `null` until Monitor publishes |
| `marketSession.subscribe` | `marketSession.snapshot` | `marketSession.update` | `label`: `MARKET CLOSED`, `OVERNIGHT`, `PRE MARKET`, `OPEN MARKET`, or `POST MARKET`. `null` until Monitor publishes |

One-shot reads use the same payloads:

| You send | Bridge replies |
|----------|----------------|
| `watchlist.request` | `watchlist.response` |
| `vault.request` | `vault.response` |
| `casterAccount.request` | `casterAccount.response` |
| `casterJournal.request` | `casterJournal.response` |
| `guildsFeed.request` | `guildsFeed.response` |
| `session.request` | `session.response` — `{ "ok": true, "token": "…" }` or `{ "ok": false, "reason": "not_logged_in" }` |
| `admin.request` | `admin.response` |
| `glass.stories.request` | `glass.stories.response` |
| `infobar.request` | `infobar.response` |
| `glass.market.request` | `glass.market.response` |
| `glass.resonance.request` | `glass.resonance.response` |
| `marketTemp.request` | `marketTemp.response` |
| `marketSession.request` | `marketSession.response` |

Guilds feed has no subscribe. Ask again when you want a fresh copy.

### Watchlist

`watchlist.snapshot`, `watchlist.update`, and `watchlist.response` use this object:

| Field | Meaning |
|-------|---------|
| `symbols` | Tickers on the shared list |
| `manualFocusSymbol` | Symbol the user focused. `null` when none |
| `feedFocusSymbol` | Symbol Caster last focused. Omitted when none |
| `activeTicker` | Active hero ticker. `null` when none |
| `activeStocks` | Active-stock rows from Monitor |
| `activeHeroModeEnabled` | Whether hero mode is on |
| `publisherUserId` | Who published the list. Omitted until Monitor sends one |

```json
{"schema":1,"type":"watchlist.update","id":null,"payload":{"symbols":["AAPL","TSLA"],"manualFocusSymbol":"AAPL","feedFocusSymbol":"TSLA","activeStocks":[],"activeTicker":"AAPL","activeHeroModeEnabled":true}}
```

The list stays empty until Monitor publishes. Focus fields stay empty until someone sets them. Live `*.update` lines use `"id": null`.

### Glass, infobar, and market

`glass.stories.snapshot` and `glass.stories.update` use `{ "stories": [ … ] }`. `infobar.snapshot` and `infobar.update` use `{ "posts": [ … ] }`. Each item has `app`, `label`, `section`, `headline`, `impact`, `chips`, and `charts`. Both lists are empty until the matching app publishes.

```json
{"schema":1,"type":"glass.stories.update","id":null,"payload":{"stories":[{"app":"glass","label":"Glass","section":"Stories","headline":"Fed holds","impact":"","chips":[],"charts":[]}]}}
```

`glass.market` carries `spy`, `iwm`, and `relative` (IWM minus SPY, two decimals). The tray menu shows the same stories, posts, quotes, temperature, and session.

## Share your own data

Any app can publish a named channel. Bridge stores the latest payload and sends it to everyone subscribed to that name. Document the channel name and the `data` shape in **your** app README. Other Bridge users read that README and subscribe.

Channel names look like `yourapp.widgets`: letters, numbers, dots, and dashes, 1–64 characters, with a dot so the name stays namespaced.

Publish:

```json
{"schema":1,"type":"share.publish","id":"your-app","payload":{"channel":"yourapp.widgets","data":{"n":3}}}
```

Subscribe:

```json
{"schema":1,"type":"share.subscribe","id":"my-app","payload":{"channel":"yourapp.widgets"}}
```

Bridge answers with `share.snapshot`, then `share.update` whenever that channel is published again. `share.request` returns one `share.response` and does not stay subscribed.

```json
{"schema":1,"type":"share.update","id":null,"payload":{"channel":"yourapp.widgets","publisherId":"your-app","data":{"n":3}}}
```

`publisherId` and `data` are `null` until the first publish. A bad channel name comes back as `error` with code `invalid_channel`. A publish without `data` comes back as `invalid_payload`.

## Layout

| Path | Role |
|------|------|
| `backend/` | Tauri tray app + in-process Rust hub |
| `frontend/dist/` | Bridge Console UI (optional window) |
| `hub/` | Legacy Node hub (reference only — not shipped) |

## Dev

```bash
cd arcane_bridge/backend
cargo tauri dev
```

No Node required for dev or release builds.

## Startup order

1. **Arcane Bridge** (this app)
2. Monitor, Caster, Guilds — any order; clients retry until hub is up

## Stale port

```bash
lsof -iTCP:47991 -sTCP:LISTEN
kill $(lsof -ti tcp:47991)
```

On Windows: quit Bridge from the tray, or end any leftover `arcane-bridge-hub.exe` from old installs.

## Release

```bash
./scripts/release.sh   # tag + push → CI builds all platforms → GitHub Release
```

Users install Bridge from the release (DMG / NSIS / deb). Companion apps do not bundle it.

See [docs/RELEASE.md](docs/RELEASE.md).

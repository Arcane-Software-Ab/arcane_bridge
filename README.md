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

Other message types are matched in `backend/src/hub/protocol.rs`. An unknown `type` comes back as `error` with code `unknown_type`.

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

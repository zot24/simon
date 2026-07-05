# simond — the simon daemon

One engine, many clients. `simond` collects once and serves every frontend
(CLI, future web dashboard, menu bar) over a Unix domain socket with
postcard-framed messages.

- **Socket**: `$XDG_RUNTIME_DIR/simon.sock`, falling back to
  `~/.simon/simon.sock`. Mode **0600** — owner-only; the socket can quit
  apps, so this is the auth model.
- **Staleness handling**: a leftover socket from a crashed daemon is
  detected (connect refused) and replaced automatically.
- **Slow readers never backpressure the engine**: subscribers get
  keep-latest snapshot coalescing — intermediate snapshots are dropped,
  discrete events are queued (bounded).
- **Adaptive cadence**: ~1 s collection while anyone is subscribed; relaxed
  to 3 s when idle (idle CPU < 1% of a core).

## Usage

```bash
simond                     # foreground, logs to stderr
simond --socket /tmp/x.sock  # override (used by tests)

simon --daemon             # any simon command against the daemon
simon --daemon watch
simon --daemon quit Slack
```

## Auto-start with launchd

Save as `~/Library/LaunchAgents/dev.simon.daemon.plist` (adjust the binary
path), then `launchctl load ~/Library/LaunchAgents/dev.simon.daemon.plist`:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN"
  "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>dev.simon.daemon</string>
    <key>ProgramArguments</key>
    <array>
        <string>/usr/local/bin/simond</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>StandardErrorPath</key>
    <string>/tmp/simond.log</string>
</dict>
</plist>
```

Stop with `launchctl unload ~/Library/LaunchAgents/dev.simon.daemon.plist`.
SIGTERM shuts the daemon down cleanly and removes the socket.

## Protocol (v1)

Length-prefixed postcard frames (`[u32 LE length][postcard bytes]`, 16 MB
cap). Handshake: client sends `Hello { proto_version }`; server answers
`Welcome { proto_version, server_version, engine_caps }` or
`Incompatible { min, max }`. Then: `GetSnapshot`, `ListActions`,
`Action(...)`, or `Subscribe { events }` (switches the connection to push
mode; `Unsubscribe` or disconnect ends it). Types live in
`simon_plugin_api::wire` — clients in other languages need only postcard
and these definitions.

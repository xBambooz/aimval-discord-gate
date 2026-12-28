# Discord Gate (`example:discord-gate`)

Example AimVal server plugin (`aimval:core@0.1.0`) that requires players to belong to a configured Discord server (guild) before playing. Unverified players are tracked as pending, moved to free-cam spectator with restricted status (`STUN | INVULNERABLE`), and blocked from firing, alt-firing, and dealing or taking damage until verified.

## WASM sandbox boundary (`aimval:core@0.1.0`)

AimVal executes `server.wasm` inside a sandboxed `wasm32-wasip2` runtime without `wasi:http`, `wasi:sockets`, or a pre-connect kick API. Because a server mod cannot perform outbound HTTP requests to Discord directly, this repository pairs:

1. **In-server WASM mod (`src/lib.rs`, `src/gate.rs`)**: Persists the required Discord guild ID, invite URL, gate toggle, and verified allowlist in `storage`, subscribes to `join`, `leave`, `spawn`, `damage-pre`, `fire`, and `alt-fire`, and enforces gameplay lockout for unverified players.
2. **Companion verifier bridge (`bridge/discord-gate-bridge.mjs`)**: Zero-dependency Node.js process that runs outside the WASM sandbox, queries the Discord Bot API (`GET https://discord.com/api/v10/guilds/{guildId}/members/{userId}`), and sends `av_discord_allow` or `av_discord_revoke` commands to the AimVal server console.

## Server commands

All commands require permission `discordgate.admin` when invoked from in-game chat (`!` or `/` aliases). Server console invocations have full authority.

| Command | Aliases | Arguments | Behavior |
| :--- | :--- | :--- | :--- |
| `av_discord_guild` | `!discord_guild`, `/discord_guild` | `[guild_id\|clear]` | Show, set (17 to 20 digit snowflake), or clear the required Discord guild ID. |
| `av_discord_invite` | `!discord_invite`, `/discord_invite` | `[invite_url\|clear]` | Show, set (`https://discord.gg/...` or `https://discord.com/invite/...`), or clear the invite link. |
| `av_discord_allow` | `!discord_allow`, `/discord_allow` | `<player_key> [discord_user_id]` | Persist verification for a player session key and clear gameplay restrictions. |
| `av_discord_revoke` | `!discord_revoke`, `/discord_revoke` | `<player_key\|discord_user_id>` | Remove allowlist entries by player key or Discord user ID and re-lock connected matches. |
| `av_discord_gate` | `!discord_gate`, `/discord_gate` | `[on\|off\|toggle]` | Enable, disable, or toggle gate enforcement across connected players. |
| `av_discord_status` | `!discord_status`, `/discord_status`, `!discord`, `/discord` | `[player_key]` | Print single-line gate summary, pending player keys, or status for one player. |

## Build and test

Requires Rust with `wasm32-wasip2`, Node.js 20+, and `aimval-mod-cli` from `aimval-sdk`.

```sh
rustup target add wasm32-wasip2
cargo build --target wasm32-wasip2 --release
cargo test --release
node --test bridge/discord-gate-bridge.test.mjs

mkdir -p dist
cp mod.toml dist/
cp target/wasm32-wasip2/release/discord_gate.wasm dist/server.wasm
aimval-mod-cli pack dist discord-gate.avmod
aimval-mod-cli validate discord-gate.avmod
aimval-mod-cli inspect discord-gate.avmod
```

Keep only `mod.toml` and `server.wasm` inside `dist` before packing.

## Companion bridge setup

1. Create a Discord application and bot in the Discord Developer Portal and invite the bot to your target Discord server (`DISCORD_GUILD_ID`).
2. Configure the server mod:
   ```text
   av_discord_guild 123456789012345678
   av_discord_invite https://discord.gg/your-invite
   av_discord_gate on
   ```
3. Run the bridge in one of three modes:
   - **Single check** (prints `av_discord_allow` or `av_discord_revoke` to stdout):
     ```sh
     DISCORD_BOT_TOKEN=... DISCORD_GUILD_ID=123456789012345678 \
       node bridge/discord-gate-bridge.mjs --verify 42 987654321098765432
     ```
   - **Local HTTP + polling with wrapped server process**:
     ```sh
     DISCORD_BOT_TOKEN=... DISCORD_GUILD_ID=123456789012345678 \
       node bridge/discord-gate-bridge.mjs \
       --server-cmd "./aimval_server" \
       --links ./player-links.json \
       --poll-ms 60000 \
       --port 7490
     ```
   - **Trigger verification via local HTTP**:
     ```sh
     curl -X POST http://127.0.0.1:7490/verify \
       -H "Content-Type: application/json" \
       -d '{"playerKey":"42","discordUserId":"987654321098765432"}'
     ```

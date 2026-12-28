#!/usr/bin/env node
/**
 * Companion Discord guild membership verifier bridge for example:discord-gate.
 *
 * Boundary note: aimval:core@0.1.0 runs server mods inside a networkless
 * wasm32-wasip2 sandbox with no outbound HTTP or pre-connect kick API.
 * This bridge runs alongside the server process, checks Discord guild
 * membership via the Discord Bot REST API, and emits av_discord_allow /
 * av_discord_revoke commands to the server console.
 */

import {createServer} from 'node:http';
import {spawn} from 'node:child_process';
import {readFile} from 'node:fs/promises';
import {createInterface} from 'node:readline';

const DISCORD_API_BASE = 'https://discord.com/api/v10';
const SNOWFLAKE_RE = /^\d{17,20}$/;
const PLAYER_KEY_RE = /^(?:[1-9]\d*|0x[0-9a-fA-F]+)$/;

export function isValidSnowflake(value) {
  return typeof value === 'string' && SNOWFLAKE_RE.test(value) && /[1-9]/.test(value);
}

export function isValidPlayerKey(value) {
  return typeof value === 'string' && PLAYER_KEY_RE.test(value);
}

export function buildAllowCommand(playerKey, discordUserId) {
  if (!isValidPlayerKey(String(playerKey))) {
    throw new Error(`Invalid playerKey: ${playerKey}`);
  }
  if (!isValidSnowflake(String(discordUserId))) {
    throw new Error(`Invalid discordUserId: ${discordUserId}`);
  }
  return `av_discord_allow ${playerKey} ${discordUserId}`;
}

export function buildRevokeCommand(target) {
  const text = String(target);
  if (!isValidPlayerKey(text) && !isValidSnowflake(text)) {
    throw new Error(`Invalid revoke target: ${target}`);
  }
  return `av_discord_revoke ${text}`;
}

/**
 * Check whether a Discord user is a member of the configured guild.
 * Returns { member: boolean, pendingScreening: boolean, status: number }.
 */
export async function checkGuildMember({
  guildId,
  userId,
  botToken,
  fetcher = fetch,
  requireScreened = true,
}) {
  if (!isValidSnowflake(guildId)) {
    throw new Error('DISCORD_GUILD_ID must be a 17 to 20 digit snowflake.');
  }
  if (!isValidSnowflake(userId)) {
    throw new Error('Discord user ID must be a 17 to 20 digit snowflake.');
  }
  if (!botToken || typeof botToken !== 'string') {
    throw new Error('DISCORD_BOT_TOKEN is required.');
  }

  const url = `${DISCORD_API_BASE}/guilds/${guildId}/members/${userId}`;
  const response = await fetcher(url, {
    method: 'GET',
    headers: {
      Authorization: `Bot ${botToken}`,
      'User-Agent': 'aimval-discord-gate-bridge (https://github.com/xBambooz/aimval-discord-gate, 0.1.0)',
    },
    redirect: 'error',
    signal: AbortSignal.timeout(10_000),
  });

  if (response.status === 200) {
    const body = await response.json();
    const pendingScreening = body?.pending === true;
    return {
      member: requireScreened ? !pendingScreening : true,
      pendingScreening,
      status: 200,
    };
  }
  if (response.status === 404) {
    return {member: false, pendingScreening: false, status: 404};
  }
  if (response.status === 429) {
    const body = await response.json().catch(() => ({}));
    const retryAfter = Number(body?.retry_after || 1);
    const err = new Error(`Discord rate limited (retry_after=${retryAfter}s)`);
    err.retryAfterSeconds = retryAfter;
    err.status = 429;
    throw err;
  }
  throw new Error(`Discord API returned HTTP ${response.status}`);
}

/**
 * Evaluate a single (playerKey, discordUserId) pair and emit the matching
 * server console command.
 */
export async function syncMember({
  playerKey,
  discordUserId,
  guildId,
  botToken,
  sendCommand,
  fetcher = fetch,
  requireScreened = true,
}) {
  const result = await checkGuildMember({
    guildId,
    userId: discordUserId,
    botToken,
    fetcher,
    requireScreened,
  });
  const command = result.member
    ? buildAllowCommand(playerKey, discordUserId)
    : buildRevokeCommand(playerKey);
  await sendCommand(command);
  return {...result, command};
}

export async function syncLinksFile({
  linksPath,
  guildId,
  botToken,
  sendCommand,
  fetcher = fetch,
  requireScreened = true,
}) {
  const raw = await readFile(linksPath, 'utf8');
  const parsed = JSON.parse(raw);
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw new Error('PLAYER_LINKS_FILE must be a JSON object mapping playerKey -> discordUserId.');
  }
  const results = [];
  for (const [playerKey, discordUserId] of Object.entries(parsed)) {
    const res = await syncMember({
      playerKey,
      discordUserId,
      guildId,
      botToken,
      sendCommand,
      fetcher,
      requireScreened,
    });
    results.push({playerKey, discordUserId, ...res});
  }
  return results;
}

function parseArgs(argv) {
  const opts = {
    help: false,
    once: false,
    verify: null,
    guildId: process.env.DISCORD_GUILD_ID || '',
    botToken: process.env.DISCORD_BOT_TOKEN || '',
    linksPath: process.env.PLAYER_LINKS_FILE || '',
    httpPort: Number(process.env.BRIDGE_HTTP_PORT || 0),
    pollMs: Number(process.env.POLL_INTERVAL_MS || 0),
    serverCmd: process.env.AIMVAL_SERVER_CMD || '',
    requireScreened: process.env.REQUIRE_SCREENED !== '0',
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--help' || arg === '-h') opts.help = true;
    else if (arg === '--once') opts.once = true;
    else if (arg === '--no-screening') opts.requireScreened = false;
    else if (arg === '--guild') opts.guildId = argv[++i] || '';
    else if (arg === '--links') opts.linksPath = argv[++i] || '';
    else if (arg === '--port') opts.httpPort = Number(argv[++i] || 0);
    else if (arg === '--poll-ms') opts.pollMs = Number(argv[++i] || 0);
    else if (arg === '--server-cmd') opts.serverCmd = argv[++i] || '';
    else if (arg === '--verify') {
      opts.verify = [argv[++i] || '', argv[++i] || ''];
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return opts;
}

function printHelp() {
  console.log(`Usage: node bridge/discord-gate-bridge.mjs [options]

Options:
  --verify <playerKey> <discordUserId>  Check one player once and emit console command
  --links <path>                        JSON map of {"<playerKey>": "<discordUserId>"}
  --once                                Sync --links once and exit
  --poll-ms <ms>                        Re-check --links on an interval (ms)
  --port <port>                         Listen on 127.0.0.1:<port> for POST /verify
  --guild <guildId>                     Override DISCORD_GUILD_ID
  --server-cmd <cmd>                    Spawn server command and pipe commands to stdin
  --no-screening                        Allow Discord members with pending screening
  --help                                Show this help

Environment:
  DISCORD_BOT_TOKEN   Discord Bot token (Guild Members / Server Members Intent not required for GET /members/{id})
  DISCORD_GUILD_ID    Required Discord guild snowflake (17 to 20 digits)
  PLAYER_LINKS_FILE   Optional path to JSON mapping playerKey -> discordUserId
  BRIDGE_HTTP_PORT    Optional local HTTP port for POST /verify
  POLL_INTERVAL_MS    Optional poll interval in milliseconds
  AIMVAL_SERVER_CMD   Optional server executable command line to spawn`);
}

function createCommandSink(serverCmd) {
  if (!serverCmd) {
    return {
      send: async cmd => {
        process.stdout.write(`${cmd}\n`);
      },
      close: () => {},
    };
  }
  const parts = serverCmd.match(/(?:[^\s"]+|"[^"]*")+/g)?.map(p => p.replace(/^"|"$/g, '')) || [];
  if (parts.length === 0) {
    throw new Error('Empty --server-cmd');
  }
  const child = spawn(parts[0], parts.slice(1), {stdio: ['pipe', 'pipe', 'inherit']});
  const rl = createInterface({input: child.stdout});
  rl.on('line', line => process.stdout.write(`[aimval_server] ${line}\n`));
  child.on('exit', code => {
    process.stderr.write(`[bridge] server exited with code ${code ?? 'signal'}\n`);
    process.exit(code ?? 1);
  });
  return {
    send: async cmd => {
      if (!child.stdin.writable) {
        throw new Error('Server stdin is closed.');
      }
      child.stdin.write(`${cmd}\n`);
    },
    close: () => {
      rl.close();
      child.kill();
    },
  };
}

function startHttpServer(port, opts, sendCommand) {
  const server = createServer(async (req, res) => {
    const reply = (status, data) => {
      res.writeHead(status, {'Content-Type': 'application/json'});
      res.end(JSON.stringify(data));
    };
    if (req.method === 'GET' && req.url === '/health') {
      return reply(200, {ok: true, guildId: opts.guildId});
    }
    if (req.method !== 'POST' || req.url !== '/verify') {
      return reply(404, {error: 'Not found'});
    }
    try {
      const chunks = [];
      let bytes = 0;
      for await (const chunk of req) {
        bytes += chunk.length;
        if (bytes > 4096) return reply(413, {error: 'Payload too large'});
        chunks.push(chunk);
      }
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
      const result = await syncMember({
        playerKey: String(body.playerKey || ''),
        discordUserId: String(body.discordUserId || ''),
        guildId: opts.guildId,
        botToken: opts.botToken,
        sendCommand,
        requireScreened: opts.requireScreened,
      });
      return reply(200, result);
    } catch (err) {
      return reply(err.status === 429 ? 429 : 400, {error: err.message});
    }
  });
  server.listen(port, '127.0.0.1', () => {
    process.stderr.write(`[bridge] listening on http://127.0.0.1:${port}/verify\n`);
  });
  return server;
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.help) {
    printHelp();
    return;
  }
  const sink = createCommandSink(opts.serverCmd);
  try {
    if (opts.serverCmd) {
      await sink.send(`av_discord_guild ${opts.guildId}`);
    }
    if (opts.verify) {
      const [playerKey, discordUserId] = opts.verify;
      const result = await syncMember({
        playerKey,
        discordUserId,
        guildId: opts.guildId,
        botToken: opts.botToken,
        sendCommand: sink.send,
        requireScreened: opts.requireScreened,
      });
      process.stderr.write(`[bridge] verified=${result.member} command="${result.command}"\n`);
      if (!opts.httpPort && !opts.pollMs) return;
    }
    if (opts.linksPath) {
      await syncLinksFile({
        linksPath: opts.linksPath,
        guildId: opts.guildId,
        botToken: opts.botToken,
        sendCommand: sink.send,
        requireScreened: opts.requireScreened,
      });
      if (opts.once) return;
    }
    let server = null;
    if (opts.httpPort > 0) {
      server = startHttpServer(opts.httpPort, opts, sink.send);
    }
    let timer = null;
    if (opts.linksPath && opts.pollMs > 0) {
      timer = setInterval(() => {
        syncLinksFile({
          linksPath: opts.linksPath,
          guildId: opts.guildId,
          botToken: opts.botToken,
          sendCommand: sink.send,
          requireScreened: opts.requireScreened,
        }).catch(err => process.stderr.write(`[bridge] poll failed: ${err.message}\n`));
      }, opts.pollMs);
    }
    if (!server && !timer) {
      if (!opts.verify && !opts.linksPath) {
        printHelp();
      }
      return;
    }
    process.on('SIGINT', () => {
      if (timer) clearInterval(timer);
      if (server) server.close();
      sink.close();
      process.exit(0);
    });
  } catch (err) {
    sink.close();
    throw err;
  }
}

if (import.meta.main) {
  main().catch(err => {
    process.stderr.write(`[bridge] error: ${err.message}\n`);
    process.exit(1);
  });
}

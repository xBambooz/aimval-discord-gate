import test from 'node:test';
import assert from 'node:assert/strict';
import {
  buildAllowCommand,
  buildRevokeCommand,
  checkGuildMember,
  syncMember,
} from './discord-gate-bridge.mjs';

const GUILD_ID = '111111111111111111';
const USER_ID = '222222222222222222';

test('checkGuildMember allows active guild members and rejects pending/404', async () => {
  const active = await checkGuildMember({
    guildId: GUILD_ID,
    userId: USER_ID,
    botToken: 'test-token',
    fetcher: async url => {
      assert.equal(url, `https://discord.com/api/v10/guilds/${GUILD_ID}/members/${USER_ID}`);
      return new Response(JSON.stringify({user: {id: USER_ID}, pending: false}), {status: 200});
    },
  });
  assert.deepEqual(active, {member: true, pendingScreening: false, status: 200});

  const screening = await checkGuildMember({
    guildId: GUILD_ID,
    userId: USER_ID,
    botToken: 'test-token',
    fetcher: async () => new Response(JSON.stringify({pending: true}), {status: 200}),
  });
  assert.deepEqual(screening, {member: false, pendingScreening: true, status: 200});

  const missing = await checkGuildMember({
    guildId: GUILD_ID,
    userId: USER_ID,
    botToken: 'test-token',
    fetcher: async () => new Response('', {status: 404}),
  });
  assert.deepEqual(missing, {member: false, pendingScreening: false, status: 404});
});

test('syncMember emits allow and revoke commands safely', async () => {
  const sent = [];
  await syncMember({
    playerKey: '42',
    discordUserId: USER_ID,
    guildId: GUILD_ID,
    botToken: 'test-token',
    sendCommand: cmd => sent.push(cmd),
    fetcher: async () => new Response(JSON.stringify({pending: false}), {status: 200}),
  });
  await syncMember({
    playerKey: '42',
    discordUserId: USER_ID,
    guildId: GUILD_ID,
    botToken: 'test-token',
    sendCommand: cmd => sent.push(cmd),
    fetcher: async () => new Response('', {status: 404}),
  });
  assert.deepEqual(sent, [
    `av_discord_allow 42 ${USER_ID}`,
    'av_discord_revoke 42',
  ]);
});

test('command builders reject malformed identifiers', () => {
  assert.throws(() => buildAllowCommand('42\nav_discord_gate off', USER_ID));
  assert.throws(() => buildAllowCommand('42', 'not-a-snowflake'));
  assert.throws(() => buildRevokeCommand('bad target'));
});

test('Discord outages and rate limits never emit a membership command', async () => {
  const sent = [];
  const request = {
    playerKey: '42', discordUserId: USER_ID, guildId: GUILD_ID,
    botToken: 'test-token', sendCommand: cmd => sent.push(cmd),
  };
  await assert.rejects(syncMember({
    ...request,
    fetcher: async () => new Response(JSON.stringify({retry_after: 2.5}), {status: 429}),
  }), {status: 429, retryAfterSeconds: 2.5});
  await assert.rejects(syncMember({
    ...request, fetcher: async () => new Response('', {status: 503}),
  }), /HTTP 503/);
  await assert.rejects(syncMember({
    ...request, fetcher: async () => { throw new Error('offline'); },
  }), /offline/);
  assert.deepEqual(sent, []);
});

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};

pub const MAX_STORAGE_BYTES: usize = 60_000;
const MAX_INVITE_LEN: usize = 128;
const MAX_REPLY_LEN: usize = 1024;
const MAX_PENDING_IN_STATUS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowedPlayer {
    pub player_key: u64,
    pub discord_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateState {
    pub enabled: bool,
    pub guild_id: Option<String>,
    pub invite_url: Option<String>,
    pub allowlist: Vec<AllowedPlayer>,
    pub pending: Vec<u64>,
}

impl Default for GateState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideEffect {
    PersistConfig,
    PersistAllowlist,
    SyncAllPlayers,
    AllowPlayer(u64),
    RevokePlayer(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutcome {
    pub reply: String,
    pub effects: Vec<SideEffect>,
}

impl CommandOutcome {
    fn reply_only(reply: impl Into<String>) -> Self {
        Self {
            reply: sanitize_reply(reply.into()),
            effects: Vec::new(),
        }
    }

    fn with_effects(reply: impl Into<String>, effects: Vec<SideEffect>) -> Self {
        Self {
            reply: sanitize_reply(reply.into()),
            effects,
        }
    }
}

pub fn sanitize_reply(raw: String) -> String {
    let mut clean = String::with_capacity(raw.len().min(MAX_REPLY_LEN));
    for ch in raw.chars() {
        let safe = if ch.is_control() { ' ' } else { ch };
        if clean.len() + safe.len_utf8() > MAX_REPLY_LEN {
            break;
        }
        clean.push(safe);
    }
    clean
}

pub fn is_valid_snowflake(s: &str) -> bool {
    (17..=20).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_digit())
        && s.bytes().any(|b| b != b'0')
}

pub fn is_valid_invite(s: &str) -> bool {
    if s.is_empty()
        || s.len() > MAX_INVITE_LEN
        || s.bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return false;
    }
    s.strip_prefix("https://discord.gg/")
        .or_else(|| s.strip_prefix("https://discord.com/invite/"))
        .is_some_and(|code| !code.is_empty() && !code.contains('/'))
}

pub fn parse_player_key(s: &str) -> Option<u64> {
    let key = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()?
    } else {
        s.parse::<u64>().ok()?
    };
    (key != 0).then_some(key)
}

impl GateState {
    pub fn new() -> Self {
        Self {
            enabled: true,
            guild_id: None,
            invite_url: None,
            allowlist: Vec::new(),
            pending: Vec::new(),
        }
    }

    pub fn is_verified(&self, player_key: u64) -> bool {
        player_key != 0
            && self
                .allowlist
                .iter()
                .any(|entry| entry.player_key == player_key)
    }

    pub fn is_gated(&self, player_key: u64) -> bool {
        self.enabled && player_key != 0 && !self.is_verified(player_key)
    }

    pub fn should_block_shot(&self, player_key: Option<u64>) -> bool {
        player_key.is_some_and(|key| self.is_gated(key))
    }

    pub fn should_block_damage(&self, attacker_key: Option<u64>, target_key: Option<u64>) -> bool {
        self.should_block_shot(attacker_key) || self.should_block_shot(target_key)
    }

    pub fn mark_pending(&mut self, player_key: u64) -> bool {
        if !self.is_gated(player_key) {
            self.pending.retain(|&k| k != player_key);
            return false;
        }
        if !self.pending.contains(&player_key) {
            self.pending.push(player_key);
        }
        true
    }

    pub fn remove_pending(&mut self, player_key: u64) {
        self.pending.retain(|&k| k != player_key);
    }

    pub fn encode_config(&self) -> Vec<u8> {
        let mut out = String::from("v1\n");
        out.push_str(if self.enabled {
            "enabled=1\n"
        } else {
            "enabled=0\n"
        });
        if let Some(guild) = &self.guild_id {
            out.push_str("guild=");
            out.push_str(guild);
            out.push('\n');
        }
        if let Some(invite) = &self.invite_url {
            out.push_str("invite=");
            out.push_str(invite);
            out.push('\n');
        }
        out.into_bytes()
    }

    pub fn apply_config_bytes(&mut self, bytes: &[u8]) {
        let Ok(text) = core::str::from_utf8(bytes) else {
            return;
        };
        let mut lines = text.lines();
        if lines.next() != Some("v1") {
            return;
        }
        for line in lines {
            if let Some(val) = line.strip_prefix("enabled=") {
                match val {
                    "1" | "true" => self.enabled = true,
                    "0" | "false" => self.enabled = false,
                    _ => {}
                }
            } else if let Some(val) = line.strip_prefix("guild=") {
                if is_valid_snowflake(val) {
                    self.guild_id = Some(val.to_string());
                }
            } else if let Some(val) = line.strip_prefix("invite=")
                && is_valid_invite(val)
            {
                self.invite_url = Some(val.to_string());
            }
        }
    }

    pub fn encode_allowlist(&self) -> Result<Vec<u8>, &'static str> {
        let mut out = String::new();
        for entry in &self.allowlist {
            let line = match &entry.discord_id {
                Some(discord) => format!("{}:{discord}\n", entry.player_key),
                None => format!("{}\n", entry.player_key),
            };
            if out.len() + line.len() > MAX_STORAGE_BYTES {
                return Err("Allowlist storage limit reached");
            }
            out.push_str(&line);
        }
        Ok(out.into_bytes())
    }

    pub fn apply_allowlist_bytes(&mut self, bytes: &[u8]) {
        let Ok(text) = core::str::from_utf8(bytes) else {
            return;
        };
        self.allowlist.clear();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let (raw_key, raw_discord) = match line.split_once(':') {
                Some((k, d)) => (k, Some(d)),
                None => (line, None),
            };
            let Some(player_key) = parse_player_key(raw_key) else {
                continue;
            };
            let discord_id = raw_discord
                .filter(|d| is_valid_snowflake(d))
                .map(str::to_string);
            self.upsert_allow_in_memory(player_key, discord_id);
        }
    }

    fn upsert_allow_in_memory(&mut self, player_key: u64, discord_id: Option<String>) {
        if let Some(existing) = self
            .allowlist
            .iter_mut()
            .find(|entry| entry.player_key == player_key)
        {
            if discord_id.is_some() {
                existing.discord_id = discord_id;
            }
        } else {
            self.allowlist.push(AllowedPlayer {
                player_key,
                discord_id,
            });
            self.allowlist.sort_unstable_by_key(|entry| entry.player_key);
        }
        self.remove_pending(player_key);
    }

    pub fn allow_player(
        &mut self,
        player_key: u64,
        discord_id: Option<String>,
    ) -> Result<(), &'static str> {
        if player_key == 0 {
            return Err("Player key must be non-zero");
        }
        if let Some(ref id) = discord_id
            && !is_valid_snowflake(id)
        {
            return Err("Discord user ID must be 17 to 20 digits");
        }
        let previous = self.allowlist.clone();
        self.upsert_allow_in_memory(player_key, discord_id);
        if let Err(err) = self.encode_allowlist() {
            self.allowlist = previous;
            return Err(err);
        }
        Ok(())
    }

    pub fn revoke_target(&mut self, target: &str) -> Vec<u64> {
        let mut revoked = Vec::new();
        let target_key = parse_player_key(target);
        let is_discord = is_valid_snowflake(target);
        self.allowlist.retain(|entry| {
            let matches_discord = is_discord && entry.discord_id.as_deref() == Some(target);
            let matches_key = target_key == Some(entry.player_key);
            if matches_discord || matches_key {
                revoked.push(entry.player_key);
                false
            } else {
                true
            }
        });
        revoked
    }

    pub fn handle_command(&mut self, command: &str, args: &[String]) -> CommandOutcome {
        match command {
            "av_discord_guild" | "!discord_guild" | "/discord_guild" => self.cmd_guild(args),
            "av_discord_invite" | "!discord_invite" | "/discord_invite" => self.cmd_invite(args),
            "av_discord_allow" | "!discord_allow" | "/discord_allow" => self.cmd_allow(args),
            "av_discord_revoke" | "!discord_revoke" | "/discord_revoke" => self.cmd_revoke(args),
            "av_discord_gate" | "!discord_gate" | "/discord_gate" => self.cmd_gate(args),
            "av_discord_status" | "!discord_status" | "/discord_status" | "!discord"
            | "/discord" => self.cmd_status(args),
            _ => CommandOutcome::reply_only("Unknown command"),
        }
    }

    fn cmd_guild(&mut self, args: &[String]) -> CommandOutcome {
        if args.is_empty() {
            return match &self.guild_id {
                Some(id) => CommandOutcome::reply_only(format!("Discord guild: {id}")),
                None => CommandOutcome::reply_only("Discord guild not configured"),
            };
        }
        if args.len() != 1 {
            return CommandOutcome::reply_only("Usage: av_discord_guild <guild_id|clear>");
        }
        let value = args[0].trim();
        if matches!(value, "clear" | "none" | "off") {
            self.guild_id = None;
            return CommandOutcome::with_effects(
                "Cleared Discord guild ID",
                alloc::vec![SideEffect::PersistConfig],
            );
        }
        if !is_valid_snowflake(value) {
            return CommandOutcome::reply_only("Usage: av_discord_guild <17-20 digit guild_id|clear>");
        }
        self.guild_id = Some(value.to_string());
        CommandOutcome::with_effects(
            format!("Discord guild set to {value}"),
            alloc::vec![SideEffect::PersistConfig],
        )
    }

    fn cmd_invite(&mut self, args: &[String]) -> CommandOutcome {
        if args.is_empty() {
            return match &self.invite_url {
                Some(url) => CommandOutcome::reply_only(format!("Discord invite: {url}")),
                None => CommandOutcome::reply_only("Discord invite not configured"),
            };
        }
        if args.len() != 1 {
            return CommandOutcome::reply_only("Usage: av_discord_invite <https://discord.gg/code|clear>");
        }
        let value = args[0].trim();
        if matches!(value, "clear" | "none" | "off") {
            self.invite_url = None;
            return CommandOutcome::with_effects(
                "Cleared Discord invite URL",
                alloc::vec![SideEffect::PersistConfig],
            );
        }
        if !is_valid_invite(value) {
            return CommandOutcome::reply_only(
                "Usage: av_discord_invite <https://discord.gg/code|clear>",
            );
        }
        self.invite_url = Some(value.to_string());
        CommandOutcome::with_effects(
            format!("Discord invite set to {value}"),
            alloc::vec![SideEffect::PersistConfig],
        )
    }

    fn cmd_allow(&mut self, args: &[String]) -> CommandOutcome {
        if !(1..=2).contains(&args.len()) {
            return CommandOutcome::reply_only(
                "Usage: av_discord_allow <player_key> [discord_user_id]",
            );
        }
        let Some(player_key) = parse_player_key(args[0].trim()) else {
            return CommandOutcome::reply_only("Invalid player key");
        };
        let discord_id = args.get(1).map(|s| s.trim().to_string());
        if let Err(err) = self.allow_player(player_key, discord_id.clone()) {
            return CommandOutcome::reply_only(err);
        }
        let reply = match discord_id {
            Some(id) => format!("Allowed player {player_key} (discord {id})"),
            None => format!("Allowed player {player_key}"),
        };
        CommandOutcome::with_effects(
            reply,
            alloc::vec![
                SideEffect::PersistAllowlist,
                SideEffect::AllowPlayer(player_key),
            ],
        )
    }

    fn cmd_revoke(&mut self, args: &[String]) -> CommandOutcome {
        if args.len() != 1 {
            return CommandOutcome::reply_only(
                "Usage: av_discord_revoke <player_key|discord_user_id>",
            );
        }
        let target = args[0].trim();
        let revoked = self.revoke_target(target);
        if revoked.is_empty() {
            return CommandOutcome::reply_only(format!("No allowlist entry for {target}"));
        }
        let mut effects = alloc::vec![SideEffect::PersistAllowlist];
        for key in &revoked {
            effects.push(SideEffect::RevokePlayer(*key));
        }
        CommandOutcome::with_effects(
            format!("Revoked {} entry for {target}", revoked.len()),
            effects,
        )
    }

    fn cmd_gate(&mut self, args: &[String]) -> CommandOutcome {
        let next = match args {
            [] => !self.enabled,
            [arg] => match arg.trim().to_ascii_lowercase().as_str() {
                "on" | "enable" | "enabled" | "true" | "1" => true,
                "off" | "disable" | "disabled" | "false" | "0" => false,
                "toggle" => !self.enabled,
                _ => return CommandOutcome::reply_only("Usage: av_discord_gate [on|off|toggle]"),
            },
            _ => return CommandOutcome::reply_only("Usage: av_discord_gate [on|off|toggle]"),
        };
        self.enabled = next;
        if !self.enabled {
            self.pending.clear();
        }
        let reply = if self.enabled {
            "Discord gate enabled"
        } else {
            "Discord gate disabled"
        };
        CommandOutcome::with_effects(
            reply,
            alloc::vec![SideEffect::PersistConfig, SideEffect::SyncAllPlayers],
        )
    }

    fn cmd_status(&self, args: &[String]) -> CommandOutcome {
        if args.len() > 1 {
            return CommandOutcome::reply_only("Usage: av_discord_status [player_key]");
        }
        if let Some(raw_key) = args.first() {
            let Some(key) = parse_player_key(raw_key.trim()) else {
                return CommandOutcome::reply_only("Invalid player key");
            };
            if let Some(entry) = self.allowlist.iter().find(|e| e.player_key == key) {
                let suffix = match &entry.discord_id {
                    Some(id) => format!(" (discord {id})"),
                    None => String::new(),
                };
                return CommandOutcome::reply_only(format!("player {key}: verified{suffix}"));
            }
            let state = if !self.enabled {
                "bypassed (gate off)"
            } else if self.pending.contains(&key) {
                "pending (locked)"
            } else {
                "unverified"
            };
            let guild = self.guild_id.as_deref().unwrap_or("unset");
            let invite = self.invite_url.as_deref().unwrap_or("unset");
            return CommandOutcome::reply_only(format!(
                "player {key}: {state} guild={guild} invite={invite}"
            ));
        }

        let gate = if self.enabled { "on" } else { "off" };
        let guild = self.guild_id.as_deref().unwrap_or("unset");
        let invite = self.invite_url.as_deref().unwrap_or("unset");
        let mut pending_preview = String::new();
        for (idx, key) in self.pending.iter().take(MAX_PENDING_IN_STATUS).enumerate() {
            if idx > 0 {
                pending_preview.push(',');
            }
            pending_preview.push_str(&format!("{key}"));
        }
        if self.pending.len() > MAX_PENDING_IN_STATUS {
            pending_preview.push_str(",...");
        }
        let pending_list = if pending_preview.is_empty() {
            "none".to_string()
        } else {
            pending_preview
        };
        CommandOutcome::reply_only(format!(
            "gate={gate} guild={guild} invite={invite} verified={} pending={} [{pending_list}]",
            self.allowlist.len(),
            self.pending.len()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_enable_disable_and_bypass() {
        let mut gate = GateState::new();
        assert!(gate.enabled);
        assert!(gate.is_gated(1));
        assert!(gate.mark_pending(1));
        assert_eq!(gate.pending, [1]);

        let res = gate.handle_command("av_discord_gate", &["off".into()]);
        assert_eq!(res.reply, "Discord gate disabled");
        assert!(!gate.enabled);
        assert!(!gate.is_gated(1));
        assert!(gate.pending.is_empty());

        let res = gate.handle_command("av_discord_gate", &["on".into()]);
        assert_eq!(res.reply, "Discord gate enabled");
        assert!(gate.enabled);
        assert!(gate.is_gated(1));

        let res = gate.handle_command("av_discord_gate", &[]);
        assert_eq!(res.reply, "Discord gate disabled");
        assert!(!gate.enabled);
    }

    #[test]
    fn guild_and_invite_config_roundtrip() {
        let mut gate = GateState::new();
        let bad_guild = gate.handle_command("av_discord_guild", &["abc".into()]);
        assert!(bad_guild.reply.starts_with("Usage:"));
        assert!(bad_guild.effects.is_empty());

        let set_guild = gate.handle_command("av_discord_guild", &["123456789012345678".into()]);
        assert_eq!(set_guild.reply, "Discord guild set to 123456789012345678");
        assert_eq!(gate.guild_id.as_deref(), Some("123456789012345678"));

        let bad_invite = gate.handle_command("av_discord_invite", &["http://example.com".into()]);
        assert!(bad_invite.reply.starts_with("Usage:"));

        let set_invite =
            gate.handle_command("av_discord_invite", &["https://discord.gg/aimval".into()]);
        assert_eq!(set_invite.reply, "Discord invite set to https://discord.gg/aimval");

        let encoded = gate.encode_config();
        let mut restored = GateState::new();
        restored.apply_config_bytes(&encoded);
        assert_eq!(restored.enabled, gate.enabled);
        assert_eq!(restored.guild_id, gate.guild_id);
        assert_eq!(restored.invite_url, gate.invite_url);

        let clear = gate.handle_command("av_discord_guild", &["clear".into()]);
        assert_eq!(clear.reply, "Cleared Discord guild ID");
        assert_eq!(gate.guild_id, None);
    }

    #[test]
    fn allow_revoke_and_allowlist_persistence() {
        let mut gate = GateState::new();
        assert!(gate.mark_pending(42));
        assert!(gate.is_gated(42));

        let allow = gate.handle_command(
            "av_discord_allow",
            &["42".into(), "987654321098765432".into()],
        );
        assert_eq!(
            allow.reply,
            "Allowed player 42 (discord 987654321098765432)"
        );
        assert!(!gate.is_gated(42));
        assert!(gate.is_verified(42));
        assert!(!gate.pending.contains(&42));

        let encoded = gate.encode_allowlist().unwrap();
        let mut restored = GateState::new();
        restored.apply_allowlist_bytes(&encoded);
        assert!(restored.is_verified(42));
        assert!(!restored.is_gated(42));

        let revoke = gate.handle_command("av_discord_revoke", &["987654321098765432".into()]);
        assert_eq!(revoke.reply, "Revoked 1 entry for 987654321098765432");
        assert!(gate.is_gated(42));
        assert!(!gate.is_verified(42));
    }

    #[test]
    fn status_reply_is_single_line_and_bounded() {
        let mut gate = GateState::new();
        for key in 1..=25u64 {
            gate.mark_pending(key);
        }
        let status = gate.handle_command("av_discord_status", &[]);
        assert!(status.reply.len() <= MAX_REPLY_LEN);
        assert!(!status.reply.chars().any(char::is_control));
        assert!(status.reply.contains("pending=25"));
    }

    #[test]
    fn action_blocking_and_allowing() {
        let mut gate = GateState::new();
        gate.allow_player(1, None).unwrap();
        gate.mark_pending(2);

        // Verified player 1 can fire; pending player 2 cannot.
        assert!(!gate.should_block_shot(Some(1)));
        assert!(gate.should_block_shot(Some(2)));

        // Damage involving unverified player (as attacker or target) is blocked.
        assert!(gate.should_block_damage(Some(2), Some(1)));
        assert!(gate.should_block_damage(Some(1), Some(2)));
        assert!(!gate.should_block_damage(Some(1), Some(1)));

        // World/NPC damage to verified player is allowed; to gated player is blocked.
        assert!(!gate.should_block_damage(None, Some(1)));
        assert!(gate.should_block_damage(None, Some(2)));

        // Disabling the gate lets player 2 fire and take/deal damage.
        gate.handle_command("av_discord_gate", &["off".into()]);
        assert!(!gate.should_block_shot(Some(2)));
        assert!(!gate.should_block_damage(Some(2), Some(1)));
    }
}

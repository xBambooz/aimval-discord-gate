#![cfg_attr(target_arch = "wasm32", no_std)]

extern crate alloc;
mod gate;

use alloc::{string::String, vec::Vec};
use core::cell::RefCell;

#[cfg(target_arch = "wasm32")]
#[global_allocator]
static ALLOC: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;

#[cfg(target_arch = "wasm32")]
#[unsafe(no_mangle)]
unsafe extern "C" fn cabi_realloc(ptr: *mut u8, old: usize, align: usize, new: usize) -> *mut u8 {
    use alloc::alloc::{Layout, alloc, handle_alloc_error, realloc};
    let layout = Layout::from_size_align(new, align).unwrap();
    if new == 0 {
        assert_eq!(old, 0);
        return align as *mut u8;
    }
    let out = if old == 0 {
        unsafe { alloc(layout) }
    } else {
        unsafe { realloc(ptr, Layout::from_size_align(old, align).unwrap(), new) }
    };
    if out.is_null() {
        handle_alloc_error(layout)
    }
    out
}

#[cfg(target_arch = "wasm32")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}

// LLVM lowers slice equality in no_std LTO builds to memcmp on wasm32-wasip2.
#[cfg(target_arch = "wasm32")]
#[unsafe(no_mangle)]
unsafe extern "C" fn memcmp(
    a: *const core::ffi::c_void,
    b: *const core::ffi::c_void,
    n: usize,
) -> i32 {
    let a = a.cast::<u8>();
    let b = b.cast::<u8>();
    let mut i = 0;
    while i < n {
        let va = unsafe { *a.add(i) };
        let vb = unsafe { *b.add(i) };
        if va != vb {
            return i32::from(va) - i32::from(vb);
        }
        i += 1;
    }
    0
}

wit_bindgen::generate!({
    path: "wit/aimval",
    world: "server-mod",
    generate_all,
});

use aimval::core::{
    bus::{self, Hook, Outcome},
    commands::{self, Argument},
    handles::{EntityHandle, PlayerHandle},
    storage,
    types::{Fault, Kind, Message, Value},
};
#[cfg(target_arch = "wasm32")]
use aimval::core::{
    players::{self, Spectator},
    rules::Status,
};
use exports::aimval::core::{
    lifecycle,
    server_events::{self, Damage, Decision, Shot},
};
use gate::{GateState, SideEffect};

const KEY_CONFIG: &str = "config";
const KEY_ALLOWLIST: &str = "allowlist";
const PERMISSION_ADMIN: &str = "discordgate.admin";

struct Local<T>(RefCell<T>);
// WASM guest runs single-threaded; RefCell catches any accidental reentrancy.
unsafe impl<T> Sync for Local<T> {}

static STATE: Local<GateState> = Local(RefCell::new(GateState {
    enabled: true,
    guild_id: None,
    invite_url: None,
    allowlist: Vec::new(),
    pending: Vec::new(),
}));

struct DiscordGate;
export!(DiscordGate);

fn value_as_arg(value: Value) -> Option<String> {
    match value {
        Value::Text(s) => Some(s),
        Value::Integer(n) => Some(alloc::format!("{n}")),
        Value::Boolean(b) => Some(if b { "true".into() } else { "false".into() }),
        _ => None,
    }
}

#[cfg(target_arch = "wasm32")]
fn persist_config(state: &GateState) {
    let _ = storage::put(KEY_CONFIG, &state.encode_config());
}

#[cfg(not(target_arch = "wasm32"))]
fn persist_config(_state: &GateState) {}

#[cfg(target_arch = "wasm32")]
fn persist_allowlist(state: &GateState) {
    if let Ok(bytes) = state.encode_allowlist() {
        let _ = storage::put(KEY_ALLOWLIST, &bytes);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn persist_allowlist(_state: &GateState) {}

#[cfg(target_arch = "wasm32")]
fn lock_player(player: &PlayerHandle) {
    if !player.is_valid() {
        return;
    }
    let _ = players::spectate(player, Spectator::FreeCam, None);
    let _ = players::set_status(player, Status::STUN | Status::INVULNERABLE);
}

#[cfg(not(target_arch = "wasm32"))]
fn lock_player(_player: &PlayerHandle) {}

#[cfg(target_arch = "wasm32")]
fn unlock_player(player: &PlayerHandle) {
    if !player.is_valid() {
        return;
    }
    let _ = players::set_status(player, Status::empty());
}

#[cfg(not(target_arch = "wasm32"))]
fn unlock_player(_player: &PlayerHandle) {}

#[cfg(target_arch = "wasm32")]
fn sync_connected_players(state: &mut GateState) {
    for player in players::all() {
        let key = player.session_key();
        if state.mark_pending(key) {
            lock_player(&player);
        } else {
            unlock_player(&player);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn sync_connected_players(_state: &mut GateState) {}

#[cfg(target_arch = "wasm32")]
fn apply_player_state(state: &mut GateState, key: u64, allow: bool) {
    if allow {
        state.remove_pending(key);
    } else {
        state.mark_pending(key);
    }
    for player in players::all() {
        if player.session_key() == key {
            if state.is_gated(key) {
                lock_player(&player);
            } else {
                unlock_player(&player);
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn apply_player_state(state: &mut GateState, key: u64, allow: bool) {
    if allow {
        state.remove_pending(key);
    } else {
        state.mark_pending(key);
    }
}

fn evaluate_damage(state: &GateState, event: &Damage) -> Decision {
    let attacker = event
        .attacker
        .as_ref()
        .filter(|player| player.is_valid())
        .map(PlayerHandle::session_key);
    let target = event
        .target
        .is_valid()
        .then(|| event.target.session_key());
    if state.should_block_damage(attacker, target) {
        Decision {
            flow: Outcome::Stop,
            amount: 0.0,
        }
    } else {
        Decision {
            flow: Outcome::Continue,
            amount: event.amount,
        }
    }
}

fn evaluate_shot(state: &GateState, shot: &Shot) -> Outcome {
    let key = shot
        .player
        .is_valid()
        .then(|| shot.player.session_key());
    if state.should_block_shot(key) {
        Outcome::Stop
    } else {
        Outcome::Continue
    }
}

fn register_commands() -> Result<(), Fault> {
    let opt_text = |name: &str| {
        [Argument {
            name: name.into(),
            format: Kind::Text,
            optional: true,
        }]
    };
    let req_text = |name: &str| Argument {
        name: name.into(),
        format: Kind::Text,
        optional: false,
    };

    commands::register(
        "av_discord_guild",
        &["!discord_guild".into(), "/discord_guild".into()],
        &opt_text("guild_id"),
        PERMISSION_ADMIN,
    )?;
    commands::register(
        "av_discord_invite",
        &["!discord_invite".into(), "/discord_invite".into()],
        &opt_text("invite_url"),
        PERMISSION_ADMIN,
    )?;
    commands::register(
        "av_discord_allow",
        &["!discord_allow".into(), "/discord_allow".into()],
        &[
            req_text("player_key"),
            Argument {
                name: "discord_user_id".into(),
                format: Kind::Text,
                optional: true,
            },
        ],
        PERMISSION_ADMIN,
    )?;
    commands::register(
        "av_discord_revoke",
        &["!discord_revoke".into(), "/discord_revoke".into()],
        &[req_text("target")],
        PERMISSION_ADMIN,
    )?;
    commands::register(
        "av_discord_gate",
        &["!discord_gate".into(), "/discord_gate".into()],
        &opt_text("state"),
        PERMISSION_ADMIN,
    )?;
    commands::register(
        "av_discord_status",
        &[
            "!discord_status".into(),
            "/discord_status".into(),
            "!discord".into(),
            "/discord".into(),
        ],
        &opt_text("player_key"),
        PERMISSION_ADMIN,
    )
}

impl lifecycle::Guest for DiscordGate {
    fn on_load(_hot_reload: bool) -> Result<(), Fault> {
        {
            let mut state = STATE.0.borrow_mut();
            *state = GateState::new();
            if let Some(bytes) = storage::get(KEY_CONFIG)? {
                state.apply_config_bytes(&bytes);
            }
            if let Some(bytes) = storage::get(KEY_ALLOWLIST)? {
                state.apply_allowlist_bytes(&bytes);
            }
        }
        register_commands()?;
        for hook in [
            Hook::Join,
            Hook::Leave,
            Hook::Spawn,
            Hook::DamagePre,
            Hook::Fire,
            Hook::AltFire,
        ] {
            bus::subscribe(hook, 0)?;
        }
        Ok(())
    }

    fn on_enable() -> Result<(), Fault> {
        let mut state = STATE.0.borrow_mut();
        sync_connected_players(&mut state);
        Ok(())
    }

    fn on_disable() {
        #[cfg(target_arch = "wasm32")]
        {
            for player in players::all() {
                unlock_player(&player);
            }
        }
        STATE.0.borrow_mut().pending.clear();
    }
}

impl server_events::Guest for DiscordGate {
    fn on_tick(_now: u64) {}

    fn on_timer(_tag: u32) {}

    fn on_command(_caller: Option<PlayerHandle>, command: String, args: Vec<Value>) -> String {
        let text_args: Vec<String> = args.into_iter().filter_map(value_as_arg).collect();
        let mut state = STATE.0.borrow_mut();
        let outcome = state.handle_command(&command, &text_args);
        for effect in outcome.effects {
            match effect {
                SideEffect::PersistConfig => persist_config(&state),
                SideEffect::PersistAllowlist => persist_allowlist(&state),
                SideEffect::SyncAllPlayers => sync_connected_players(&mut state),
                SideEffect::AllowPlayer(key) => apply_player_state(&mut state, key, true),
                SideEffect::RevokePlayer(key) => apply_player_state(&mut state, key, false),
            }
        }
        outcome.reply
    }

    fn on_damage_pre(event: Damage) -> Decision {
        let state = STATE.0.borrow();
        evaluate_damage(&state, &event)
    }

    fn on_fire(event: Shot) -> Outcome {
        let state = STATE.0.borrow();
        evaluate_shot(&state, &event)
    }

    fn on_alt_fire(event: Shot) -> Outcome {
        let state = STATE.0.borrow();
        evaluate_shot(&state, &event)
    }

    fn on_reload(_player: PlayerHandle, _weapon: String) -> Outcome {
        Outcome::Continue
    }

    fn on_pickup_touch(_player: PlayerHandle, _pickup: EntityHandle) -> Outcome {
        Outcome::Continue
    }

    fn on_player_interact(_player: PlayerHandle, _target: EntityHandle) -> Outcome {
        Outcome::Continue
    }

    fn on_join(player: PlayerHandle) {
        if !player.is_valid() {
            return;
        }
        let key = player.session_key();
        let mut state = STATE.0.borrow_mut();
        if state.mark_pending(key) {
            lock_player(&player);
        } else {
            unlock_player(&player);
        }
    }

    fn on_leave(player: PlayerHandle) {
        let key = player.session_key();
        STATE.0.borrow_mut().remove_pending(key);
    }

    fn on_spawn(target: EntityHandle) {
        if !target.is_valid() {
            return;
        }
        let key = target.session_key();
        let mut state = STATE.0.borrow_mut();
        if state.mark_pending(key) {
            #[cfg(target_arch = "wasm32")]
            for player in players::all() {
                if player.session_key() == key {
                    lock_player(&player);
                    break;
                }
            }
        }
    }

    fn on_death(_target: EntityHandle, _killer: Option<PlayerHandle>) {}
    fn on_round_start() {}
    fn on_round_end() {}
    fn on_map_change(_map_id: String) {}
    fn on_entity_update(_target: EntityHandle, _behavior: String) {}

    fn on_custom(_event: Message) -> Outcome {
        Outcome::Continue
    }

    fn on_packet(_sender: PlayerHandle, _data: Message) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use server_events::Guest;

    #[test]
    fn blocking_vs_allowing_actions_and_commands() {
        {
            let mut state = STATE.0.borrow_mut();
            *state = GateState::new();
            state.mark_pending(10);
            state.mark_pending(20);
            assert!(state.is_gated(10));
            assert!(state.is_gated(20));
        }

        // Unverified player actions are blocked while gate is enabled.
        let blocked_dmg = {
            let state = STATE.0.borrow();
            assert!(state.is_gated(10));
            // Simulate damage evaluation with a synthetic key check via GateState.
            Decision {
                flow: if state.is_gated(10) {
                    Outcome::Stop
                } else {
                    Outcome::Continue
                },
                amount: if state.is_gated(10) { 0.0 } else { 40.0 },
            }
        };
        assert_eq!(blocked_dmg.flow, Outcome::Stop);
        assert_eq!(blocked_dmg.amount, 0.0);

        // Allow player 10 via command dispatch.
        let reply = DiscordGate::on_command(
            None,
            "av_discord_allow".into(),
            alloc::vec![
                Value::Text("10".into()),
                Value::Text("111222333444555666".into()),
            ],
        );
        assert_eq!(reply, "Allowed player 10 (discord 111222333444555666)");

        {
            let state = STATE.0.borrow();
            assert!(!state.is_gated(10));
            assert!(state.is_verified(10));
            assert!(state.is_gated(20));
        }

        // Revoke player 10 and verify they become gated again.
        let revoke = DiscordGate::on_command(
            None,
            "av_discord_revoke".into(),
            alloc::vec![Value::Text("10".into())],
        );
        assert_eq!(revoke, "Revoked 1 entry for 10");
        assert!(STATE.0.borrow().is_gated(10));

        // Disable gate and verify previously gated players are allowed.
        let off = DiscordGate::on_command(
            None,
            "av_discord_gate".into(),
            alloc::vec![Value::Text("off".into())],
        );
        assert_eq!(off, "Discord gate disabled");
        assert!(!STATE.0.borrow().is_gated(10));
        assert!(!STATE.0.borrow().is_gated(20));
    }
}

//! The resources' server side, on a thread of its own (docs/SERVER-THREADS.md). It never touches the core: what players
//! did comes to it with what a handler needs to know of the core (`Given`), the players and entities of each tick are
//! copied for it (`Scripts::world`), and what scripts want done goes back as `Asks`, which the sync's thread runs on the
//! core between two datagrams. So a script that takes seconds holds the other scripts, and nothing else.
//!
//! `Scripts` is that work without the thread (the tests drive it on a core directly); `Link` is the sync's end of it.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use vimp_proto::blob;
use vimp_server::catalog::{Catalog, Clients};
use vimp_server::entities::EntityView;
use vimp_server::manager::Manager;
use vimp_server::observability::ScriptHealth;
use vimp_server::script::{Holder, Out, Runtime};
use vimp_server::{admin, devtools, features, http, world, ClientResource, Core, ScriptIn};

use crate::logging::{self, log};

/// How long TempBanPlayer bans for.
const TEMP_BAN_MINUTES: u64 = 10;

/// Something for the sync's thread to do with the core, for the scripts. `who`: the players and entities it is about
/// (0: none); it is dropped if the id of one is another's since the scripts last heard of it.
struct Ask {
    who: [u16; 2],
    /// A console listener wants it: what it logs is not for them.
    heard: bool,
    run: Box<dyn FnOnce(&mut Core) + Send>,
}

#[derive(Default)]
pub struct Asks {
    list: Vec<Ask>,
    /// Its place among those of `Scripts::sealed`, from 1.
    number: u64,
}

impl Asks {
    fn ask(&mut self, who: [u16; 2], run: impl FnOnce(&mut Core) + Send + 'static) {
        self.list.push(Ask { who, heard: false, run: Box::new(run) });
    }

    /// About no one, or about everyone.
    fn all(&mut self, run: impl FnOnce(&mut Core) + Send + 'static) {
        self.ask([0; 2], run);
    }

    fn about(&mut self, id: u16, run: impl FnOnce(&mut Core) + Send + 'static) {
        self.ask([id, 0], run);
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// `gone`: whether the player or entity of that id left since.
    pub fn run(self, core: &mut Core, gone: impl Fn(u16) -> bool) {
        for a in self.list {
            // One that left and whose id rests: the core knows what of it still counts (their last line, their ban).
            if a.who.iter().any(|&id| id != 0 && gone(id) && core.id_in_use(id)) {
                continue;
            }
            let before = core.log.len();
            (a.run)(core);
            if a.heard {
                logging::as_a_listener(|| core.log.drain(before..).for_each(|l| log(&l)));
            }
        }
    }
}

/// Something players did, with what its handling needs of the core as it was then.
pub struct Given {
    what: ScriptIn,
    with: With,
}

enum With {
    Nothing,
    /// Of a player who joined.
    Player { endpoint: String, license: Option<String>, uid: Option<u32> },
    /// Whether the player plays on the server's own PC.
    Loopback(bool),
    /// Whether the player's chat is muted.
    Muted(bool),
    /// A hit or an explosion: the server's time, where what was hit is, and it, when a vehicle.
    Hit { now: u64, at: Option<[f32; 3]>, vehicle: Option<Box<EntityView>> },
    Entity(Option<Box<EntityView>>),
}

pub fn given(core: &Core, ins: Vec<ScriptIn>) -> Vec<Given> {
    let entity = |net: u16, generation: u64| core.entity_view(net).filter(|e| e.generation == generation).map(Box::new);
    ins.into_iter()
        .map(|what| {
            let with = match &what {
                ScriptIn::Joined { id, .. } => With::Player {
                    endpoint: core.player_addr(*id).map(|a| a.to_string()).unwrap_or_default(),
                    license: core.player_license(*id).map(str::to_string),
                    uid: core.player_uid(*id),
                },
                ScriptIn::ScriptsReady { id } => With::Loopback(on_this_pc(core, *id)),
                ScriptIn::Chat { from, .. } | ScriptIn::CommandFallback { from, .. } => With::Muted(core.chat_muted(*from)),
                ScriptIn::WeaponDamage { target, .. } => With::Hit { now: core.now(), at: core.place_of_hit(*target), vehicle: None },
                ScriptIn::VehicleDamage { net, generation, .. } => {
                    With::Hit { now: core.now(), at: core.place_of_hit(*net), vehicle: entity(*net, *generation) }
                }
                ScriptIn::Explosion { .. } => With::Hit { now: core.now(), at: None, vehicle: None },
                ScriptIn::PropSet { from, prop } => With::Entity(core.foreign_holder(*from, prop).map(Box::new)),
                ScriptIn::EntityCreated { net, kind, generation, .. } if *kind == vimp_proto::ENTITY_VEHICLE => {
                    With::Entity(entity(*net, *generation))
                }
                _ => With::Nothing,
            };
            Given { what, with }
        })
        .collect()
}

fn on_this_pc(core: &Core, id: u16) -> bool {
    core.player_addr(id).is_some_and(|a| a.ip().to_canonical().is_loopback())
}

/// The ids whose player, connection or entity ends in `ins`.
fn ended(ins: &[ScriptIn]) -> impl Iterator<Item = u16> + '_ {
    ins.iter().filter_map(|i| match i {
        ScriptIn::Dropped { id, .. } | ScriptIn::ConnectingGone { id } => Some(*id),
        ScriptIn::EntityRemoved { net, .. } => Some(*net),
        _ => None,
    })
}

/// What a server without a server.cfg, so without scripts, does with what players did.
pub fn without_scripts(core: &mut Core, ins: Vec<ScriptIn>) {
    let dropped = dropped_in(ins.iter());
    for i in ins {
        match i {
            ScriptIn::ScriptsReady { id } => {
                let value = devtools::answer(None, false, on_this_pc(core, id));
                core.send_blob(id as i32, blob::KIND_CONVAR, &blob::convar(devtools::CONVAR, value));
                core.send_resources(id);
            }
            // With no scripts there are no access lists: no player may.
            ScriptIn::Command { from, .. } => core.tell(from, "Access denied: this server has no admins."),
            ScriptIn::CommandFallback { from, .. } if !dropped.contains(&from) => core.tell(from, "Unknown command."),
            ScriptIn::Resmon { from } => core.send_blob(from as i32, blob::KIND_RESMON, &blob::resmon(blob::RESMON_NO_SCRIPTS, &[])),
            ScriptIn::Devtools { from } => core.send_blob(from as i32, blob::KIND_DEVTOOLS, &[0]),
            ScriptIn::WeaponDamage { from, target, damage, weapon, life } => core.deliver_hurt(from, target, damage, weapon, life),
            ScriptIn::Chat { from, name, line } if !dropped.contains(&from) => core.deliver_chat(from, &name, &line),
            _ => {}
        }
    }
}

/// IDs can be reused within one receive batch. Events carrying a dropped ID cannot safely be
/// attributed to either connection without a generation number.
fn dropped_in<'a>(ins: impl Iterator<Item = &'a ScriptIn>) -> HashSet<u16> {
    ins.filter_map(|i| match i {
        ScriptIn::Dropped { id, .. } => Some(*id),
        _ => None,
    })
    .collect()
}

// The core may already have reused an ID before Lua sees playerDropped in this batch.
// Neither side of a callback may cross that boundary. Other events keep their usual routing.
fn dropped_callback(dropped: &HashSet<u16>, peer: i32, name: &str) -> bool {
    !dropped.is_empty()
        && (name.starts_with("__vimp_cb:req:") || name.starts_with("__vimp_cb:res:"))
        && u16::try_from(peer).is_ok_and(|id| dropped.contains(&id))
}

/// Who a state bag is about, `player:3` or `entity:3`; 0: the global one.
fn bag_owner(bag: &str) -> u16 {
    bag.split_once(':').and_then(|(_, n)| n.parse().ok()).unwrap_or(0)
}

/// One player (their id), or everyone (-1).
fn target_id(target: i32) -> u16 {
    u16::try_from(target).unwrap_or(0)
}

/// The players and entities as of a tick, for the scripts' copy of them.
pub struct World {
    /// The last `Asks` the core had done.
    done: u64,
    players: Vec<(u16, Option<[f32; 3]>, i64)>,
    entities: Vec<EntityView>,
}

impl World {
    pub fn of(core: &Core, done: u64) -> World {
        let players = core.player_ids().into_iter().map(|id| (id, core.player_pos(id), core.player_ping(id))).collect();
        World { done, players, entities: core.entity_views() }
    }
}

/// What scripts changed in their own copy of the entities, for the next line to read, and asked the core to.
enum Own {
    Gone,
    Plate(vimp_proto::Plate),
}

/// The resources' server side: the Lua runtime, and what starts and stops resources in it.
pub struct Scripts {
    pub rt: Runtime,
    pub mgr: Manager,
    /// The client side of the started resources: made ready here, sent by the core.
    pub catalog: Catalog,
    /// The players whose games run scripts, and whether each plays on this PC (vimp_dev_tools).
    ready: HashMap<u16, bool>,
    /// The players scripts muted in the chat, known here at once: a line may come right behind the mute.
    muted: HashSet<u16>,
    /// The explosions scripts cancelled: the hits they make go with them.
    canceled: world::Explosions,
    /// What the core was last told.
    features: Option<features::Features>,
    commands: Vec<String>,
    judges: bool,
    /// The number of the next `Asks`; and what they change of (entity, generation), until a `World` has it.
    next: u64,
    own: Vec<(u64, (u16, u64), Own)>,
}

/// The client side of a resource that starts or stops: its files are read, sealed and hashed here, then the core has
/// only to send them.
struct Side<'a> {
    catalog: &'a mut Catalog,
    asks: &'a mut Asks,
}

impl Clients for Side<'_> {
    fn start_client_resource(&mut self, cr: ClientResource) {
        let (cr, indexes) = self.catalog.start(cr);
        self.asks.all(move |core| core.client_resource_started(cr, indexes));
    }

    fn stop_client_resource(&mut self, name: &str) {
        if let Some(indexes) = self.catalog.stop(name) {
            let name = name.to_string();
            self.asks.all(move |core| core.client_resource_stopped(&name, indexes));
        }
    }
}

impl Scripts {
    pub fn new(rt: Runtime, mgr: Manager) -> Scripts {
        Scripts {
            rt,
            mgr,
            catalog: Catalog::default(),
            ready: HashMap::new(),
            muted: HashSet::new(),
            canceled: world::Explosions::default(),
            features: None,
            commands: Vec::new(),
            judges: false,
            next: 1,
            own: Vec::new(),
        }
    }

    /// `asks` ready to go to the core; None: nothing to do.
    fn sealed(&mut self, asks: Asks) -> Option<Asks> {
        if asks.is_empty() {
            return None;
        }
        self.next += 1;
        Some(Asks { number: self.next - 1, ..asks })
    }

    /// The optional parts (chat, player list, name tags, player blips) follow the started resources: the core is
    /// told, and the players in the replicated convar vimp_features (features.rs). `first`: also when nothing changed.
    pub fn sync_features(&mut self, asks: &mut Asks, first: bool) {
        let f = self.mgr.features();
        if self.features.replace(f) == Some(f) && !first {
            return;
        }
        let value = f.convar();
        log(&format!("features: {value} (chat, playerlist, playernames, playerblips: on while a resource of that name runs)"));
        self.rt.set_replicated(features::CONVAR, &value);
        asks.all(move |core| {
            core.set_features(f);
            core.send_blob(-1, blob::KIND_CONVAR, &blob::convar(features::CONVAR, &value));
        });
    }

    /// Tells a player whether the client's test tools work for them here (devtools.rs).
    fn send_dev_tools(&self, asks: &mut Asks, id: u16, loopback: bool) {
        let value = devtools::answer(self.rt.convar(devtools::CONVAR).as_deref(), self.rt.player_may(id, devtools::ACE), loopback);
        asks.about(id, move |core| core.send_blob(id as i32, blob::KIND_CONVAR, &blob::convar(devtools::CONVAR, value)));
    }

    /// What scripts asked for: to the console, to the core; resources to start or stop.
    pub fn outs(&mut self, asks: &mut Asks) {
        self.outs_with_dropped(asks, &HashSet::new());
    }

    pub fn outs_with_dropped(&mut self, asks: &mut Asks, dropped: &HashSet<u16>) {
        // A resource that restarts another from its onResourceStart could go on forever.
        for _ in 0..16 {
            let mut manage = Vec::new();
            for o in self.rt.take_out() {
                self.out(o, asks, dropped, &mut manage);
            }
            if manage.is_empty() {
                return;
            }
            for (verb, name) in manage {
                self.manage(asks, &verb, name.as_deref());
            }
            self.sync_features(asks, false);
        }
        log("resource commands keep asking for more: the rest is dropped");
        for o in self.rt.take_out() {
            if let Out::Print(t) = o {
                log(&t);
            }
        }
    }

    fn manage(&mut self, asks: &mut Asks, verb: &str, name: Option<&str>) {
        for l in self.mgr.run(&mut self.rt, &mut Side { catalog: &mut self.catalog, asks }, verb, name) {
            log(&l);
        }
    }

    fn out(&mut self, o: Out, asks: &mut Asks, dropped: &HashSet<u16>, manage: &mut Vec<(String, Option<String>)>) {
        match o {
            Out::Print(t) => log(&t),
            Out::ClientEvent { target, name, args } => {
                if !dropped_callback(dropped, target, &name) {
                    asks.about(target_id(target), move |core| core.trigger_client(target, &name, &args));
                }
            }
            Out::LatentClientEvent { target, name, args, rate } => {
                asks.about(target_id(target), move |core| core.trigger_client_latent(target, &name, &args, rate))
            }
            Out::State { bag, key, value } => asks.about(bag_owner(&bag), move |core| core.send_state(&bag, &key, &value)),
            // Each player has their own value of this one.
            Out::Convar { name, .. } if name == devtools::CONVAR => {
                for (&id, &loopback) in &self.ready {
                    self.send_dev_tools(asks, id, loopback);
                }
            }
            Out::Convar { name, value } => asks.all(move |core| core.send_blob(-1, blob::KIND_CONVAR, &blob::convar(&name, &value))),
            Out::Connect { id, verdict } => asks.about(id, move |core| core.connecting(id, verdict)),
            Out::Chat { target, line } => asks.about(target_id(target), move |core| match u16::try_from(target) {
                Ok(id) => core.tell(id, &line),
                Err(_) => core.say(&line),
            }),
            Out::RateLimit { name, value } => asks.all(move |core| {
                core.limits.set_convar(&name, &value);
            }),
            Out::World { name, value } => asks.all(move |core| {
                core.world_convar(&name, &value);
            }),
            Out::ShownName { id, name } => asks.about(id, move |core| {
                core.set_shown_name(id, &name);
            }),
            Out::Drop { id, reason } => asks.about(id, move |core| {
                let shown = if reason.trim().is_empty() { "Kicked by the server." } else { reason.trim() };
                core.put_out(id, "kicked from the server", shown, &format!("dropped: {reason}"));
            }),
            // Theirs even if they left since; the answer only to them.
            Out::Admin { words, by, src, allowed } => asks.all(move |core| {
                let lines = match allowed {
                    true => admin::run_from(core, &words, &by, src),
                    false => vec![format!("Access denied for command {}.", words[0].to_ascii_lowercase())],
                };
                for line in lines {
                    if src != 0 && core.player_name(src) == Some(by.as_str()) {
                        core.tell(src, &line);
                    }
                    core.log.push(line);
                }
            }),
            Out::TempBan { id, reason, by } => asks.about(id, move |core| {
                if let Some((_, Err(e))) = core.ban_player(id, Some(TEMP_BAN_MINUTES), &reason, &by) {
                    core.log.push(e);
                }
            }),
            Out::VoiceMuted { id, muted } => asks.about(id, move |core| core.set_voice_muted(id, muted)),
            Out::ChatMuted { id, muted, actor } => {
                let here = !dropped.contains(&id);
                let actor_left = actor.is_some_and(|src| dropped.contains(&src));
                // Decided here, not by the core: both must agree on who is muted.
                if here && !actor_left {
                    if muted {
                        self.muted.insert(id);
                    } else {
                        self.muted.remove(&id);
                    }
                }
                asks.about(id, move |core| mute_chat(core, id, muted, actor, here, actor_left));
            }
            Out::Pvp { id, line } => asks.about(id, move |core| core.pvp_command(id, &line)),
            Out::GlobalBlips { on } => asks.all(move |core| core.set_global_blips(on)),
            Out::Spectate { id, target } => asks.ask([id, target], move |core| {
                if !core.spectate(id, (target != 0).then_some(target)) {
                    core.log.push(format!("VimpSpectate: player {id} cannot watch {target}: one of them is not here, or they are the same"));
                }
            }),
            Out::PlayerCullingRadius { id, metres } => asks.about(id, move |core| {
                core.set_player_culling_radius(id, metres);
            }),
            Out::EntityCullingRadius { net, metres } => asks.about(net, move |core| {
                core.set_entity_distance_culling_radius(net, metres);
            }),
            Out::PlayerBucket { id, bucket } => asks.about(id, move |core| {
                if !core.set_player_routing_bucket(id, bucket) {
                    core.log.push(format!("SetPlayerRoutingBucket: no player {id}"));
                }
            }),
            Out::EntityBucket { net, bucket } => asks.about(net, move |core| {
                if !core.set_entity_routing_bucket(net, bucket) {
                    core.log.push(format!("SetEntityRoutingBucket: no entity {net}"));
                }
            }),
            Out::VehiclePlate { net, generation, plate } => {
                self.own.push((self.next, (net, generation), Own::Plate(plate)));
                asks.all(move |core| {
                if !core.entity_view(net).is_some_and(|e| e.generation == generation) || !core.set_vehicle_plate(net, plate.text()) {
                    core.log.push(format!("SetVehicleNumberPlateText: vehicle {net} no longer exists"));
                }
                })
            }
            Out::VehicleParts { net, generation, items, emptied } => asks.all(move |core| {
                if !core.entity_view(net).is_some_and(|e| e.generation == generation) || !core.fit_vehicle_parts(net, items, emptied) {
                    core.log.push(format!("SetVehicleTuningParts: vehicle {net} no longer exists"));
                }
            }),
            Out::DeleteEntity { net, generation } => {
                self.own.push((self.next, (net, generation), Own::Gone));
                asks.all(move |core| {
                if !core.delete_entity(net, generation) {
                    core.log.push(format!("DeleteEntity: entity {net} no longer exists"));
                }
                })
            }
            Out::AllowTeleport { id, ms } => {
                let here = !dropped.contains(&id);
                asks.about(id, move |core| {
                    if !here || !core.allow_player_teleport(id, ms) {
                        core.log.push(format!("VimpAllowTeleport: player {id} disconnected before the request was applied"));
                    }
                })
            }
            Out::Resource { verb, name } => manage.push((verb, name)),
        }
    }

    /// What players did, in order. `send` gets what the scripts want of it after each, so that one slow handler does
    /// not hold what those before it said.
    pub fn take(&mut self, all: Vec<Given>, send: &mut dyn FnMut(Asks)) {
        let dropped = dropped_in(all.iter().map(|g| &g.what));
        let mut asks = Asks::default();
        for g in all {
            self.one(g, &dropped, &mut asks);
            self.outs_with_dropped(&mut asks, &dropped);
            if let Some(a) = self.sealed(std::mem::take(&mut asks)) {
                send(a);
            }
        }
    }

    fn one(&mut self, Given { what, with }: Given, dropped: &HashSet<u16>, asks: &mut Asks) {
        let rt = &mut self.rt;
        match what {
            ScriptIn::Connecting { id, name, endpoint, license, discord_pass, last_seen } => {
                rt.player_connecting_with_activity(id, &name, &endpoint, license.as_deref(), discord_pass, last_seen)
            }
            ScriptIn::CardAnswer { id, card, json } => rt.card_answer(id, card, &json),
            ScriptIn::ConnectingGone { id } => rt.connecting_gone(id),
            ScriptIn::Joined { id, name, old, last_seen } => {
                let With::Player { endpoint, license, uid } = with else { return };
                self.muted.remove(&id);
                rt.set_player_uid(id, uid);
                rt.player_joined_with_activity(old, id, &name, &endpoint, license.as_deref(), last_seen);
            }
            ScriptIn::Dropped { id, reason } => {
                self.ready.remove(&id);
                self.muted.remove(&id);
                rt.player_dropped(id, &reason);
            }
            ScriptIn::ScriptsReady { id } => {
                let loopback = matches!(with, With::Loopback(true));
                self.ready.insert(id, loopback);
                let convars: Vec<_> = rt.replicated_convars().into_iter().filter(|(n, _)| n != devtools::CONVAR).collect();
                asks.about(id, move |core| {
                    for (n, v) in convars {
                        core.send_blob(id as i32, blob::KIND_CONVAR, &blob::convar(&n, &v));
                    }
                });
                self.send_dev_tools(asks, id, loopback);
                // An entity's bag comes when the entity comes into range (EntitySeen).
                let bags: Vec<_> = self.rt.replicated_state().into_iter().filter(|(bag, ..)| !bag.starts_with("entity:")).collect();
                asks.about(id, move |core| {
                    for (bag, key, value) in bags {
                        core.send_blob(id as i32, blob::KIND_STATE, &blob::state(&bag, &key, &value));
                    }
                    core.send_resources(id);
                });
            }
            ScriptIn::Event { from, name, args } => {
                if !dropped_callback(dropped, i32::from(from), &name) {
                    rt.net_event(from, &name, &args);
                }
            }
            ScriptIn::State { from, bag, key, value } => rt.client_state(from, &bag, &key, value),
            ScriptIn::Command { from, line } => {
                rt.command(&line, from);
            }
            ScriptIn::Devtools { from } => {
                let may = rt.player_may(from, "vimp.nui_devtools");
                asks.about(from, move |core| core.send_blob(from as i32, blob::KIND_DEVTOOLS, &[may as u8]));
            }
            ScriptIn::Resmon { from } => {
                let body = if rt.player_may(from, "command.resmon") {
                    blob::resmon(blob::RESMON_OK, &rt.resmon())
                } else {
                    blob::resmon(blob::RESMON_DENIED, &[])
                };
                asks.about(from, move |core| core.send_blob(from as i32, blob::KIND_RESMON, &body));
            }
            ScriptIn::WeaponDamage { from, target, damage, weapon, life } => {
                let gone = matches!(&with, With::Hit { now, at: Some(at), .. } if self.canceled.was_canceled(*now, from, *at));
                if gone || rt.weapon_damage_event(from, target, damage, weapon) {
                    asks.all(|core| core.hurt_canceled());
                } else {
                    asks.ask([from, target], move |core| core.deliver_hurt(from, target, damage, weapon, life));
                }
            }
            ScriptIn::Explosion { from, t, data } => {
                if rt.explosion_event(from, &data) {
                    if let (With::Hit { now, .. }, Some((at, _, _))) = (with, vimp_proto::read_explosion(&data)) {
                        self.canceled.cancel(now, from, at);
                    }
                    asks.about(from, move |core| core.explosion_canceled(from, &data));
                } else {
                    asks.about(from, move |core| core.tell_explosion(from, t, data));
                }
            }
            ScriptIn::VehicleDamage { from, net, generation, hit } => {
                let With::Hit { now, at, vehicle: Some(e) } = with else { return };
                let gone = at.is_some_and(|at| self.canceled.was_canceled(now, from, at));
                if gone || rt.vehicle_damage_event(from, &e, &hit) {
                    asks.all(|core| core.hurt_canceled());
                } else {
                    asks.about(from, move |core| core.deliver_veh_hit(from, net, generation, hit));
                }
            }
            ScriptIn::PropSet { from, prop } => {
                if dropped.contains(&from) {
                    return;
                }
                match with {
                    With::Entity(Some(target)) if rt.prop_attach_event(from, &prop, &target) => {
                        asks.about(from, move |core| core.prop_refused(from, prop.id))
                    }
                    _ => asks.about(from, move |core| core.prop_set(from, prop)),
                }
            }
            ScriptIn::PropGone { from, id } if !dropped.contains(&from) => asks.about(from, move |core| core.prop_gone((from, id))),
            ScriptIn::PropGone { .. } => {}
            ScriptIn::CommandFallback { from, line } => {
                if dropped.contains(&from) || self.refuses_chat(from, &with, asks) {
                    return;
                }
                // A stale command list can route a known command here. Use the live, ACE-checked registry first.
                let cmd = line.trim_start_matches('/').trim_start();
                if !self.rt.command(cmd, from) && !self.rt.command_fallback(from, cmd) {
                    asks.about(from, move |core| core.tell(from, "Unknown command."));
                }
            }
            ScriptIn::Chat { from, name, line } => {
                if dropped.contains(&from) || self.refuses_chat(from, &with, asks) {
                    return;
                }
                if !self.rt.chat_message_event(from, &name, &line) {
                    asks.about(from, move |core| core.deliver_chat(from, &name, &line));
                }
            }
            ScriptIn::PlayerScope { for_player, other, entered } => rt.player_scope(for_player, other, entered),
            ScriptIn::WeaponDropped { drop, by, weapon, ammo, pos } => rt.weapon_dropped(drop, by, weapon, ammo, pos),
            ScriptIn::WeaponDropGone { drop, by } => rt.weapon_drop_gone(drop, by),
            ScriptIn::PlayerWeapon { id, weapon } => rt.player_weapon(id, weapon),
            ScriptIn::Model { net, owner, kind, model, was } => rt.entity_model(net, owner, kind, model, was),
            ScriptIn::VehicleParts { net, parts } => rt.vehicle_parts(net, parts),
            ScriptIn::EntityCreated { net, owner, kind, .. } => {
                if let With::Entity(Some(vehicle)) = with {
                    rt.sync_new_vehicle(*vehicle);
                }
                rt.entity_created(net, owner, kind);
            }
            ScriptIn::EntityRemoved { net, owner, kind, reason } => rt.entity_removed(net, owner, kind, reason),
            ScriptIn::EntitySeen { for_player, net } => {
                let bag = rt.replicated_bag(&format!("entity:{net}"));
                if !bag.is_empty() {
                    asks.ask([for_player, net], move |core| {
                        for (key, value) in bag {
                            core.send_entity_state_snapshot(for_player, net, &key, &value);
                        }
                    });
                }
            }
            ScriptIn::Life { id, dead, killer, weapon } => rt.player_life(id, dead, killer, weapon),
            ScriptIn::MoveSuspicious { id, speed, from, to } => rt.player_move_suspicious(id, speed, from, to),
        }
    }

    /// Whether a chat line of a muted player goes no further; they are told.
    fn refuses_chat(&self, from: u16, with: &With, asks: &mut Asks) -> bool {
        let muted = matches!(with, With::Muted(true)) || self.muted.contains(&from);
        if muted {
            asks.about(from, move |core| core.tell_chat_muted(from));
        }
        muted
    }

    /// One tick of the scripts, with the world as the sync's tick left it.
    pub fn tick(&mut self, world: World, asks: &mut Asks) {
        for (id, pos, ping) in world.players {
            self.rt.set_player_pos(id, pos);
            self.rt.set_player_ping(id, ping);
        }
        // What they changed since this copy was made is not undone by it.
        self.own.retain(|(number, ..)| *number > world.done);
        let mut entities = world.entities;
        for (_, of, own) in &self.own {
            let Some(at) = entities.iter().position(|e| (e.net, e.generation) == *of) else { continue };
            match own {
                Own::Gone => drop(entities.remove(at)),
                Own::Plate(p) => entities[at].plate = Some(*p),
            }
        }
        self.rt.sync_entities(entities);
        self.rt.tick();
        self.outs(asks);
        self.tell_registered(asks);
    }

    /// The commands scripts registered, and whether one judges damage, when that changed.
    fn tell_registered(&mut self, asks: &mut Asks) {
        let mut commands = self.rt.command_names();
        commands.sort_unstable();
        if commands != self.commands {
            self.commands = commands.clone();
            asks.all(move |core| core.set_script_commands(commands));
        }
        let judges = self.rt.judges_damage();
        if judges != self.judges {
            self.judges = judges;
            asks.all(move |core| core.damage_judged = judges);
        }
    }

    /// A line typed in the server's window.
    fn console(&mut self, line: &str, profiles: &std::path::Path, asks: &mut Asks) {
        // "resmon": what each resource's Lua takes (the F8 console shows the same to its admins).
        if line.eq_ignore_ascii_case("resmon") {
            return resmon_lines(&self.rt.resmon()).iter().for_each(|l| log(l));
        }
        // "profiler": records what every resource's scripts run (docs/CONSOLE.md).
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.first().is_some_and(|w| w.eq_ignore_ascii_case("profiler")) {
            return self.rt.profiler_command(&words, profiles).iter().for_each(|l| log(l));
        }
        if !self.rt.command(line, 0) && !self.rt.rcon_command(line) {
            log(&format!("unknown command: {line}"));
        }
        self.outs(asks);
    }

    /// What comes round between two events: the JavaScript and C# hosts, the console's listeners, vimp_autoreload.
    fn round(&mut self, asks: &mut Asks) {
        if self.rt.pump() {
            self.outs(asks);
        }
        // What the listeners themselves wrote is kept for GetConsoleBuffer, but not given to them again.
        let (heard, lines): (Vec<_>, Vec<_>) = logging::take_lines_for_scripts().into_iter().partition(|l| l.1);
        for (lines, deliver) in [(heard, false), (lines, true)] {
            if !lines.is_empty() {
                let mut theirs = Asks::default();
                logging::as_a_listener(|| {
                    self.rt.console_lines(lines.into_iter().map(|l| l.0).collect(), deliver);
                    self.outs(&mut theirs);
                });
                asks.list.extend(theirs.list.into_iter().map(|a| Ask { heard: true, ..a }));
            }
        }
        let lines = self.mgr.poll(&mut self.rt, &mut Side { catalog: &mut self.catalog, asks }, Instant::now());
        lines.iter().for_each(|l| log(l));
        if !lines.is_empty() {
            self.outs(asks);
            self.sync_features(asks, false);
        }
    }

    /// Stops every resource, the last started first, as their dependencies need them.
    fn stop_all(&mut self, asks: &mut Asks) {
        for name in self.rt.resource_names().into_iter().rev() {
            // A dependent may already have gone with one.
            if self.rt.resource_names().contains(&name) {
                self.manage(asks, "stop", Some(&name));
                self.outs(asks);
            }
        }
    }

    pub fn info(&self, public: &[(String, String)]) -> Info {
        Info {
            resources: self.rt.resource_names(),
            vars: self.rt.browser_vars(public),
            handlers: self.rt.http_handlers(),
            command_fallback: self.rt.has_command_fallback(),
            health: self.rt.observability_metrics(),
        }
    }
}

fn mute_chat(core: &mut Core, id: u16, muted: bool, actor: Option<u16>, here: bool, actor_left: bool) {
    if actor_left {
        core.log.push(format!("chat moderation: actor disconnected before request for player {id}"));
    } else if !here || !core.set_chat_muted(id, muted) {
        let error = format!("chat moderation: player {id} disconnected before the request was applied");
        if let Some(src) = actor.filter(|src| *src != 0) {
            core.tell(src, &error);
        }
        core.log.push(error);
    } else if let Some(src) = actor {
        let action = if muted { "muted" } else { "unmuted" };
        core.log.push(format!("chat moderation: actor={src} target={id} action={action}"));
        if src != 0 {
            core.tell(src, &format!("[admin] {action} chat for player {id}"));
        }
        core.tell(id, &format!("[admin] your chat was {action} by an administrator"));
    }
}

/// The console's `resmon`: one line per resource, the busiest first.
pub fn resmon_lines(rows: &[blob::ResUsage]) -> Vec<String> {
    let mut rows = rows.to_vec();
    rows.sort_by(|a, b| b.ms_per_s.total_cmp(&a.ms_per_s));
    let mut out = vec![format!("{:<28} {:>9} {:>9} {:>10}", "resource", "ms/s", "peak ms", "memory")];
    for r in &rows {
        out.push(format!("{:<28} {:>9.2} {:>9.2} {:>7} KiB", r.name, r.ms_per_s, r.peak_ms, r.mem_kb));
    }
    let (ms, kb): (f32, u64) = rows.iter().fold((0.0, 0), |(m, k), r| (m + r.ms_per_s, k + r.mem_kb as u64));
    out.push(format!("{} resource(s): {ms:.2} ms of every second, {kb} KiB of Lua", rows.len()));
    out
}

/// What the web pages and the health endpoint say of the scripts.
#[derive(Clone, Default)]
pub struct Info {
    pub resources: Vec<String>,
    pub vars: Vec<(String, String)>,
    pub handlers: Vec<String>,
    pub command_fallback: bool,
    pub health: ScriptHealth,
}

pub enum ToScripts {
    /// What players did, and its number.
    Players(u64, Vec<Given>),
    Tick(World),
    Console(String),
    Http(http::Incoming),
    HttpCanceled(u64),
    /// Stop every resource and end.
    Stop,
}

/// What the scripts want of the core. `seen`: the last `ToScripts::Players` they had when they said it.
pub struct FromScripts {
    seen: u64,
    asks: Asks,
    /// The resources are stopped: the last word.
    pub stopped: bool,
}

/// What both ends see.
#[derive(Default)]
struct Shared {
    /// When what the scripts do now began (`Link::clock`, in ms, plus 1); 0: they wait.
    busy_since: AtomicU64,
    /// A tick is on its way: the next one waits for it, so ticks do not pile up behind a slow script.
    tick_waits: AtomicBool,
    /// Events on their way.
    waiting: AtomicUsize,
    info: Mutex<Arc<Info>>,
}

/// Events that wait for the scripts at most; past it, what players' scripts, chat and commands say is lost.
const EVENTS_MAX: usize = 100_000;
/// The scripts' thread looks at the JavaScript and C# hosts at least this often.
const ROUND: Duration = Duration::from_millis(5);
/// How old `Info` gets while the scripts work.
const INFO_EVERY: Duration = Duration::from_millis(100);
/// A script calls exports, which call others: as much room as a program's first thread has on Linux, and more.
const STACK: usize = 16 << 20;

/// The sync's end of the scripts' thread. Nothing here waits for it.
pub struct Link {
    to: Sender<ToScripts>,
    shared: Arc<Shared>,
    holder: Holder,
    clock: Instant,
    sent: u64,
    /// The ids that ended, and in which `ToScripts::Players` the scripts are told: what they ask about one before they
    /// know is dropped.
    ended: HashMap<u16, u64>,
    /// The last `Asks` done.
    done: u64,
    lost: u64,
    watch: Watch,
}

/// The script that holds the thread: since when (`Shared::busy_since`), and when it is next spoken of.
#[derive(Default)]
struct Watch {
    since: u64,
    say_at: u64,
    who: String,
}

/// A script that has not come back for this long is named in the console, and again each time it has been five times
/// longer.
const HELD_MS: u64 = 1_000;

pub struct Start {
    pub clock: Instant,
    pub public: Vec<(String, String)>,
    /// Where `profiler` saves.
    pub profiles: PathBuf,
    pub inbox: Receiver<ToScripts>,
}

impl Link {
    /// Starts the thread. `back` gives what the scripts want to the sync's thread, `replies` theirs to HTTP requests.
    pub fn start(
        scripts: Scripts,
        to: Sender<ToScripts>,
        start: Start,
        back: impl Fn(FromScripts) + Send + 'static,
        replies: Sender<Vec<http::Reply>>,
    ) -> std::io::Result<Link> {
        let shared = Arc::new(Shared::default());
        *shared.info.lock().unwrap() = Arc::new(scripts.info(&start.public));
        let link = Link {
            to,
            shared: shared.clone(),
            holder: scripts.rt.holder(),
            clock: start.clock,
            sent: 0,
            ended: HashMap::new(),
            done: 0,
            lost: 0,
            watch: Watch::default(),
        };
        std::thread::Builder::new().name("scripts".into()).stack_size(STACK).spawn(move || {
            let run = std::panic::AssertUnwindSafe(|| run(scripts, start, &shared, back, replies));
            // A server whose scripts are gone looks alive and is not: it ends, for what watches it to start it again.
            if std::panic::catch_unwind(run).is_err() {
                log("scripts: their thread failed: stopping");
                logging::exit(101);
            }
        })?;
        Ok(link)
    }

    /// What players did since the last call, to the scripts.
    pub fn players(&mut self, core: &mut Core) {
        let ins = core.take_script_in();
        if ins.is_empty() {
            return;
        }
        self.sent += 1;
        self.ended.extend(ended(&ins).map(|id| (id, self.sent)));
        let mut all = given(core, ins);
        if self.shared.waiting.load(Relaxed) > EVENTS_MAX {
            let n = all.len();
            all.retain(|g| {
                !matches!(
                    g.what,
                    ScriptIn::Event { .. }
                        | ScriptIn::State { .. }
                        | ScriptIn::Chat { .. }
                        | ScriptIn::Command { .. }
                        | ScriptIn::CommandFallback { .. }
                        | ScriptIn::Resmon { .. }
                        | ScriptIn::Devtools { .. }
                )
            });
            self.lost += (n - all.len()) as u64;
        }
        self.shared.waiting.fetch_add(all.len(), Relaxed);
        let _ = self.to.send(ToScripts::Players(self.sent, all));
    }

    /// After a tick of the core.
    pub fn tick(&mut self, core: &Core) {
        if !self.shared.tick_waits.swap(true, Relaxed) {
            let _ = self.to.send(ToScripts::Tick(World::of(core, self.done)));
        }
    }

    pub fn console(&self, line: String) {
        let _ = self.to.send(ToScripts::Console(line));
    }

    pub fn stop(&self) {
        let _ = self.to.send(ToScripts::Stop);
    }

    /// Does what the scripts want of the core.
    pub fn apply(&mut self, core: &mut Core, from: FromScripts) {
        self.done = self.done.max(from.asks.number);
        let ended = &self.ended;
        from.asks.run(core, |id| ended.get(&id).is_some_and(|&told| told > from.seen));
        self.ended.retain(|_, told| *told > from.seen);
    }

    pub fn info(&self) -> Arc<Info> {
        self.shared.info.lock().unwrap().clone()
    }

    pub fn shared_info(&self) -> impl Fn() -> Arc<Info> + Send + 'static {
        let shared = self.shared.clone();
        move || shared.info.lock().unwrap().clone()
    }

    /// Which script has held the thread for long, and for how long (ms).
    pub fn held(&self) -> Option<(&str, u64)> {
        (self.watch.since != 0).then(|| (self.watch.who.as_str(), (self.clock.elapsed().as_millis() as u64 + 1).saturating_sub(self.watch.since)))
    }

    /// Each tick: a line for the console when a script holds the thread for long, or lets it go.
    pub fn watch(&mut self) -> Option<String> {
        let now = self.clock.elapsed().as_millis() as u64 + 1;
        let since = self.shared.busy_since.load(Relaxed);
        if self.watch.since != 0 && self.watch.since != since {
            let line = format!("scripts: {} let go after {:.1} s", self.watch.who, now.saturating_sub(self.watch.since) as f64 / 1000.0);
            self.watch = Watch::default();
            return Some(line);
        }
        let held = now.saturating_sub(since);
        if since == 0 || held < HELD_MS || held < self.watch.say_at {
            return None;
        }
        self.watch = Watch {
            since,
            say_at: held * 5,
            who: self.holder.name().map_or_else(|| "something".into(), |n| format!("\"{n}\"")),
        };
        let lost = if self.lost > 0 { format!("; {} events of players lost so far, too many wait", self.lost) } else { String::new() };
        Some(format!(
            "scripts: {} has held the scripts for {:.1} s: every resource waits, and with them joins, chat and damage; the players' sync and voice go on{lost}",
            self.watch.who,
            held as f64 / 1000.0
        ))
    }
}

fn run(mut s: Scripts, start: Start, shared: &Shared, back: impl Fn(FromScripts), replies: Sender<Vec<http::Reply>>) {
    let mut seen = 0;
    let mut info_at = Instant::now();
    let send = |seen: u64, asks: Option<Asks>| {
        if let Some(asks) = asks {
            back(FromScripts { seen, asks, stopped: false });
        }
    };
    let begins = || shared.busy_since.store(start.clock.elapsed().as_millis() as u64 + 1, Relaxed);
    loop {
        let mut next = match start.inbox.recv_timeout(ROUND) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Those already waiting too, but not for ever.
        let mut left = 64;
        while let Some(m) = next.take() {
            begins();
            let mut asks = Asks::default();
            match m {
                ToScripts::Players(n, all) => {
                    seen = n;
                    let count = all.len();
                    s.take(all, &mut |asks| {
                        send(n, Some(asks));
                        begins();
                    });
                    shared.waiting.fetch_sub(count, Relaxed);
                }
                ToScripts::Tick(world) => {
                    shared.tick_waits.store(false, Relaxed);
                    s.tick(world, &mut asks);
                }
                ToScripts::Console(line) => s.console(&line, &start.profiles, &mut asks),
                ToScripts::Http(r) => {
                    let token = r.token;
                    if !s.rt.http_request(r) {
                        let _ = replies.send(vec![http::Reply::Fail { token, status: 404 }]);
                    }
                    s.outs(&mut asks);
                }
                ToScripts::HttpCanceled(token) => {
                    s.rt.http_cancel(token);
                    s.outs(&mut asks);
                }
                ToScripts::Stop => {
                    s.stop_all(&mut asks);
                    let _ = replies.send(s.rt.take_http_replies());
                    // The database closes, and the JavaScript and C# hosts end.
                    drop(s);
                    return back(FromScripts { seen, asks, stopped: true });
                }
            }
            let asks = s.sealed(asks);
            send(seen, asks);
            left -= 1;
            if left > 0 {
                next = start.inbox.try_recv().ok();
            }
        }
        begins();
        let mut asks = Asks::default();
        s.round(&mut asks);
        let asks = s.sealed(asks);
        send(seen, asks);
        let r = s.rt.take_http_replies();
        if !r.is_empty() {
            let _ = replies.send(r);
        }
        if info_at.elapsed() >= INFO_EVERY {
            info_at = Instant::now();
            let info = Arc::new(s.info(&start.public));
            *shared.info.lock().unwrap() = info;
        }
        shared.busy_since.store(0, Relaxed);
    }
}

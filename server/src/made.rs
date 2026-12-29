//! Vehicles and people a server script makes (CreateVehicle, CreatePed on the server).
//!
//! The entity is the server's (owner 0) from the start: every player in range makes their copy of it, as of a vehicle the
//! server keeps, and a vehicle goes to whoever comes near it or gets in. Nothing on the wire is new. It stays until a
//! script deletes it or its resource stops, whoever comes and goes meanwhile.
//!
//! A script gets the network id at once, while the core makes the entity when the script has returned. So the ids are
//! lent to the script runtime beforehand (`Core::lend_script_ids`), from a block at the top of the range: players and
//! their entities still count from 1.

use super::{deferral, entities::EntityView, removal, Core, Entity, ScriptIn, ID_RESTS_MS};
use std::collections::{BTreeMap, VecDeque};
use vimp_proto::{Pose, ENTITY_PED, ENTITY_VEHICLE, NODE_APPEARANCE, NODE_HEALTH};

/// How many ids are for what scripts make, the ones still resting after their entity went counted: a resource that
/// restarts makes its entities again before the old ones have rested.
pub const SCRIPT_IDS: u16 = 4096;
const PED_HEALTH: i16 = 200;

/// What a script asked for, under an id that was lent to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NewEntity {
    pub net: u16,
    pub generation: u64,
    /// ENTITY_VEHICLE or ENTITY_PED.
    pub kind: u8,
    /// The game's 64-bit key of the model. The server has no list of them: a wrong one is made by no game.
    pub model: u64,
    pub pos: [f32; 3],
    /// Radians.
    pub heading: f32,
}

impl NewEntity {
    /// As scripts read it until the core has made it.
    pub fn view(&self) -> EntityView {
        EntityView {
            net: self.net,
            generation: self.generation,
            kind: self.kind,
            model: self.model,
            pos: Some(self.pos),
            heading: self.heading,
            health: if self.kind == ENTITY_PED { PED_HEALTH } else { 0 },
            state: (self.kind == ENTITY_VEHICLE).then_some(vimp_proto::VehState::UNSAID),
            ..EntityView::default()
        }
    }
}

/// The ids no entity has and the script runtime was not lent, each with the time from which it may be.
#[derive(Default)]
pub(super) struct ScriptIds {
    lending: bool,
    free: VecDeque<(u16, u64)>,
}

impl ScriptIds {
    /// The highest id for everything else.
    pub(super) fn last_other(&self) -> u16 {
        deferral::TEMP_IDS - 1 - if self.lending { SCRIPT_IDS } else { 0 }
    }

    pub(super) fn given_back(&mut self, net: u16, now: u64) {
        if self.lending && net > self.last_other() && net < deferral::TEMP_IDS {
            self.free.push_back((net, now + ID_RESTS_MS));
        }
    }
}

impl Core {
    /// Ids for the script runtime, each with the generation its entity will have. Call it before the resources start,
    /// then every tick: it gives each id once, and again when its entity is gone and it has rested.
    pub fn lend_script_ids(&mut self) -> Vec<(u16, u64)> {
        if !self.script_ids.lending {
            self.script_ids.lending = true;
            let block = self.script_ids.last_other() + 1..deferral::TEMP_IDS;
            let free = block.rev().filter(|id| !self.entities.contains_key(id) && !self.players.contains_key(id));
            self.script_ids.free = free.map(|id| (id, 0)).collect();
        }
        let mut lent = Vec::new();
        while let Some((net, _)) = self.script_ids.free.pop_front_if(|(_, from)| *from <= self.now) {
            self.next_generation = self.next_generation.wrapping_add(1);
            lent.push((net, self.next_generation));
        }
        lent
    }

    /// Makes what `resource` asked for. False: that id is taken, or it is nothing a script may make.
    pub fn create_entity(&mut self, resource: &str, new: &NewEntity) -> bool {
        let known = new.kind == ENTITY_VEHICLE || new.kind == ENTITY_PED;
        if !known || self.entities.contains_key(&new.net) || self.players.contains_key(&new.net) {
            return false;
        }
        let mut nodes = BTreeMap::from([(NODE_APPEARANCE, (1, vimp_proto::appearance(new.model, 0)))]);
        if new.kind == ENTITY_PED {
            nodes.insert(NODE_HEALTH, (1, vimp_proto::health(PED_HEALTH, false)));
        }
        let mut e = Entity::new(new.generation, 0, new.kind, nodes);
        e.pose = Some((self.now as u32, Pose { pos: new.pos, heading: new.heading, ..Pose::default() }));
        e.last_pose_at = Some(self.now);
        e.made_by = Some(resource.into());
        self.entities.insert(new.net, e);
        self.script_in.push(ScriptIn::EntityCreated { net: new.net, owner: 0, kind: new.kind, generation: new.generation });
        true
    }

    /// Puts an entity no player's game runs somewhere else, or turns it. False: it is gone, or someone's by now.
    pub fn place_entity(&mut self, net: u16, generation: u64, pos: Option<[f32; 3]>, heading: Option<f32>) -> bool {
        let now = self.now;
        let Some(e) = self.entities.get_mut(&net).filter(|e| e.generation == generation && e.owner == 0) else { return false };
        let Some((t, pose)) = &mut e.pose else { return false };
        // Later than the last one, or the players' games take it for an old one.
        let next = t.wrapping_add(1);
        *t = if (now as u32).wrapping_sub(next) as i32 > 0 { now as u32 } else { next };
        pose.pos = pos.unwrap_or(pose.pos);
        pose.heading = heading.unwrap_or(pose.heading);
        pose.vel = [0.0; 3];
        e.last_pose_at = Some(now);
        true
    }

    /// `resource` stopped: what it made goes with it, but not a vehicle someone sits in, which is an ordinary one from now.
    pub fn script_stopped(&mut self, resource: &str) {
        let (mut gone, mut kept) = (Vec::new(), 0);
        for (&net, e) in self.entities.iter_mut().filter(|(_, e)| e.made_by.as_deref() == Some(resource)) {
            if e.kind == ENTITY_VEHICLE && !e.seats.is_empty() {
                e.made_by = None;
                e.kept_since = (e.owner == 0).then_some(self.now);
                kept += 1;
            } else {
                gone.push(net);
            }
        }
        if gone.is_empty() && kept == 0 {
            return;
        }
        self.log.push(format!("{resource} stopped: {} of its entities removed, {kept} with someone in it stay", gone.len()));
        for net in gone {
            self.take_away(net, removal::STOPPED);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, HANDOVER_MS};
    use std::net::SocketAddr;
    use vimp_proto::{blob, Item, Msg, VERSION};

    const CAR: u64 = 0xAB8A_9425_D879_B1C4;

    fn new(ids: &mut Vec<(u16, u64)>, kind: u8, x: f32) -> NewEntity {
        let (net, generation) = ids.remove(0);
        NewEntity { net, generation, kind, model: CAR, pos: [x, 0.0, 30.0], heading: 1.5 }
    }

    /// A player at `x`, who takes vehicles and shared people.
    fn join(core: &mut Core, port: u16, x: f32) -> u16 {
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        let now = core.now;
        core.on_datagram(addr, &Msg::Hello { version: VERSION, name: format!("P{port}") }.encode(), now);
        let id = core.by_addr[&addr];
        for kind in [blob::KIND_HELLO_VEHICLES, blob::KIND_HELLO_NPCS] {
            core.on_item(id, Item::Blob { kind, more: false, data: vec![] });
        }
        core.entities.get_mut(&id).unwrap().pose = Some((now as u32, Pose { pos: [x, 0.0, 30.0], ..Pose::default() }));
        id
    }

    fn run(core: &mut Core, ms: u64) {
        let end = core.now + ms;
        while core.now < end {
            let now = core.now + 50;
            for p in core.players.values_mut() {
                p.last_seen.touch(now);
            }
            core.step(now);
        }
    }

    #[test]
    fn script_ids_are_apart_from_the_players_and_lent_once() {
        let mut core = Core::new(Config::default());
        assert_eq!(core.script_ids.last_other(), deferral::TEMP_IDS - 1, "none is set aside before a script runtime asks");
        let mut ids = core.lend_script_ids();
        assert_eq!((ids.len(), ids[0].0), (SCRIPT_IDS as usize, deferral::TEMP_IDS - 1));
        assert!(core.lend_script_ids().is_empty());
        assert_eq!(join(&mut core, 1, 0.0), 1, "players still count from 1");
        core.next_id = core.script_ids.last_other();
        assert_eq!(core.free_id().0, 2, "the count comes round before the scripts' ids");

        let car = new(&mut ids, ENTITY_VEHICLE, 5.0);
        assert!(core.create_entity("garage", &car));
        assert!(!core.create_entity("garage", &car), "the id is taken");
        assert!(core.delete_entity(car.net, car.generation));
        assert!(core.lend_script_ids().is_empty(), "it rests first");
        run(&mut core, ID_RESTS_MS + 50);
        let again = core.lend_script_ids();
        assert_eq!(again.len(), 1);
        assert!(again[0].0 == car.net && again[0].1 != car.generation, "then it is lent again, as another entity's");
    }

    #[test]
    fn a_vehicle_waits_for_no_one_and_goes_to_who_comes_near() {
        let mut core = Core::new(Config { vehicle_keep_ms: 1_000, ..Config::default() });
        let mut ids = core.lend_script_ids();
        let car = new(&mut ids, ENTITY_VEHICLE, 0.0);
        assert!(core.create_entity("garage", &car));
        run(&mut core, 5_000);
        let view = core.entity_view(car.net).expect("vimp_vehicle_keep is for vehicles players left");
        assert_eq!((view.owner, view.model, view.pos, view.heading), (0, CAR, Some(car.pos), 1.5));

        let far = join(&mut core, 1, 200.0);
        run(&mut core, 8_000);
        assert!(core.players[&far].sees.contains(&car.net), "in range: they are told of it");
        assert_eq!(core.vehicle_owner(car.net), Some((0, 0)), "but it is not theirs from there");
        let near = join(&mut core, 2, 10.0);
        run(&mut core, 1_000);
        assert_eq!(core.vehicle_owner(car.net).unwrap().0, 0, "their game makes its copy first");
        run(&mut core, 5_500);
        assert_eq!(core.vehicle_owner(car.net).unwrap().0, near);

        // They leave, and then everyone: it stays.
        core.drop_player(near, "left");
        core.drop_player(far, "left");
        run(&mut core, HANDOVER_MS + 5_000);
        assert_eq!(core.vehicle_owner(car.net).map(|o| o.0), Some(0));
    }

    #[test]
    fn a_person_stays_the_servers() {
        let mut core = Core::new(Config::default());
        let mut ids = core.lend_script_ids();
        let clerk = new(&mut ids, ENTITY_PED, 0.0);
        assert!(core.create_entity("shop", &clerk));
        let near = join(&mut core, 1, 3.0);
        run(&mut core, 10_000);
        let view = core.entity_view(clerk.net).unwrap();
        assert_eq!((view.owner, view.kind, view.health), (0, ENTITY_PED, PED_HEALTH));
        assert!(core.players[&near].sees.contains(&clerk.net));
    }

    #[test]
    fn what_no_one_runs_can_be_moved() {
        let mut core = Core::new(Config::default());
        let mut ids = core.lend_script_ids();
        let car = new(&mut ids, ENTITY_VEHICLE, 0.0);
        core.create_entity("garage", &car);
        let t = core.entities[&car.net].pose.unwrap().0;
        assert!(core.place_entity(car.net, car.generation, Some([9.0, 8.0, 7.0]), None));
        assert!(core.place_entity(car.net, car.generation, None, Some(3.0)));
        let (t2, pose) = core.entities[&car.net].pose.unwrap();
        assert_eq!((pose.pos, pose.heading), ([9.0, 8.0, 7.0], 3.0));
        assert_eq!(t2, t + 2, "each one is newer, in the same millisecond too");
        assert!(!core.place_entity(car.net, car.generation + 1, None, Some(0.0)), "not whoever has the id next");
        core.entities.get_mut(&car.net).unwrap().owner = 1;
        assert!(!core.place_entity(car.net, car.generation, None, Some(0.0)), "someone's game runs it: that game moves it");
    }

    #[test]
    fn a_resource_takes_its_entities_with_it() {
        let mut core = Core::new(Config::default());
        let mut ids = core.lend_script_ids();
        let (parked, driven) = (new(&mut ids, ENTITY_VEHICLE, 0.0), new(&mut ids, ENTITY_VEHICLE, 5.0));
        let (clerk, other) = (new(&mut ids, ENTITY_PED, 9.0), new(&mut ids, ENTITY_VEHICLE, 12.0));
        for e in [&parked, &driven, &clerk] {
            assert!(core.create_entity("garage", e));
        }
        core.create_entity("other", &other);
        core.entities.get_mut(&driven.net).unwrap().seats.insert(-1, (1, 0, true));
        core.take_script_in();
        core.script_stopped("garage");
        assert!(core.entity_view(parked.net).is_none() && core.entity_view(clerk.net).is_none());
        assert!(core.entity_view(driven.net).is_some() && core.entity_view(other.net).is_some());
        let reasons: Vec<_> = core.take_script_in().into_iter().filter_map(|i| match i {
            ScriptIn::EntityRemoved { reason, .. } => Some(reason),
            _ => None,
        }).collect();
        assert_eq!(reasons, [removal::STOPPED; 2]);
        core.script_stopped("garage");
        assert!(core.entity_view(driven.net).is_some(), "it is an ordinary vehicle now");
    }
}

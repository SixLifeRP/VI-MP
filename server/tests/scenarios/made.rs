//! A server script makes a vehicle and a person (CreateVehicle, CreatePed): who is in range has them, who joins later too, an
//! older client as well, and the vehicle becomes the one's who gets in.
use super::{at, Conditions, World};
use vimp_proto::{read_appearance, read_health, vehicle, ENTITY_PED, ENTITY_VEHICLE, NODE_APPEARANCE, NODE_HEALTH, NODE_VEHICLE};
use vimp_server::made::NewEntity;

#[test]
fn what_a_script_makes_is_there_for_all() {
    for seed in 1..=8 {
        let mut w = World::new(Conditions::bad(0.30), seed);
        let ids = w.core.lend_script_ids();
        let new = |i: usize, kind, x| {
            let (net, generation) = ids[i];
            NewEntity { net, generation, kind, model: 7 + i as u64, pos: [x, 0.0, 0.0], heading: 1.0 }
        };
        let (car, clerk) = (new(0, ENTITY_VEHICLE, 20.0), new(1, ENTITY_PED, 25.0));
        // Before anyone is there, as a resource does when the server starts.
        assert!(w.core.create_entity("garage", &car) && w.core.create_entity("garage", &clerk));
        let a = w.add("A");
        w.cl[a].hello_vehicles();
        let stand = |w: &mut World, who: &[usize], ms| {
            w.run(ms, |w| {
                who.iter().for_each(|&i| w.walk(i, at(18.0 + i as f32)));
                // As a game does with a car it was given; one that says nothing of it has it taken away again.
                if w.cl[a].driving.contains_key(&car.net) {
                    let l = w.local(a);
                    w.cl[a].send_vehicle_move(car.net, at(20.0), l);
                }
            });
        };
        stand(&mut w, &[a], 2_500);
        let old = w.add("B");  // says no HELLO_VEHICLES
        stand(&mut w, &[a, old], 3_000);
        for i in [a, old] {
            for made in [&car, &clerk] {
                // Near it for more than 5 s, A may have been given the car by now: no longer someone else's.
                if i == a && w.cl[a].driving.contains_key(&made.net) {
                    continue;
                }
                let r = w.cl[i].remotes.get(&made.net).unwrap_or_else(|| panic!("seed {seed}: client {i} has {}", made.net));
                assert_eq!((r.kind, read_appearance(&r.nodes[&NODE_APPEARANCE].1).unwrap().0), (made.kind, made.model), "seed {seed}");
            }
            let r = &w.cl[i].remotes[&clerk.net];
            assert_eq!(read_health(&r.nodes[&NODE_HEALTH].1), Some((200, false)));
        }
        let (me, net) = (w.id(a), car.net);
        w.cl[a].set_node(me, NODE_VEHICLE, vehicle(net, -1));
        stand(&mut w, &[a, old], 1_000);
        assert_eq!(w.core.vehicle_owner(net).unwrap().0, me, "seed {seed}: its driver's game runs it: {:#?}", w.core.log);
        w.core.script_stopped("garage");
        stand(&mut w, &[a, old], 1_500);
        assert!(w.core.entity_view(net).is_some(), "seed {seed}: someone sits in it");
        assert!(w.core.entity_view(clerk.net).is_none() && !w.cl[old].remotes.contains_key(&clerk.net), "seed {seed}: gone with its resource");
    }
}

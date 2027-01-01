use crate::world::{shape, Contact, World, STEP};

const FIXED: i64 = 0;
const DYNAMIC: i64 = 1;
const KINEMATIC: i64 = 2;

fn cuboid(w: f64, h: f64, d: f64) -> rapier3d::prelude::ColliderBuilder {
    shape(0, &[w, h, d], &[]).unwrap()
}
fn ball(r: f64) -> rapier3d::prelude::ColliderBuilder {
    shape(1, &[r], &[]).unwrap()
}
fn world() -> (World, i64) {
    let mut w = World::new(9.81).unwrap();
    let floor = w.add(FIXED, cuboid(40.0, 1.0, 40.0), [0.0, -0.5, 0.0]).unwrap();
    (w, floor)
}
fn run(w: &mut World, seconds: f64) {
    for _ in 0..(seconds / STEP).round() as usize {
        w.step(STEP).unwrap();
    }
}
fn at(w: &World, b: i64) -> [f64; 3] {
    w.get(b, 0).unwrap()[..3].try_into().unwrap()
}
fn contacts(w: &mut World) -> Vec<Contact> {
    std::iter::from_fn(|| w.next_contact()).collect()
}
fn grounded(w: &World, b: i64) -> bool {
    w.get(b, 2).unwrap()[0] == 1.0
}
fn close(a: f64, b: f64, by: f64) {
    assert!((a - b).abs() <= by, "{a} is not within {by} of {b}");
}

#[test]
fn a_body_falls_lands_and_falls_asleep() {
    let (mut w, floor) = world();
    let b = w.add(DYNAMIC, cuboid(1.0, 1.0, 1.0), [0.0, 5.0, 0.0]).unwrap();
    run(&mut w, 0.5);
    // Half of g t², one step behind.
    close(at(&w, b)[1], 5.0 - 0.5 * 9.81 * 0.25, 0.09);
    run(&mut w, 4.5);
    close(at(&w, b)[1], 0.5, 0.01);
    assert_eq!(w.get(b, 2).unwrap()[1], 1.0, "it sleeps");
    assert_eq!(contacts(&mut w), [Contact { a: floor, b, began: true, sensor: false }]);
}

#[test]
fn the_same_input_gives_the_same_motion_at_any_frame_rate() {
    let play = |dt: f64| {
        let (mut w, _) = world();
        let bodies: Vec<i64> = (0..20).map(|i| w.add(DYNAMIC, cuboid(1.0, 1.0, 1.0), [0.3 * (i % 3) as f64, 1.0 + 1.1 * i as f64, 0.0]).unwrap()).collect();
        let mut steps = 0;
        while steps < 180 {
            steps += w.step(dt).unwrap();
        }
        bodies.iter().map(|b| w.get(*b, 1).unwrap()).collect::<Vec<_>>()
    };
    let once = play(STEP);
    assert_eq!(once, play(STEP));
    assert_eq!(once, play(STEP / 4.0));
}

#[test]
fn what_is_shown_lies_between_steps() {
    let mut w = World::new(0.0).unwrap();
    let b = w.add(KINEMATIC, ball(0.5), [0.0; 3]).unwrap();
    w.set(b, 2, [6.0, 0.0, 0.0]).unwrap();
    w.step(STEP).unwrap();
    close(at(&w, b)[0], 0.0, 1e-6);
    w.step(STEP / 2.0).unwrap();
    close(at(&w, b)[0], 0.05, 1e-5);
    w.step(STEP / 2.0).unwrap();
    close(at(&w, b)[0], 0.1, 1e-5);
}

#[test]
fn a_long_pause_does_not_pile_up_work() {
    let (mut w, _) = world();
    assert_eq!(w.step(100.0).unwrap(), 15);
    assert!(w.step(f64::NAN).is_err());
    assert!(w.step(-1.0).is_err());
    assert_eq!(w.step(0.0).unwrap(), 0);
}

#[test]
fn friction_bounce_mass_and_damping_matter() {
    let (mut w, floor) = world();
    w.set(floor, 6, [1.0, 0.0, 0.0]).unwrap();
    let (ice, rubber) = (w.add(DYNAMIC, cuboid(1.0, 1.0, 1.0), [0.0, 0.5, 0.0]).unwrap(), w.add(DYNAMIC, cuboid(1.0, 1.0, 1.0), [0.0, 0.5, 5.0]).unwrap());
    w.set(ice, 6, [0.0; 3]).unwrap();
    w.set(rubber, 6, [1.0, 0.0, 0.0]).unwrap();
    let hopper = w.add(DYNAMIC, ball(0.5), [0.0, 3.0, 10.0]).unwrap();
    w.set(hopper, 7, [1.0, 0.0, 0.0]).unwrap();
    for b in [ice, rubber] {
        w.set(b, 2, [4.0, 0.0, 0.0]).unwrap();
    }
    run(&mut w, 1.0);
    assert!(at(&w, ice)[0] > 2.0 * at(&w, rubber)[0], "{:?} {:?}", at(&w, ice), at(&w, rubber));
    assert!(w.get(hopper, 1).unwrap()[1] > 1.0, "it bounced");

    let mut w = World::new(0.0).unwrap();
    let (light, heavy) = (w.add(DYNAMIC, ball(0.5), [0.0; 3]).unwrap(), w.add(DYNAMIC, ball(0.5), [5.0, 0.0, 0.0]).unwrap());
    w.set(light, 8, [1.0, 0.0, 0.0]).unwrap();
    w.set(heavy, 8, [10.0, 0.0, 0.0]).unwrap();
    for b in [light, heavy] {
        w.set(b, 4, [0.0, 10.0, 0.0]).unwrap();
    }
    close(w.get(light, 1).unwrap()[1], 10.0, 0.01);
    close(w.get(heavy, 1).unwrap()[1], 1.0, 0.01);
    close(w.get(heavy, 2).unwrap()[2], 10.0, 0.01);
}

#[test]
fn contacts_begin_and_end_once_and_end_when_a_body_goes() {
    let (mut w, floor) = world();
    let a = w.add(DYNAMIC, cuboid(1.0, 1.0, 1.0), [0.0, 0.6, 0.0]).unwrap();
    // A second shape on the same body does not make it a second contact.
    w.attach(a, cuboid(1.0, 1.0, 1.0), [1.0, 0.0, 0.0]).unwrap();
    run(&mut w, 1.0);
    assert_eq!(contacts(&mut w), [Contact { a: floor, b: a, began: true, sensor: false }]);
    w.set(a, 0, [0.0, 10.0, 0.0]).unwrap();
    run(&mut w, 0.1);
    assert_eq!(contacts(&mut w), [Contact { a: floor, b: a, began: false, sensor: false }]);
    run(&mut w, 3.0);
    contacts(&mut w);
    w.remove(a).unwrap();
    assert_eq!(contacts(&mut w), [Contact { a: floor, b: a, began: false, sensor: false }]);
    run(&mut w, 0.1);
    assert!(contacts(&mut w).is_empty());
    assert!(!w.has(a));
    assert!(w.get(a, 0).is_err() && w.set(a, 2, [0.0; 3]).is_err() && w.remove(a).is_err());
}

#[test]
fn sensors_notice_bodies_and_characters_without_stopping_them() {
    let (mut w, _) = world();
    let gate = w.add(FIXED, cuboid(1.0, 4.0, 4.0), [3.0, 2.0, 0.0]).unwrap();
    w.set(gate, 12, [1.0, 0.0, 0.0]).unwrap();
    let hero = w.character(0.4, 1.8, [0.0, 0.95, 0.0]).unwrap();
    w.set(hero, 20, [4.0, 0.0, 0.0]).unwrap();
    run(&mut w, 2.0);
    close(at(&w, hero)[0], 8.0, 0.1);
    let seen: Vec<Contact> = contacts(&mut w).into_iter().filter(|c| c.sensor).collect();
    assert_eq!(seen, [Contact { a: gate, b: hero, began: true, sensor: true }, Contact { a: gate, b: hero, began: false, sensor: true }]);
}

#[test]
fn layers_decide_what_touches() {
    let (mut w, floor) = world();
    w.set(floor, 13, [1.0, u32::MAX as f64, 0.0]).unwrap();
    let ghost = w.add(DYNAMIC, ball(0.5), [0.0, 2.0, 0.0]).unwrap();
    w.set(ghost, 13, [2.0, 2.0, 0.0]).unwrap();
    run(&mut w, 2.0);
    assert!(at(&w, ghost)[1] < -5.0);
    assert!(w.set(ghost, 13, [-1.0, 0.0, 0.0]).is_err());
}

#[test]
fn rays_see_bodies_at_once_and_pass_sensors() {
    let (mut w, floor) = world();
    let down = [0.0, 5.0, 0.0, 0.0, -2.0, 0.0, 100.0];
    let (hit, [_, y, _, _, ny, _, far]) = w.cast(0.0, &down, 0).unwrap().unwrap();
    assert_eq!(hit, floor);
    close(y, 0.0, 1e-4);
    close(ny, 1.0, 1e-4);
    close(far, 5.0, 1e-4);
    let sensor = w.add(FIXED, ball(1.0), [0.0, 4.0, 0.0]).unwrap();
    w.set(sensor, 12, [1.0, 0.0, 0.0]).unwrap();
    assert_eq!(w.cast(0.0, &down, 0).unwrap().unwrap().0, floor);
    let b = w.add(DYNAMIC, ball(0.5), [0.0, 2.0, 0.0]).unwrap();
    assert_eq!(w.cast(0.0, &down, 0).unwrap().unwrap().0, b);
    assert_eq!(w.cast(0.0, &down, b).unwrap().unwrap().0, floor);
    w.set(b, 0, [9.0, 2.0, 0.0]).unwrap();
    assert_eq!(w.cast(0.0, &down, 0).unwrap().unwrap().0, floor, "a body that was placed elsewhere");
    assert!(w.cast(0.0, &[0.0, 5.0, 0.0, 0.0, 1.0, 0.0, 100.0], 0).unwrap().is_none());
    assert!(w.cast(0.0, &[0.0; 7], 0).is_err());
    // A ball stops its radius short.
    let (_, [_, y, _, _, ny, _, far]) = w.cast(0.5, &down, 0).unwrap().unwrap();
    close(far, 4.5, 0.01);
    close(ny, 1.0, 1e-3);
    close(y, 0.0, 0.01);
}

#[test]
fn followed_bodies_report_until_they_rest() {
    let (mut w, _) = world();
    let b = w.add(DYNAMIC, cuboid(1.0, 1.0, 1.0), [1.0, 3.0, 0.0]).unwrap();
    w.follow(b, 7, [0.0, -0.5, 0.0]).unwrap();
    assert_eq!(w.collect_moved(), 1);
    assert_eq!(w.moved.0, [7]);
    close(w.moved.1[1], 2.5, 1e-6);
    assert_eq!(w.collect_moved(), 0, "nothing happened since");
    run(&mut w, 0.2);
    assert_eq!(w.collect_moved(), 1);
    run(&mut w, 6.0);
    assert_eq!(w.collect_moved(), 1, "its last place");
    close(w.moved.1[1], 0.0, 0.01);
    run(&mut w, 1.0);
    assert_eq!(w.collect_moved(), 0);
    w.set(b, 0, [0.0, 0.5, 0.0]).unwrap();
    assert_eq!(w.collect_moved(), 1);
    w.follow(b, -1, [0.0; 3]).unwrap();
    assert_eq!(w.collect_moved(), 0);
}

#[test]
fn a_character_walks_jumps_and_lands() {
    let (mut w, floor) = world();
    let hero = w.character(0.4, 1.8, [0.0, 1.2, 0.0]).unwrap();
    run(&mut w, 0.5);
    assert!(grounded(&w, hero));
    close(at(&w, hero)[1], 0.9, 0.03);
    w.set(hero, 20, [3.0, 0.0, 0.0]).unwrap();
    // Steadily, without a step in which it stands still.
    for i in 0..60 {
        w.step(STEP).unwrap();
        close(at(&w, hero)[0], i as f64 * 0.05, 1e-3);
    }
    close(at(&w, hero)[0], 3.0, 0.06);
    close(w.get(hero, 1).unwrap()[0], 3.0, 0.05);
    assert!(grounded(&w, hero));
    w.set(hero, 21, [1.5, 0.0, 0.0]).unwrap();
    let (mut top, mut left) = (0f64, false);
    for _ in 0..90 {
        w.step(STEP).unwrap();
        top = top.max(at(&w, hero)[1]);
        left |= !grounded(&w, hero);
    }
    assert!(left && grounded(&w, hero));
    close(top, 0.9 + 1.5, 0.12);
    let c = contacts(&mut w);
    assert_eq!(c.iter().filter(|c| c.began).count(), 2, "{c:?}");
    assert!(c.iter().all(|c| (c.a, c.b) == (floor, hero)));
}

#[test]
fn a_jump_asked_for_just_before_landing_or_after_an_edge_still_counts() {
    let (mut w, _) = world();
    let hero = w.character(0.4, 1.8, [0.0, 1.3, 0.0]).unwrap();
    let mut early = false;
    for _ in 0..40 {
        if !grounded(&w, hero) && at(&w, hero)[1] < 1.1 && !early {
            w.set(hero, 21, [1.0, 0.0, 0.0]).unwrap();
            early = true;
        }
        w.step(STEP).unwrap();
    }
    assert!(early && at(&w, hero)[1] > 1.4, "{:?}", at(&w, hero));
    // Asked for in mid-air it is forgotten, not saved up.
    w.set(hero, 21, [1.0, 0.0, 0.0]).unwrap();
    run(&mut w, 2.0);
    assert!(grounded(&w, hero));

    let ledge = w.add(FIXED, cuboid(2.0, 4.0, 2.0), [0.0, 2.0, 10.0]).unwrap();
    assert!(w.has(ledge));
    w.set(hero, 0, [0.0, 4.95, 10.0]).unwrap();
    w.set(hero, 20, [3.0, 0.0, 0.0]).unwrap();
    while !grounded(&w, hero) {
        w.step(STEP).unwrap();
    }
    while grounded(&w, hero) {
        w.step(STEP).unwrap();
    }
    w.set(hero, 21, [1.0, 0.0, 0.0]).unwrap();
    w.step(STEP).unwrap();
    assert!(w.get(hero, 1).unwrap()[1] > 3.0, "just past the edge");
}

#[test]
fn a_character_climbs_gentle_slopes_and_steps_but_not_steep_ones_or_walls() {
    let climb = |degrees: f64| {
        let (mut w, _) = world();
        let ramp = w.add(FIXED, cuboid(20.0, 1.0, 6.0), [0.0; 3]).unwrap();
        // Its upper face starts at the floor at x = 2.
        let a = degrees.to_radians();
        let (x, y) = (2.0 + 10.0 * a.cos() + 0.5 * a.sin(), 10.0 * a.sin() - 0.5 * a.cos());
        w.set(ramp, 1, [0.0, 0.0, degrees]).unwrap();
        w.set(ramp, 0, [x, y, 0.0]).unwrap();
        let hero = w.character(0.4, 1.8, [0.0, 0.92, 0.0]).unwrap();
        w.set(hero, 20, [3.0, 0.0, 0.0]).unwrap();
        let mut stood = 0;
        for _ in 0..120 {
            w.step(STEP).unwrap();
            stood += grounded(&w, hero) as i32;
        }
        // And down again, without hopping.
        let high = at(&w, hero)[1];
        w.set(hero, 20, [-3.0, 0.0, 0.0]).unwrap();
        for _ in 0..60 {
            w.step(STEP).unwrap();
            stood += grounded(&w, hero) as i32;
        }
        (high, stood)
    };
    let (high, stood) = climb(25.0);
    assert!(high > 2.0 && stood >= 176, "{high} {stood}");
    assert!(climb(60.0).0 < 1.4, "{:?}", climb(60.0));

    for (height, passes) in [(0.25, true), (0.6, false)] {
        let (mut w, _) = world();
        w.add(FIXED, cuboid(6.0, height, 6.0), [5.0, height / 2.0, 0.0]).unwrap();
        let hero = w.character(0.4, 1.8, [0.0, 0.92, 0.0]).unwrap();
        w.set(hero, 20, [3.0, 0.0, 0.0]).unwrap();
        run(&mut w, 1.5);
        assert_eq!(at(&w, hero)[0] > 3.0, passes, "a step of {height}: {:?}", at(&w, hero));
    }
}

#[test]
fn a_ceiling_stops_a_jump() {
    let (mut w, _) = world();
    w.add(FIXED, cuboid(4.0, 1.0, 4.0), [0.0, 2.8, 0.0]).unwrap();
    let hero = w.character(0.4, 1.8, [0.0, 0.92, 0.0]).unwrap();
    run(&mut w, 0.1);
    w.set(hero, 21, [3.0, 0.0, 0.0]).unwrap();
    run(&mut w, 0.2);
    assert!(at(&w, hero)[1] < 1.45 && w.get(hero, 1).unwrap()[1] <= 0.0, "{:?} {:?}", at(&w, hero), w.get(hero, 1));
}

#[test]
fn a_character_rides_platforms_and_pushes_crates() {
    let (mut w, _) = world();
    let lift = w.add(KINEMATIC, cuboid(3.0, 0.5, 3.0), [0.0, 0.25, 0.0]).unwrap();
    let hero = w.character(0.4, 1.8, [0.0, 1.45, 0.0]).unwrap();
    run(&mut w, 0.3);
    w.set(lift, 2, [1.0, 1.0, 0.0]).unwrap();
    run(&mut w, 2.0);
    close(at(&w, hero)[0], 2.0, 0.1);
    close(at(&w, hero)[1], 0.5 + 0.9 + 2.0, 0.08);
    assert!(grounded(&w, hero));
    assert!(w.get(hero, 1).unwrap()[0].abs() < 0.1, "it stands still on it");
    w.set(lift, 2, [0.0, -1.0, 0.0]).unwrap();
    for _ in 0..60 {
        w.step(STEP).unwrap();
        assert!(grounded(&w, hero));
    }

    let (mut w, _) = world();
    let crate_ = w.add(DYNAMIC, cuboid(1.0, 1.0, 1.0), [2.0, 0.5, 0.0]).unwrap();
    w.set(crate_, 8, [20.0, 0.0, 0.0]).unwrap();
    let hero = w.character(0.4, 1.8, [0.0, 0.92, 0.0]).unwrap();
    w.set(hero, 20, [2.0, 0.0, 0.0]).unwrap();
    run(&mut w, 2.5);
    assert!(at(&w, crate_)[0] > 2.5, "{:?} {:?}", at(&w, crate_), at(&w, hero));
    assert!(contacts(&mut w).contains(&Contact { a: crate_, b: hero, began: true, sensor: false }));
}

#[test]
fn a_fast_small_body_does_not_pass_a_thin_wall() {
    let mut w = World::new(0.0).unwrap();
    w.add(FIXED, cuboid(0.05, 4.0, 4.0), [5.0, 0.0, 0.0]).unwrap();
    let shot = w.add(DYNAMIC, ball(0.05), [0.0; 3]).unwrap();
    w.set(shot, 11, [1.0, 0.0, 0.0]).unwrap();
    w.set(shot, 2, [300.0, 0.0, 0.0]).unwrap();
    run(&mut w, 0.5);
    assert!(at(&w, shot)[0] < 5.0);
}

#[test]
fn shapes_check_their_numbers() {
    let quad = [0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 4.0, 0.0, 4.0, 0.0, 0.0, 4.0];
    assert!(shape(5, &quad, &[0, 2, 1, 0, 3, 2]).is_ok());
    for (kind, size, index, says) in [
        (0, &[1.0, 0.0, 1.0][..], &[][..], "above 0"),
        (1, &[f64::NAN], &[], "above 0"),
        (2, &[1.0, 1.0], &[], "as high"),
        (4, &quad[..9], &[], "four points"),
        (5, &quad, &[0, 1, 9], "no point 9"),
        (5, &quad, &[0, 1], "three point numbers"),
        (5, &quad[..5], &[0, 1, 2], "three numbers"),
        (9, &[], &[], "unknown shape"),
    ] {
        let e = shape(kind, size, index).map(|_| ()).unwrap_err();
        assert!(e.contains(says), "{e}");
    }
    let mut w = World::new(9.81).unwrap();
    let mesh = || shape(5, &quad, &[0, 2, 1, 0, 3, 2]).unwrap();
    assert!(w.add(DYNAMIC, mesh(), [0.0; 3]).unwrap_err().contains("hull"));
    w.add(FIXED, mesh(), [-2.0, 0.0, -2.0]).unwrap();
    let b = w.add(DYNAMIC, ball(0.5), [0.0, 2.0, 0.0]).unwrap();
    run(&mut w, 2.0);
    close(at(&w, b)[1], 0.5, 0.02);
    assert!(w.add(DYNAMIC, ball(0.5), [f64::INFINITY, 0.0, 0.0]).is_err());
    assert!(World::new(f64::NAN).is_err());
}

#[test]
fn turning_means_the_same_as_for_a_mesh() {
    // rendrix turns a mesh around y, then x, then z.
    let mut w = World::new(0.0).unwrap();
    let b = w.add(FIXED, ball(1.0), [0.0; 3]).unwrap();
    w.set(b, 1, [90.0, 90.0, 0.0]).unwrap();
    let q = w.get(b, 0).unwrap();
    for (have, want) in q[3..].iter().zip([0.5, 0.5, -0.5, 0.5]) {
        close(*have, want, 1e-5);
    }
}

#[test]
fn the_c_interface_keeps_worlds_apart_and_reports_misuse() {
    use crate::*;
    let (a, b) = (keel_physics_world(9.81), keel_physics_world(0.0));
    assert!(a > 0 && b > 0 && a != b);
    let add = |w: i64| unsafe { keel_physics_add(w, 0, 1, 1, [0.5].as_ptr(), 1, std::ptr::null(), 0, 0.0, 0.0, 0.0) };
    let (in_a, in_b) = (add(a), add(b));
    keel_physics_step(a, 0.1);
    keel_physics_step(b, 0.1);
    let mut pose = [0.0; 7];
    unsafe {
        assert_eq!(keel_physics_get(a, in_a, 0, pose.as_mut_ptr(), 7), 0);
        assert!(pose[1] < 0.0);
        assert_eq!(keel_physics_get(b, in_b, 0, pose.as_mut_ptr(), 7), 0);
        assert_eq!(pose[1], 0.0);
        assert_eq!(keel_physics_get(b, in_b, 0, pose.as_mut_ptr(), 6), -1);
    }
    keel_physics_drop(a);
    assert_eq!(keel_physics_step(a, 0.1), -1);
    let e = unsafe { std::ffi::CStr::from_ptr(keel_physics_error()) };
    assert_eq!(e.to_str().unwrap(), "this physics world has been closed");
    keel_physics_drop(b);
}

#[test]
fn a_character_that_keeps_turning_stays_upright() {
    let (mut w, _) = world();
    let hero = w.character(0.4, 1.8, [0.0, 0.92, 0.0]).unwrap();
    w.follow(hero, 1, [0.0, -0.9, 0.0]).unwrap();
    for i in 0..400 {
        let heading = i as f64 * 5.0;
        w.set(hero, 1, [0.0, heading, 0.0]).unwrap();
        let (s, c) = heading.to_radians().sin_cos();
        w.set(hero, 20, [s, 0.0, c]).unwrap();
        w.step(STEP * 0.7).unwrap();
        w.collect_moved();
        let p = w.get(hero, 0).unwrap();
        assert!(p[3].abs() < 1e-3 && p[5].abs() < 1e-3, "at {heading}: {p:?}");
        assert!(w.moved.1.is_empty() || w.moved.1[1].abs() < 0.05, "at {heading}: {:?}", w.moved.1);
    }
}

//! Rigid bodies, characters, contacts and queries, on top of Rapier.
//!
//! Time passes in fixed steps whatever the frame rate, so the same input gives the same motion.
//! What is shown lies between the last two steps.

use rapier3d::control::{CharacterAutostep, CharacterCollision, CharacterLength, KinematicCharacterController};
use rapier3d::parry::query::ShapeCastOptions;
use rapier3d::prelude::*;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Mutex;

/// Length of a step in seconds.
pub const STEP: f64 = 1.0 / 60.0;
/// Most time one call makes up for. Beyond it the simulation runs slow instead of falling behind.
const MOST: f64 = 0.25;
/// Contacts kept for a program that never asks for them.
const MAX_CONTACTS: usize = 4096;
/// How long after leaving the ground a character may still jump, and how early it may ask.
const LATE: f32 = 0.1;
const EARLY: f32 = 0.12;
/// Steps without touching before a character's contact counts as over: it hovers a hair above.
const LINGER: u32 = 4;

const KINEMATIC: i64 = 2;
/// What a character weighs when it pushes something.
const CHARACTER_MASS: f32 = 70.0;

pub struct World {
    sim: PhysicsWorld,
    bodies: BTreeMap<i64, Body>,
    owners: HashMap<ColliderHandle, i64>,
    next: i64,
    /// Time not yet simulated.
    rest: f64,
    /// Touching shapes for each pair of bodies, and whether a sensor is one of them.
    touching: HashMap<(i64, i64), (u32, bool)>,
    contacts: VecDeque<Contact>,
    /// What [`World::collect_moved`] found: nodes, and seven numbers for each.
    pub moved: (Vec<i64>, Vec<f64>),
}

struct Body {
    handle: RigidBodyHandle,
    before: Pose,
    now: Pose,
    follow: Option<(i64, Vector)>,
    /// The mesh does not show the body's place yet.
    stale: bool,
    character: Option<Box<Character>>,
}

struct Character {
    control: KinematicCharacterController,
    shape: SharedShape,
    /// Wanted speed over the ground.
    walk: Vector,
    /// Speed over the ground, and of what it stands on.
    velocity: Vector,
    grounded: bool,
    /// Seconds since it stood on the ground.
    aloft: f32,
    /// Speed of a jump asked for, and how long ago.
    jump: Option<(f32, f32)>,
    touching: HashMap<i64, u32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Contact {
    pub a: i64,
    pub b: i64,
    pub began: bool,
    pub sensor: bool,
}

struct Events(Mutex<Vec<CollisionEvent>>);

impl EventHandler for Events {
    fn handle_collision_event(&self, _: &RigidBodySet, _: &ColliderSet, event: CollisionEvent, _: Option<&ContactPair>) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push(event);
    }
    fn handle_contact_force_event(&self, _: Real, _: &RigidBodySet, _: &ColliderSet, _: &ContactPair, _: Real) {}
    fn handle_soft_body_tear_event(&self, _: &SoftBodySet, _: &SoftBodyTearEvent) {}
}

fn vector(v: [f64; 3]) -> Result<Vector, String> {
    // Far beyond this an f32 cannot tell one place from the next.
    if v.iter().all(|v| v.is_finite() && v.abs() < 1e9) { Ok(Vector::new(v[0] as f32, v[1] as f32, v[2] as f32)) } else { Err("a position or velocity is not a usable number".into()) }
}

fn positive(what: &str, v: f64) -> Result<f32, String> {
    if v.is_finite() && v > 1e-4 && v < 1e6 { Ok(v as f32) } else { Err(format!("{what} has to be above 0, not {v}")) }
}

fn at_least_0(what: &str, v: f64) -> Result<f32, String> {
    if v.is_finite() && (0.0..1e9).contains(&v) { Ok(v as f32) } else { Err(format!("{what} has to be 0 or more, not {v}")) }
}

/// Degrees around y, then x, then z: what `Mesh.turn` means by the same numbers.
fn rotation(d: [f64; 3]) -> Result<Rotation, String> {
    let d = vector(d)?;
    let about = |axis: Vector, degrees: f32| Rotation::from_scaled_axis(axis * degrees.to_radians());
    Ok(about(Vector::Y, d.y) * about(Vector::X, d.x) * about(Vector::Z, d.z))
}

fn points(size: &[f64]) -> Result<Vec<Vector>, String> {
    if size.len() % 3 != 0 || size.is_empty() {
        return Err("points are three numbers each".into());
    }
    size.chunks_exact(3).map(|p| vector([p[0], p[1], p[2]])).collect()
}

/// `kind`: 0 box (width, height, depth), 1 ball (radius), 2 capsule and 3 cylinder (radius, whole
/// height), 4 hull around points, 5 triangles.
pub fn shape(kind: i64, size: &[f64], index: &[i64]) -> Result<ColliderBuilder, String> {
    let at = |i: usize| size.get(i).copied().unwrap_or(0.0);
    Ok(match kind {
        0 => ColliderBuilder::cuboid(positive("a width", at(0))? / 2.0, positive("a height", at(1))? / 2.0, positive("a depth", at(2))? / 2.0),
        1 => ColliderBuilder::ball(positive("a radius", at(0))?),
        2 => {
            let (radius, height) = (positive("a radius", at(0))?, positive("a height", at(1))?);
            if height < 2.0 * radius {
                return Err("a capsule is at least as high as it is wide".into());
            }
            ColliderBuilder::capsule_y(height / 2.0 - radius, radius)
        }
        3 => ColliderBuilder::cylinder(positive("a height", at(1))? / 2.0, positive("a radius", at(0))?),
        4 => {
            let points = points(size)?;
            if points.len() < 4 {
                return Err("a hull needs at least four points".into());
            }
            ColliderBuilder::convex_hull(&points).ok_or("these points span no volume")?
        }
        5 => {
            let points = points(size)?;
            if index.is_empty() || index.len() % 3 != 0 {
                return Err("triangles are three point numbers each".into());
            }
            let corner = |i: &i64| u32::try_from(*i).ok().filter(|i| (*i as usize) < points.len()).ok_or_else(|| format!("there is no point {i}"));
            let triangles = index.chunks_exact(3).map(|t| Ok([corner(&t[0])?, corner(&t[1])?, corner(&t[2])?])).collect::<Result<Vec<_>, String>>()?;
            // Without this a ball rolling over flat triangles trips on the edges between them.
            ColliderBuilder::trimesh_with_flags(points, triangles, TriMeshFlags::FIX_INTERNAL_EDGES).map_err(|e| format!("triangles: {e}"))?
        }
        _ => return Err("unknown shape".into()),
    })
}

fn gone() -> String {
    "this body is no longer in the world".into()
}

impl World {
    pub fn new(gravity: f64) -> Result<World, String> {
        let mut sim = PhysicsWorld::new();
        sim.gravity = vector([0.0, -gravity, 0.0])?;
        sim.integration_parameters.dt = STEP as f32;
        Ok(World { sim, bodies: BTreeMap::new(), owners: HashMap::new(), next: 1, rest: 0.0, touching: HashMap::new(), contacts: VecDeque::new(), moved: Default::default() })
    }

    fn body(&self, id: i64) -> Result<&RigidBody, String> {
        self.bodies.get(&id).and_then(|b| self.sim.bodies.get(b.handle)).ok_or_else(gone)
    }

    fn body_mut(&mut self, id: i64) -> Result<&mut RigidBody, String> {
        self.bodies.get(&id).and_then(|b| self.sim.bodies.get_mut(b.handle)).ok_or_else(gone)
    }

    pub fn has(&self, id: i64) -> bool {
        self.bodies.contains_key(&id)
    }

    /// `kind`: 0 fixed, 1 dynamic, 2 kinematic.
    pub fn add(&mut self, kind: i64, shape: ColliderBuilder, at: [f64; 3]) -> Result<i64, String> {
        let at = vector(at)?;
        let body = match kind {
            0 => RigidBodyBuilder::fixed(),
            1 => RigidBodyBuilder::dynamic(),
            KINEMATIC => RigidBodyBuilder::kinematic_velocity_based(),
            _ => return Err("unknown kind of body".into()),
        };
        if kind == 1 && shape.shape.as_trimesh().is_some() {
            return Err("triangles have no inside to weigh: a dynamic body needs another shape, such as a hull".into());
        }
        Ok(self.insert(body.translation(at), shape, None))
    }

    fn insert(&mut self, body: RigidBodyBuilder, shape: ColliderBuilder, character: Option<Box<Character>>) -> i64 {
        let id = self.next;
        self.next += 1;
        let handle = self.sim.bodies.insert(body);
        let pose = *self.sim.bodies[handle].position();
        self.bodies.insert(id, Body { handle, before: pose, now: pose, follow: None, stale: true, character });
        self.collider(id, handle, shape);
        id
    }

    fn collider(&mut self, id: i64, body: RigidBodyHandle, shape: ColliderBuilder) {
        let shape = shape.restitution_combine_rule(CoefficientCombineRule::Max).active_events(ActiveEvents::COLLISION_EVENTS).active_collision_types(ActiveCollisionTypes::all() - ActiveCollisionTypes::FIXED_FIXED);
        let c = self.sim.colliders.insert_with_parent(shape, body, &mut self.sim.bodies);
        self.owners.insert(c, id);
        self.index(c);
    }

    /// Let rays see where a shape is now, rather than after the next step.
    fn index(&mut self, c: ColliderHandle) {
        let aabb = self.sim.colliders[c].compute_aabb();
        self.sim.broad_phase.set_aabb(&self.sim.integration_parameters, c, aabb);
    }

    pub fn attach(&mut self, id: i64, shape: ColliderBuilder, at: [f64; 3]) -> Result<(), String> {
        let body = self.bodies.get(&id).ok_or_else(gone)?;
        if body.character.is_some() {
            return Err("a character has the one shape".into());
        }
        let handle = body.handle;
        if self.sim.bodies[handle].is_dynamic() && shape.shape.as_trimesh().is_some() {
            return Err("triangles have no inside to weigh: a dynamic body needs another shape, such as a hull".into());
        }
        // The new shape is like those the body has.
        let like = self.sim.bodies[handle].colliders().first().map(|c| &self.sim.colliders[*c]).ok_or_else(gone)?;
        let shape = shape.friction(like.friction()).restitution(like.restitution()).sensor(like.is_sensor()).collision_groups(like.collision_groups());
        self.collider(id, handle, shape.translation(vector(at)?));
        Ok(())
    }

    /// An upright capsule that is moved by [`World::set`]'s walk and jump instead of by forces.
    pub fn character(&mut self, radius: f64, height: f64, at: [f64; 3]) -> Result<i64, String> {
        let shape = shape(2, &[radius, height], &[])?;
        let control = KinematicCharacterController {
            offset: CharacterLength::Absolute(0.01),
            autostep: Some(CharacterAutostep { max_height: CharacterLength::Absolute(0.3), min_width: CharacterLength::Absolute((radius * 0.5) as f32), include_dynamic_bodies: false }),
            max_slope_climb_angle: 46f32.to_radians(),
            min_slope_slide_angle: 46f32.to_radians(),
            snap_to_ground: Some(CharacterLength::Absolute(0.3)),
            ..Default::default()
        };
        let character = Character {
            control,
            shape: shape.shape.clone(),
            walk: Vector::ZERO,
            velocity: Vector::ZERO,
            grounded: false,
            aloft: LATE,
            jump: None,
            touching: HashMap::new(),
        };
        let body = RigidBodyBuilder::kinematic_position_based().translation(vector(at)?);
        Ok(self.insert(body, shape.mass(CHARACTER_MASS), Some(Box::new(character))))
    }

    pub fn remove(&mut self, id: i64) -> Result<(), String> {
        let body = self.bodies.remove(&id).ok_or_else(gone)?;
        for c in self.sim.bodies[body.handle].colliders().to_vec() {
            self.owners.remove(&c);
        }
        self.sim.remove_body(body.handle);
        let mut over: Vec<(i64, i64)> = self.touching.keys().copied().filter(|(a, b)| *a == id || *b == id).collect();
        over.sort_unstable();
        for pair in over {
            let (_, sensor) = self.touching.remove(&pair).unwrap_or_default();
            self.tell(pair, false, sensor);
        }
        for other in self.bodies.values_mut().filter_map(|b| b.character.as_mut()) {
            other.touching.remove(&id);
        }
        Ok(())
    }

    /// Change one thing about a body.
    pub fn set(&mut self, id: i64, what: i64, v: [f64; 3]) -> Result<(), String> {
        let first = v[0];
        let on = first != 0.0;
        if let Some(c) = self.bodies.get_mut(&id).ok_or_else(gone)?.character.as_deref_mut() {
            match what {
                // Walk at a velocity over the ground, until told otherwise.
                20 => {
                    c.walk = vector([v[0], 0.0, v[2]])?;
                    return Ok(());
                }
                // Jump this high, now or as soon as it lands.
                21 => {
                    let gravity = -self.sim.gravity.y;
                    c.jump = Some(((2.0 * gravity.max(0.0) * at_least_0("a jump", first)?).sqrt(), 0.0));
                    return Ok(());
                }
                // The steepest slope in degrees and the highest step it climbs.
                22 => {
                    let (slope, step) = (at_least_0("a slope", first)?.min(89.0).to_radians(), at_least_0("a step", v[1])?);
                    (c.control.max_slope_climb_angle, c.control.min_slope_slide_angle) = (slope, slope);
                    if let Some(auto) = &mut c.control.autostep {
                        auto.max_height = CharacterLength::Absolute(step);
                    }
                    c.control.snap_to_ground = Some(CharacterLength::Absolute(step.max(0.05)));
                    return Ok(());
                }
                // Thrown, for example by a spring. Walking goes on steering it.
                2 => {
                    c.velocity = vector(v)?;
                    (c.grounded, c.aloft, c.jump) = (false, LATE, None);
                    return Ok(());
                }
                0 | 1 | 13 | 14 => {}
                _ => return Err("a character does not do this: it walks, jumps, and is placed".into()),
            }
        }
        match what {
            // Position, and rotation in degrees. The body is there at once, without travelling.
            0 | 1 => {
                let mut pose = *self.body(id)?.position();
                if what == 0 {
                    pose.translation = vector(v)?;
                } else {
                    pose.rotation = rotation(v)?;
                }
                let body = self.body_mut(id)?;
                body.set_position(pose, true);
                if body.is_kinematic() {
                    body.set_next_kinematic_position(pose);
                }
                let b = self.bodies.get_mut(&id).ok_or_else(gone)?;
                (b.now, b.stale) = (pose, true);
                if what == 0 {
                    b.before = pose;
                } else {
                    b.before.rotation = pose.rotation;
                }
                self.sim.bodies.propagate_modified_body_positions_to_colliders(&mut self.sim.colliders);
                for c in self.body(id)?.colliders().to_vec() {
                    self.index(c);
                }
            }
            // Velocity, and spin in degrees a second. A kinematic body keeps them until changed.
            2 => self.body_mut(id)?.set_linvel(vector(v)?, true),
            3 => self.body_mut(id)?.set_angvel(vector(v)? * 1f32.to_radians(), true),
            // A knock, and a lasting push that stays until changed.
            4 => self.body_mut(id)?.apply_impulse(vector(v)?, true),
            5 => {
                let body = self.body_mut(id)?;
                body.reset_forces(true);
                body.add_force(vector(v)?, true);
            }
            6 => {
                let friction = at_least_0("friction", first)?;
                self.colliders(id, |c| c.set_friction(friction))?;
            }
            7 => {
                let bounce = at_least_0("a bounce", first)?.min(1.0);
                self.colliders(id, |c| c.set_restitution(bounce))?;
            }
            // Mass of the whole body.
            8 => {
                let mass = positive("a mass", first)?;
                let body = self.body(id)?;
                let all: f32 = body.colliders().iter().map(|c| self.sim.colliders[*c].volume()).sum();
                let density = mass / all.max(1e-9);
                self.colliders(id, |c| c.set_density(density))?;
                let handle = self.bodies[&id].handle;
                self.sim.bodies[handle].recompute_mass_properties_from_colliders(&self.sim.colliders);
            }
            9 => {
                let (move_, spin) = (at_least_0("damping", first)?, at_least_0("damping", v[1])?);
                let body = self.body_mut(id)?;
                body.set_linear_damping(move_);
                body.set_angular_damping(spin);
            }
            // Never tips over.
            10 => self.body_mut(id)?.lock_rotations(on, true),
            // Checked along its whole way, for what is fast and small.
            11 => self.body_mut(id)?.enable_ccd(on),
            12 => self.colliders(id, |c| c.set_sensor(on))?,
            // The layers it is in, and those it touches, as bits.
            13 => {
                let bits = |v: f64| if (0.0..=u32::MAX as f64).contains(&v) { Ok(Group::from_bits_truncate(v as u32)) } else { Err("layers are 32 bits".to_string()) };
                let groups = InteractionGroups::new(bits(first)?, bits(v[1])?, InteractionTestMode::And);
                self.colliders(id, |c| c.set_collision_groups(groups))?;
            }
            14 => {
                let body = self.body_mut(id)?;
                if on { body.wake_up(true) } else { body.sleep() }
            }
            15 => self.body_mut(id)?.set_gravity_scale(vector(v)?.x, true),
            20..=22 => return Err("only a character walks and jumps".into()),
            _ => return Err("unknown body setting".into()),
        }
        Ok(())
    }

    fn colliders(&mut self, id: i64, mut f: impl FnMut(&mut Collider)) -> Result<(), String> {
        for c in self.body(id)?.colliders().to_vec() {
            f(&mut self.sim.colliders[c]);
        }
        self.body_mut(id)?.wake_up(true);
        Ok(())
    }

    /// 0 pose as shown (position, quaternion), 1 velocity and spin, 2 whether it stands on the
    /// ground, sleeps, and its mass.
    pub fn get(&self, id: i64, what: i64) -> Result<Vec<f64>, String> {
        let body = self.body(id)?;
        let b = &self.bodies[&id];
        Ok(match what {
            0 => numbers(&self.shown(b)).to_vec(),
            1 => {
                let (v, w) = (b.character.as_ref().map_or(body.linvel(), |c| c.velocity), body.angvel());
                let w = w * 1f32.to_degrees();
                [v.x, v.y, v.z, w.x, w.y, w.z].map(f64::from).to_vec()
            }
            2 => vec![b.character.as_ref().is_some_and(|c| c.grounded) as u8 as f64, body.is_sleeping() as u8 as f64, body.mass() as f64],
            _ => return Err("unknown body value".into()),
        })
    }

    fn shown(&self, b: &Body) -> Pose {
        if b.before == b.now { b.now } else { b.before.lerp(&b.now, (self.rest / STEP) as f32) }
    }

    pub fn follow(&mut self, id: i64, node: i64, offset: [f64; 3]) -> Result<(), String> {
        let offset = vector(offset)?;
        let b = self.bodies.get_mut(&id).ok_or_else(gone)?;
        (b.follow, b.stale) = ((node >= 0).then_some((node, offset)), true);
        Ok(())
    }

    /// Where followed bodies are now, for those whose mesh is somewhere else.
    pub fn collect_moved(&mut self) -> usize {
        let (mut nodes, mut poses) = std::mem::take(&mut self.moved);
        nodes.clear();
        poses.clear();
        let between = (self.rest / STEP) as f32;
        for b in self.bodies.values_mut() {
            let Some((node, offset)) = b.follow else { continue };
            let moving = b.before != b.now;
            if !moving && !b.stale {
                continue;
            }
            // Once it rests, its last place is still to be shown.
            b.stale = moving;
            let mut pose = if moving { b.before.lerp(&b.now, between) } else { b.now };
            pose.translation += pose.rotation * offset;
            nodes.push(node);
            poses.extend(numbers(&pose));
        }
        self.moved = (nodes, poses);
        self.moved.0.len()
    }

    fn tell(&mut self, (a, b): (i64, i64), began: bool, sensor: bool) {
        if self.contacts.len() == MAX_CONTACTS {
            self.contacts.pop_front();
        }
        self.contacts.push_back(Contact { a, b, began, sensor });
    }

    pub fn next_contact(&mut self) -> Option<Contact> {
        self.contacts.pop_front()
    }

    pub fn step(&mut self, dt: f64) -> Result<i64, String> {
        if !dt.is_finite() || dt < 0.0 {
            return Err(format!("time cannot pass by {dt} seconds"));
        }
        self.rest += dt.min(MOST);
        let mut steps = 0;
        // A hair of tolerance, so that frames of exactly one step take one step each.
        while self.rest >= STEP - 1e-9 {
            self.rest = (self.rest - STEP).max(0.0);
            self.step_once();
            steps += 1;
        }
        Ok(steps)
    }

    fn step_once(&mut self) {
        let characters: Vec<i64> = self.bodies.iter().filter(|(_, b)| b.character.is_some()).map(|(id, _)| *id).collect();
        for id in characters {
            self.step_character(id);
        }
        let events = Events(Mutex::default());
        self.sim.step_with_events(&(), &events);
        for b in self.bodies.values_mut() {
            let pose = *self.sim.bodies[b.handle].position();
            (b.before, b.now) = (b.now, pose);
        }
        for event in events.0.into_inner().unwrap_or_else(|e| e.into_inner()) {
            let (Some(a), Some(b)) = (self.owners.get(&event.collider1()).copied(), self.owners.get(&event.collider2()).copied()) else { continue };
            // A character keeps its distance, so its contacts come from its own movement.
            let character = [a, b].iter().any(|id| self.bodies[id].character.is_some());
            if a == b || (character && !event.sensor()) {
                continue;
            }
            self.touch((a.min(b), a.max(b)), event.started(), event.sensor());
        }
    }

    fn touch(&mut self, pair: (i64, i64), began: bool, sensor: bool) {
        let count = self.touching.entry(pair).or_insert((0, sensor));
        let was = count.0;
        count.0 = if began { was + 1 } else { was.saturating_sub(1) };
        let is = count.0;
        if is == 0 {
            self.touching.remove(&pair);
        }
        if (was == 0) != (is == 0) {
            self.tell(pair, began, sensor);
        }
    }

    fn step_character(&mut self, id: i64) {
        let dt = STEP as f32;
        let b = self.bodies.get_mut(&id).expect("listed");
        let (handle, mut c) = (b.handle, b.character.take().expect("a character"));
        let gravity = self.sim.gravity.y;
        let body = &self.sim.bodies[handle];
        let pose = *body.position();
        let groups = body.colliders().first().map(|h| self.sim.colliders[*h].collision_groups()).unwrap_or_default();
        let filter = QueryFilter::default().exclude_rigid_body(handle).exclude_sensors().groups(groups);

        // What it stands on carries it along.
        let (mut carry, mut under) = (Vector::ZERO, None);
        if c.grounded {
            let reach = c.shape.compute_local_aabb().half_extents().y + 0.1;
            let down = Ray::new(pose.translation, -Vector::Y);
            let below = self.sim.cast_ray(&down, reach + 0.3, true, filter);
            let below = below.and_then(|(h, _)| self.sim.colliders[h].parent()).filter(|h| self.sim.bodies[*h].is_kinematic());
            if let Some(ground) = below {
                carry = self.sim.bodies[ground].velocity_at_point(pose.translation - Vector::Y * reach);
                under = Some(ground);
            }
        }

        c.aloft = if c.grounded { 0.0 } else { c.aloft + dt };
        let mut up = if c.grounded { 0.0 } else { c.velocity.y + gravity * dt };
        if let Some((speed, age)) = c.jump {
            if c.aloft < LATE {
                // It takes along the speed of what it leaves.
                up = speed + carry.y.max(0.0);
                carry.y = 0.0;
                (c.jump, c.aloft, c.grounded) = (None, LATE, false);
            } else {
                c.jump = (age < EARLY).then_some((speed, age + dt));
            }
        }
        // On the ground it goes level, and is then put down on it.
        let fall = if c.grounded { 0.0 } else { up * dt };
        let mut control = c.control;
        if up > 0.0 {
            control.snap_to_ground = None;
        }
        let wanted = (c.walk + carry) * dt + Vector::Y * fall;
        // The controller adds the speed of what it touches too, but only in steps that hit it.
        // That would count twice, so for its eyes the ground stands still.
        let speeds = under.map(|g| (g, self.sim.bodies[g].linvel(), self.sim.bodies[g].angvel()));
        if let Some((g, ..)) = speeds {
            self.sim.bodies[g].set_linvel(Vector::ZERO, false);
            self.sim.bodies[g].set_angvel(Vector::ZERO, false);
        }
        let mut hits: Vec<CharacterCollision> = Vec::new();
        let moved = control.move_shape(dt, &self.sim.query_pipeline_with_filter(filter), &*c.shape, &pose, wanted, |hit| hits.push(hit));
        if let Some((g, v, w)) = speeds {
            self.sim.bodies[g].set_linvel(v, false);
            self.sim.bodies[g].set_angvel(w, false);
        }
        let stands = if moved.grounded && up <= 0.0 { self.footing(&c, pose.translation + moved.translation, filter) } else { None };

        let mass = self.sim.bodies[handle].mass().max(1.0);
        {
            let sim = &mut self.sim;
            let mut queries = sim.broad_phase.as_query_pipeline_mut(sim.narrow_phase.query_dispatcher(), &mut sim.bodies, &mut sim.colliders, filter);
            control.solve_character_collision_impulses(dt, &mut queries, &*c.shape, mass, &hits);
        }
        let real = moved.translation / dt - carry;
        // Rising stops at a ceiling; falling goes on from the speed it had.
        let blocked = up > 0.0 && moved.translation.y < fall * 0.5;
        c.grounded = stands.is_some();
        c.velocity = Vector::new(real.x, if c.grounded { real.y } else if blocked { 0.0 } else { up }, real.z);
        self.sim.bodies[handle].set_next_kinematic_translation(pose.translation + moved.translation);

        for other in hits.iter().map(|h| h.handle).chain(stands).filter_map(|h| self.owners.get(&h).copied()).collect::<Vec<_>>() {
            if c.touching.insert(other, 0).is_none() {
                self.touch((id.min(other), id.max(other)), true, false);
            }
        }
        let mut over: Vec<i64> = Vec::new();
        c.touching.retain(|other, age| {
            *age += 1;
            if *age > LINGER {
                over.push(*other);
            }
            *age <= LINGER
        });
        over.sort_unstable();
        for other in over {
            self.touch((id.min(other), id.max(other)), false, false);
        }
        self.bodies.get_mut(&id).expect("listed").character = Some(c);
    }

    /// What is right below, if it is flat enough to stand on. The controller itself calls anything
    /// ground that is not quite a wall.
    fn footing(&self, c: &Character, at: Vector, filter: QueryFilter) -> Option<ColliderHandle> {
        let flat = c.control.max_slope_climb_angle.cos() - 1e-3;
        let options = ShapeCastOptions { max_time_of_impact: 0.07, stop_at_penetration: true, ..Default::default() };
        let hit = self.sim.cast_shape(&Pose::from_translation(at), -Vector::Y, &*c.shape, options, filter);
        // On the edge of a step the capsule touches at an angle, so the middle counts too.
        hit.filter(|(_, h)| h.normal1.y >= flat).map(|(c, _)| c).or_else(|| {
            let reach = c.shape.compute_local_aabb().half_extents().y + 0.35;
            self.sim.cast_ray_and_get_normal(&Ray::new(at, -Vector::Y), reach, true, filter).filter(|(_, h)| h.normal.y >= flat).map(|(c, _)| c)
        })
    }

    /// The first body along a ray, or along the way of a ball: where, its normal there, how far.
    pub fn cast(&self, radius: f64, ray: &[f64; 7], ignore: i64) -> Result<Option<(i64, [f64; 7])>, String> {
        let from = vector([ray[0], ray[1], ray[2]])?;
        let direction = vector([ray[3], ray[4], ray[5]])?;
        let length = at_least_0("the length of a ray", ray[6].min(1e8))?;
        if direction.length() < 1e-9 {
            return Err("a ray needs a direction".into());
        }
        let direction = direction.normalize();
        let radius = at_least_0("a radius", radius)?;
        let mut filter = QueryFilter::default().exclude_sensors();
        if let Some(b) = self.bodies.get(&ignore) {
            filter = filter.exclude_rigid_body(b.handle);
        }
        let hit = if radius > 0.0 {
            let options = ShapeCastOptions { max_time_of_impact: length, stop_at_penetration: true, ..Default::default() };
            let hit = self.sim.cast_shape(&Pose::from_translation(from), direction, &Ball::new(radius), options, filter);
            // `1` is the shape that was hit, `2` the ball.
            hit.map(|(c, h)| (c, h.time_of_impact, h.normal1, h.witness1))
        } else {
            let ray = Ray::new(from, direction);
            let hit = self.sim.cast_ray_and_get_normal(&ray, length, true, filter);
            hit.map(|(c, h)| (c, h.time_of_impact, h.normal, ray.point_at(h.time_of_impact)))
        };
        Ok(hit.and_then(|(c, distance, n, p)| Some((*self.owners.get(&c)?, [p.x, p.y, p.z, n.x, n.y, n.z, distance].map(f64::from)))))
    }
}

fn numbers(p: &Pose) -> [f64; 7] {
    let (t, r) = (p.translation, p.rotation);
    [t.x, t.y, t.z, r.x, r.y, r.z, r.w].map(f64::from)
}

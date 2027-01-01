# Physics (`physics`)

Rigid bodies, characters, contacts and rays in three dimensions, built on
[Rapier](https://rapier.rs) (Apache-2.0). It neither draws nor needs a window: a server can run a
world as well as a game can. Only programs that use `physics` link it, and it does not link the
frontend.

```keel
fn main() !Error {
  world := physics.world(9.81)
  world.add_fixed(physics.cuboid(20.0, 1.0, 20.0), 0.0, -0.5, 0.0)?
  ball := world.add_dynamic(physics.ball(0.5), 0.0, 5.0, 0.0)?
  for i in 0..120 { world.step(1.0 / 60.0)? }
  print(world.position(ball)?.y)
}
```

Units are metres, kilograms and seconds; angles are degrees; y points up.

## Bodies

| Call | Body |
|---|---|
| `add_fixed` | never moves: floors, walls |
| `add_dynamic` | falls, tumbles and is pushed around |
| `add_kinematic` | moves only as told by `set_velocity` and `set_spin`, and pushes what is in its way: lifts, doors |
| `add_character` | an upright capsule that walks; see below |

Shapes are `cuboid(width, height, depth)`, `ball(radius)`, `capsule(radius, height)`,
`cylinder(radius, height)`, `hull(points)` and `triangles(points, corners)`. Triangles make a
surface for fixed and kinematic bodies, such as a landscape. `attach` gives a body another shape.

- **Moving:** `place`, `turn`, `set_velocity`, `set_spin`, `push` (an impulse), `set_force`
  (lasts until changed).
- **Settings:** `set_mass`, `set_friction`, `set_bounce`, `set_damping`, `set_gravity_scale`,
  `lock_turning`, `set_fast` (for small, fast bodies and thin walls), `set_sensor`, `set_layers`.
- **Reading:** `position`, `pose`, `velocity`, `spin`, `mass`, `sleeping`, `grounded`.

A `Body` is a plain value. After `remove` it still exists, but calls that take it return an error;
`has` tells.

## Time

`step(dt)` lets that many seconds pass, in steps of 1/60 second, and keeps the rest for the next
call. Motion is therefore the same at any frame rate, and positions are read between the last two
steps so that it looks even. At most a quarter of a second counts in one call: after a long pause
the world goes on from where it was.

## Characters

```keel
hero := world.add_character(0.3, 1.8, 0.0, 0.9, 0.0)?
world.set_climb(hero, 46.0, 0.3)?     // steepest slope, highest step
world.walk(hero, 1.5, 0.0)?           // until told otherwise
world.jump(hero, 1.1)?                // this high
```

Characters climb slopes and steps, slide along walls, ride on moving ground and push what is loose.
A jump also counts just before landing and just after leaving an edge. `position` is the middle of
the capsule, half its height above the feet.

## Contacts and rays

`contacts()` returns what began or stopped touching since the last call. A sensor stops nothing
but is reported, which is what pickups and zones need:

```keel
for c in world.contacts()? {
  if c.began && c.has(hero) { print(c.sensor) }   // c.other(hero) is what was touched
}
match world.ray(from, down, 100.0, hero)? {       // ignores the hero; physics.nobody() ignores none
  Some(hit) => print(hit.distance)                // and hit.body, hit.point, hit.normal
  None => {}
}
```

`sweep` does the same for a ball moving along the ray, such as a camera that is to stay out of walls.

## Showing a world

Tie bodies to meshes once, then move the ones that changed on each `frame` event:

```keel
world.follow(crate, win.mesh_index("#view", "Crate")?, 0.0, 0.0, 0.0)?
// each frame
world.step(ev.dt)?
moved := world.moved()?
win.set_poses("#view", moved.meshes, moved.poses)?
```

Bodies at rest are left out, so a world that has come to rest costs almost nothing.

## Limits

There are no joints (hinges, springs, ropes), vehicles, soft bodies or ragdolls. A world belongs to
one task. Results repeat exactly on the same machine and build; equality between processor types
is not promised.

`physics` is a module name of the standard library. A project with a file `physics.kl` of its own
has to rename it (E503).

[examples/physics_drop.kl](../examples/physics_drop.kl) runs without a window, and
[examples/outpost](../examples/outpost/) is a game.

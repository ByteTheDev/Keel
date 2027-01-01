# Outpost

A small island to run around on, written entirely in Keel: an animated hero, physics, a third-person
camera, a slope, stairs, a lift, crates and balls to push, and coins to find.

```sh
keel app run examples/outpost
keel app test examples/outpost
keel app render examples/outpost --script examples/outpost/e2e.json
```

W A S D or the arrow keys walk, Shift runs, Space jumps, dragging looks around and scrolling zooms.

- `src/level.kl` is the island, `src/game.kl` the rules (no window, so the tests run it alone) and
  `src/main.kl` the window.
- `assets/hero.glb` (16 joints; Idle, Walk, Run, Jump, Cheer; a blink morph target) and
  `assets/windmill.glb` are original work made by `assets/make_models.py`, under the same
  [MIT licence](../../LICENSE) as Keel.

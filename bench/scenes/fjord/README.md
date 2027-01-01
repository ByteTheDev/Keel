# Fjord: one scene in Keel and in Blood

![Fjord](still.jpg)

A 24-second flight down a mountain fjord at dusk: eroded mountains, rings 900 metres across
standing in the water, villages, drifting lanterns, mist, a ringed planet and a lake that reflects it all.
Everything is computed; there are no models or image files. The camera banks, zooms and
shakes, and the lens adds motion blur, depth of field with moving focus, bloom, sun rays, flare,
dispersion, barrel distortion, vignette and grain.

Both programs run the same five GPU passes with the same camera formulas. Single frames match at
58 dB PSNR, which cannot be told apart by eye.

## Results

1 January 2027. Apple M6, 24 GB, macOS 27.3. Keel 0.3.0 (`43b262d`), Blood 0.0.30. Off the screen, no
window. Median of 5 rounds of 48 frames, waiting for every frame; ranges are in [results.json](results.json).

| | Keel | Blood | Blood, fast maths |
|---|---:|---:|---:|
| 1920x804: time per frame | 15.5 ms | 19.3 ms | 16.3 ms |
| 1920x804: GPU time per frame | 14.0 ms | 17.3 ms | 13.2 ms |
| 1920x804: CPU time per frame | 0.30 ms | 0.08 ms | 0.11 ms |
| 1920x804: peak memory | 60 MiB | 47 MiB | 47 MiB |
| 3840x1608: time per frame | 60.3 ms | 74.9 ms | 59.5 ms |
| 3840x1608: GPU time per frame | 51.6 ms | 64.3 ms | 51.4 ms |
| 3840x1608: CPU time per frame | 0.40 ms | 0.09 ms | 0.09 ms |
| 3840x1608: peak memory | 119 MiB | 106 MiB | 106 MiB |
| Start, draw one frame, exit | 46 ms | 55 ms | 54 ms |

- **Speed.** Blood's shader package asks for Metal's safe maths, and Keel's engine uses Metal's
  default, fast maths. That setting explains the gap: with fast maths Blood draws as fast as Keel,
  within the spread between rounds.
- **Memory.** Keel's peak is 13 MiB above Blood's at both sizes. It was 123 and 195 MiB before new
  textures were zeroed by copies instead of a render pass, and before the UI renderer's own textures
  waited for its first frame.
- **CPU.** Blood uses about a quarter of Keel's CPU time. Its program talks to Metal directly, while
  Keel's goes through wgpu, which validates and tracks every command.
- **One submission.** The Keel program records its passes in a batch. With only five passes this made
  no measurable difference here; with 100 small passes a frame it halved the CPU time.
- **Size.** The Keel program is 77 KB and needs the 17.5 MB `libkeel_frontend`. Blood's is 683 KB and needs only the system.

The desktop was in use, which lengthens the time per frame for all three. GPU time is what the driver
charged to each process, so it leaves the others' work out. Memory includes GPU memory. Shaders were
already in the system's cache.

## What each language had to offer

- Blood has no 3D engine. Its `shader` package turns WGSL into Metal but has no textures, so the
  lens passes are written by hand in Metal (`lens.metal`), and `metal.blood` declares the Metal calls.
- Keel compiled both WGSL files as they are. The passes are compute shaders in both programs: the Keel
  one dates from when `GpuDevice.render` could not take bindings (`render_with` now does). Keel also has
  a 3D scene engine, which this scene does not use.

## Repeating it

```sh
cargo build --release --manifest-path ../../../compiler/Cargo.toml
cargo build --release --manifest-path ../../../engine/Cargo.toml
../../../compiler/target/release/keel build keel -o /tmp/fjord-keel
(cd blood && blood build fjord.main --release -o /tmp/fjord-blood)
/tmp/fjord-blood wgsl > shaders/world.gen.wgsl    # only after changing world.wgsl
python3 run.py /tmp/fjord-keel /tmp/fjord-blood   # about two minutes
```

For a film, pipe `film 1920 804 0 720 30` into `ffmpeg -f rawvideo -pix_fmt rgba -s 1920x804 -r 30 -i - out.mp4`.
The Keel program needs `KEEL_UI_SCRIPT` set to a file containing `[]`, or it opens a small window.

Not measured: other machines, drawing to a window, energy use and the first run with cold shader caches.

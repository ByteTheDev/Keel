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

1 January 2027. Apple M6, 24 GB, macOS 27.3. Keel 0.3.0 (`fd4204a`), Blood 0.0.30. Off the screen, no
window. Median of 5 rounds of 48 frames, waiting for every frame; ranges are in [results.json](results.json).

| | Keel | Blood | Blood, fast maths |
|---|---:|---:|---:|
| 1920x804: time per frame | 16.0 ms | 19.9 ms | 15.6 ms |
| 1920x804: GPU time per frame | 13.5 ms | 15.7 ms | 12.7 ms |
| 1920x804: CPU time per frame | 0.38 ms | 0.08 ms | 0.08 ms |
| 1920x804: peak memory | 123 MiB | 47 MiB | 47 MiB |
| 3840x1608: time per frame | 60.2 ms | 75.8 ms | 60.3 ms |
| 3840x1608: GPU time per frame | 48.9 ms | 57.7 ms | 47.0 ms |
| 3840x1608: CPU time per frame | 0.41 ms | 0.09 ms | 0.08 ms |
| 3840x1608: peak memory | 195 MiB | 106 MiB | 106 MiB |
| Start, draw one frame, exit | 45 ms | 56 ms | 48 ms |

- **Speed.** Blood's shader package asks for Metal's safe maths, and Keel's engine uses Metal's
  default, fast maths. That setting explains the gap: with fast maths Blood draws as fast as Keel.
- **Memory and CPU.** Blood uses less of both. Its program talks to Metal directly, while Keel's GPU API
  comes with the whole `frontend` engine and submits each pass separately.
- **Size.** The Keel program is 77 KB and needs the 17.7 MB `libkeel_frontend`. Blood's is 683 KB and needs only the system.

The desktop was in use and took about 40% of the GPU, which lengthens the time per frame for all three.
GPU time is what the driver charged to each process, so it leaves the others' work out. Memory includes
GPU memory. Shaders were already in the system's cache. Keel's engine checks for a finished frame once a
millisecond, which can add up to that much to its time per frame.

## What each language had to offer

- Blood has no 3D engine. Its `shader` package turns WGSL into Metal but has no textures, so the
  lens passes are written by hand in Metal (`lens.metal`), and `metal.blood` declares the Metal calls.
- Keel compiled both WGSL files as they are. `GpuDevice.render` cannot take bindings, so the passes are
  compute shaders in both programs. Keel also has a 3D scene engine, which this scene does not use.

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

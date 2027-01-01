# 3D models, animation and physics: measurements

1 January 2027. Apple M6, 24 GB, macOS 27.3, Metal, 120 Hz display. **Old** is v0.0.3
(`d201e82`), **new** is this version. Both used release engines and their own compiler to build the
same program, [objects.kl](objects.kl). The machine was in ordinary use (load average 4 to 6).

## Old against new

GPU benchmark without a window (`cargo bench -p rendrix-gfx --bench scene3d`), 512x512, one run
each, middle estimate with its 95% interval:

| 1,000 boxes | Old | New | Change |
|---|---:|---:|---:|
| as separate meshes | 5.07 ms (4.59 to 5.54) | 1.75 ms (1.73 to 1.76) | -65% |
| as copies of one mesh | 0.635 ms (0.623 to 0.654) | 0.601 ms (0.598 to 0.604) | -5% |

In a window of 960x600; median of 4 (start: 12), with lowest and highest:

| | Old | New |
|---|---:|---:|
| Start to first frame, and exit | 258 ms (254 to 272) | 261 ms (249 to 269) |
| Memory after start | 81.4 MiB | 81.2 MiB |
| At rest, 20 objects: CPU | 1.1% (0.6 to 1.4) | 2.0% (0.3 to 3.1) |
| At rest: memory | 94.6 MiB | 94.8 MiB |
| 1,000 meshes: CPU per frame | 11.1 ms (10.6 to 12.8) | 8.0 ms (7.8 to 9.6) |
| 1,000 meshes: memory | 118 MiB | 118 MiB |
| 1,000 copies: CPU per frame | 7.4 ms (7.1 to 7.9) | 8.0 ms (7.4 to 8.2) |
| 1,000 copies: memory | 99 MiB | 101 MiB |
| Program moves 1,000 meshes: CPU per frame | 10.8 ms (10.5 to 11.2) | 8.1 ms (7.4 to 8.6) |
| Frame time in all of these, median | 8.3 ms | 8.3 ms |

The median frame time is the display's rate, so it only shows that both keep up. CPU counts all threads
and includes waiting for the display in the driver.

**Possible regressions.** CPU at rest and CPU per frame with 1,000 copies have higher medians. The
ranges overlap, the GPU benchmark of the copies shows no loss, and CPU as a share of time was the
same for the copies (87.5% and 86.8%). Longer runs meant to settle both were not completed, so they are open.

**Size.** `libkeel_frontend` grew from 17,393,664 to 17,544,256 bytes (+0.9%). `libkeel_physics` is
2,156,608 bytes and only goes with programs that use it. A program without a window or physics is
byte for byte the same as before (34,168 bytes) and links only the system library.

## New, so without a comparison

- **Physics alone** ([falling.kl](falling.kl)): 1,000 boxes falling into a heap take 0.40 ms a step
  in the first second (worst step 0.83 ms) and 0.27 ms in the next. At rest a step takes 4 µs.
- **On screen** ([crowd.kl](crowd.kl)): 100 animated models with an animator each, 1,000 simulated
  boxes, and 1,000 meshes placed with `set_poses` each ran at about the display's 120 Hz (172 to 174 frames in
  1.5 s, one run each). Their CPU cost was not measured.

## Repeating it

`run.py` opens a window on top of everything else about 60 times, for up to 3 seconds each. A covered
window is drawn at a reduced rate, which spoils the figures; such runs (10 here) are repeated.

```sh
keel build bench/reports/3d-physics/objects.kl -o new     # and -o old with the old compiler
python3 bench/reports/3d-physics/run.py old new 4
keel run bench/reports/3d-physics/falling.kl              # no window
```

## Not measured

Linux, Windows, other GPUs, battery use, and scenes larger than these.

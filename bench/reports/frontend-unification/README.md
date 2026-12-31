# Keel + Rendrix Unification: Performance & Visual Comparison

Measured on macOS arm64 (Metal) comparing the original release TypeScript/QuickJS `rendrix-runtime`
against the unified release native Keel compiler and `libkeel_frontend.dylib` (fat LTO, stripped).

## Source commits synchronized

| Repository / Branch | Commit Hash |
|---|---|
| Keel `origin/main` | `84c708170e09d4793faf421ebe28b34542eb8de6` |
| Rendrix `origin/main` | `487a8ddec1c4bbe6b9b4b85e2665ec983330e3c9` |
| Rendrix showcase / rendering upgrade (`dashing-tadpole`) | `59113fb4c11d1e88ee46c0da66eb719269b44a80` |
| Local Rendrix pre-sync `main` | `a2d5fb4ded995e1f8a6ce0a1124770dc76ac826b` |

## Performance comparison (release vs release)

| Metric | Original TypeScript + QuickJS | Unified Native Keel + Rendrix | Improvement |
|---|---:|---:|---:|
| Showcase startup + first frame (1440×900, median of 3) | 2,486.2 ms | **89.5 ms** | **27.8× faster** |
| Showcase startup CPU time | 1,100 ms | **90 ms** | **12.2× less CPU** |
| Showcase startup peak RSS | 247.16 MB | **94.55 MB** | **2.61× less memory** |
| Minimal app startup + first frame (`native_counter.kl`) | — | **34.1 ms** (36.16 MB RSS) | — |
| Full 4-shot showcase sequence (incl. 6,300 ms scripted waits) | 8,904.7 ms (2,605 ms active) | **6,563.5 ms** (**264 ms** active) | **9.9× less active time** |
| Full 4-shot showcase CPU time | 2,240 ms | **470 ms** | **4.77× less CPU** |
| Full 4-shot showcase peak RSS | 247.45 MB | **106.95 MB** | **2.31× less memory** |
| 2-second idle CPU time | 160 ms | **10 ms** | **16.0× less idle CPU** |
| 2-second idle peak RSS | 31.67 MB | **23.84 MB** | **24.7% less memory** |
| Application logic (5M iterations) | 172.7 ms / 31.83 MB RSS | **52.5 ms / 1.42 MB RSS** | **3.3× faster, 22× less RAM** |
| Engine shared binary size (release LTO) | 18.01 MB (`rendrix-runtime`) | **15.27 MB** (`libkeel_frontend.dylib`) | **15.2% smaller** |
| Showcase app executable size | bundled JS/TS + runtime | **135.6 KB** (+ shared lib) | — |
| Backend-only Keel binary (`hello.kl --size`) | N/A | **34.4 KB** (zero engine link) | Zero graphics overhead |
| Showcase build time (prebuilt engine) | Oxc TS compile + bundle | **402.5 ms** | Native C11 compile |
| Backend warm cached rebuild (`hello.kl`) | N/A | **5.0 ms** (332.3 ms cold) | — |

## Visual comparison (1440×900 offscreen Metal)

All four interactive showcase states were captured at 1440×900. Correction: they are **not**
identical; see [the restoration report](../frontend-restoration/README.md#rendering-against-the-original).

| State | Original TS/QuickJS Baseline | Unified Native Keel |
|---|---|---|
| Hero (Studio PBR 3D + Liquid Glass + Bento) | [baseline/01-hero.png](baseline/01-hero.png) | [native/01-hero.png](native/01-hero.png) |
| Cyber Environment Switch | [baseline/02-cyber.png](baseline/02-cyber.png) | [native/02-cyber.png](native/02-cyber.png) |
| Top-Layer Popover Inspector | [baseline/03-popover.png](baseline/03-popover.png) | [native/03-popover.png](native/03-popover.png) |
| Top-Layer Modal `<dialog>` + `::backdrop` Blur | [baseline/04-modal.png](baseline/04-modal.png) | [native/04-modal.png](native/04-modal.png) |

Visual parity includes ACES Filmic PBR 3D (with fixed CCW outward winding on procedural `torusKnot`),
Dual-Kawase Liquid Glass refraction and dispersion, all 8 WGSL shader presets, superellipse
`corner-shape`, WAAPI `spring()` / `linear()` animations, 4×4 SSAA SVG & Canvas 2D `Path2D`,
and native top-layer `<dialog>` and `popover` UI—with `0` renderer errors and `0 unsafe items` in
`keel audit`.

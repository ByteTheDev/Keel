# Vendored cosmic-text 0.14.2

This is the published `cosmic-text` 0.14.2 crate from crates.io with the changes below, each
marked `RENDRIX:` in the source. It is wired in through `[patch.crates-io]` in
`engine/Cargo.toml`. The upstream tests, benches, sample fonts and scripts were left out.

1. **Font variations.** `src/glyph_cache.rs` adds `variation_flags(&[(tag, value)])`, which
   registers a set of axis values and returns `CacheKeyFlags` holding its id in bits 16..32, and
   `variations_of(flags)`. Those flags already travel from `Attrs::cache_key_flags` through shaping
   into each glyph's `CacheKey`. So:
   - `src/shape.rs` (`shape_fallback`) shapes with the axes applied to a clone of the rustybuzz face,
     which changes the advances of variable fonts.
   - `src/swash.rs` passes the axes to the swash scaler when rasterising or outlining.
   - `src/attrs.rs` (`Attrs::compatible`) compares the flags, so spans with different variations
     shape separately.

   Rendrix sets the flags from `font-variation-settings` and from `font-weight`, as `wght` (see
   `variation_flags_for` in `rendrix-gfx/src/text.rs`).
2. **Weight matching within a family.** `src/font/fallback/mod.rs` (`default_font_match_key`)
   takes the requested family's face at the closest weight. Upstream only accepted an exact weight
   match. A family with a single face, such as one `@font-face` or a variable font, therefore lost
   bold or light text to another family that had that exact weight.
3. **Italics.** `src/attrs.rs` (`Attrs::matches`) and `src/font/system.rs` (`FontMatchKey`) keep faces of
   another style as candidates, sorted last. Upstream dropped them, so italic text in a family without an italic
   face moved to an unrelated font. `src/shape.rs` marks an upright face used for italic text with
   `FAKE_ITALIC`, and `src/swash.rs` slants outlines by the same 14° as bitmaps.
4. **Fallback fonts at any weight.** `src/font/fallback/mod.rs` (`closest_face`) takes the closest style and
   weight of a script or common fallback family. Upstream needed the exact weight.
5. **macOS fallback lists.** `src/font/fallback/macos.rs` puts Apple Color Emoji before Menlo, reads the parts of
   locales such as `ja-JP` and `zh-Hant-TW`, and falls back to Hiragino Sans GB and Heiti, because PingFang's
   file cannot be read by applications.
6. **Variation axes no longer leak.** `src/swash.rs` clears the scaler's coordinates before setting the axes.
   Otherwise a glyph kept the weight of the glyph rasterised before it.
7. **Shaping plan cache.** `src/shape.rs` (`ShapeBuffer::plans`) reuses rustybuzz plans, which are expensive to
   build for a variable font.
8. **Varied face cache.** `src/font/mod.rs` (`Font::rustybuzz_varied`) caches varied `rustybuzz::Face`
   instances per variation-set id so `shape_fallback` does not clone the face and re-run `set_variations`
   on every shaped run; `src/glyph_cache.rs` uses an `RwLock` for `VARIATIONS` to avoid cross-thread
   contention during parallel text prewarming.

Tests, in `rendrix-gfx/src/text.rs`: `variable_fonts_follow_weight_and_variation_settings`,
`a_glyph_does_not_inherit_the_weight_of_the_one_before`, `a_family_without_italics_is_slanted_not_replaced` and
`macos_text_uses_the_system_families_at_every_weight` (macOS only).

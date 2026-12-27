# Layered backgrounds in Rendrix

## A rounded gradient border

Use a transparent border to reserve space for the gradient. The first layer
covers the padding box and hides the middle of the second layer. Both follow
the element’s corner radius.

```css
.panel {
  border: 2px solid transparent;
  border-radius: 18px;
  background:
    linear-gradient(#171923, #10111a) padding-box,
    linear-gradient(120deg in oklab, #a4e4ff, 35%, #7869eb, #ef99cb) border-box;
}
```

The standalone `35%` moves the halfway color between the first two stops.
For a crisp edge, use adjacent stops at the same position. To keep a
divider two pixels wide as the element resizes, try
`linear-gradient(to right, transparent calc(50% - 1px), #7869eb calc(50% - 1px) calc(50% + 1px), transparent calc(50% + 1px))`.

## A pattern that fits the available width

```css
.perforation {
  height: 12px;
  background:
    radial-gradient(circle, #8693ac 2px, transparent 2.5px)
    center / 12px 12px space no-repeat;
}
```

`space` keeps whole tiles and spreads leftover width between them. If only
one fits, its position comes from `background-position`. Use `round` to
resize tiles to fit a whole number of repeats. The two keywords control
horizontal and vertical repetition independently.

## Independent positioning and clipping

```css
.banner {
  padding: 20px;
  border: 4px solid #ffffff33;
  background-image: radial-gradient(circle at 0% 50% in oklch, #6587ff, #17213d);
  background-origin: content-box;
  background-clip: padding-box;
  background-repeat: no-repeat;
  background-color: #17213d;
}
```

The origin sets the box for sizing and positioning. The clip limits paint.
In the shorthand, one box sets both, and two boxes set origin then clip.
The defaults are `padding-box` for origin and `border-box` for clip.
A fixed layer uses the viewport for positioning.

## Color interpolation and limits

Linear, radial, conic and repeating gradients accept the color interpolation
methods used by `color-mix()`. Try `in oklab` for a perceptual transition,
`in srgb-linear` for a brighter midpoint, or `in hsl longer hue` to take
the longer route around the hue wheel.

The renderer approximates custom interpolation and midpoint hints with
16 straight segments per affected stop pair. Output is sRGB. Patterns that
would exceed 4,096 tiles per layer fall back to a single tile. For dense
stripes, use a repeating gradient within a single full-size layer.

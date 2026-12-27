# Liquid glass

A glass surface bends, tints and lights what is behind it. Rendrix draws it in its own renderer, so it looks
the same on every platform; it is not Apple's system material. There are two ways in, over one
implementation: a CSS function for stylesheets and `rendrix.glass` for TypeScript.

```css
.toolbar {
  border-radius: 28px;
  backdrop-filter: blur(6px) saturate(150%) liquid-glass(refraction 34px, tint rgb(255 255 255 / 0.2));
}
```

```ts
import { glass } from "rendrix";

const g = glass.apply(document.querySelector<HTMLElement>(".toolbar")!, { variant: "clear" });
g.set({ refraction: 60 });
g.dispose(); // the element has its own backdrop-filter again
```

The element stays an element: layout, focus, clicks and assistive technology see no difference.
`examples/liquid-glass` has a panel with live controls and a dock whose buttons flow together.

## `liquid-glass()`

A function for `backdrop-filter`, next to the standard ones. It describes the lens only. Frost is `blur()`, vibrancy is
`saturate()`, the outline is `border-radius` (each corner on its own), and depth is `box-shadow`.

Arguments are `<name> <value>` pairs, separated by commas, in any order. All are optional.

| Argument | Default | Meaning |
|---|---|---|
| `bezel <length>` | `20px` | Width of the curved edge. Inside it the glass is flat. At most half the element is used. |
| `refraction <length>` | `28px` | How far the outermost pixel is displaced. Positive shows what lies further in, negative what lies further out. |
| `dispersion <number>` | `0.15` | Colour fringing at the edge, 0 to 1. |
| `highlight <number>` | `0.6` | Strength of the light on the rim, 0 to 1. |
| `light <angle>` | `-45deg` | Where the light comes from, clockwise from the top. |
| `tint <color>` | `transparent` | Laid over the backdrop, below the content. |
| `merge <length>` | none | Makes the children the glass, see below. |

An unknown, repeated or invalid argument makes the declaration invalid. Browsers do not know the function, so
write a fallback first when a stylesheet is shared, or test for it:

```css
.toolbar { backdrop-filter: blur(16px); }
@supports (backdrop-filter: liquid-glass()) {
  .toolbar { backdrop-filter: blur(6px) liquid-glass(); }
}
```

Every argument is animatable, in transitions, `@keyframes` and against `none`. Keep the functions in the same order in
both states. A press that makes the glass bulge:

```css
.button { transition: backdrop-filter 200ms, transform 200ms; backdrop-filter: blur(4px) liquid-glass(refraction 24px); }
.button:active { transform: scale(0.96); backdrop-filter: blur(4px) liquid-glass(refraction 48px, highlight 1); }
```

## Shapes that flow together

With `merge`, the element draws no glass for its own box. Its element children are the glass, each with
its position, size, `border-radius` and `transform`. Two facing edges join when the gap between them is smaller than the
distance, and start reaching for each other earlier. Move the children and the surface follows:

```css
.dock { position: relative; backdrop-filter: blur(2px) liquid-glass(merge 26px); }
.dock button { border-radius: 32px; background: transparent; transition: transform 500ms; }
.dock.open button:nth-child(2) { transform: translateX(74px); }
```

Colour merged glass with `tint`: a child's `background` stops at the child's own edge. A child that is
`display: none` or `visibility: hidden` is not glass. At most 32 children are drawn, and a rotated child counts with its
bounding box.

## `rendrix.glass`

| Member | |
|---|---|
| `glass.apply(element, options)` | Sets the element's inline `backdrop-filter`. Applying again replaces the first. Returns an object with `set(options)`, `dispose()` and `element`. |
| `glass.css(options)` | The `backdrop-filter` value, for your own rules. |

Options are `variant`, `blur`, `saturation`, `bezel`, `refraction`, `dispersion`, `highlight`, `light` and `merge` as numbers (px,
degrees, or 0 to 1), and `tint` as a CSS colour. `regular`, the default variant, is frosted and tinted for text on top;
`clear` is nearly sharp, for controls over pictures. An unknown name or a value out of range throws.

The design kit (`rendrix/ui`) has the same two as classes: `liquid-glass` and `liquid-glass-clear`.

## Accessibility

`@media (prefers-reduced-transparency: reduce)` matches when `RENDRIX_REDUCED_TRANSPARENCY=1` is set; Rendrix does not
read the operating system's setting yet, as with reduced motion. `glass.apply` and the kit's classes
then draw a solid surface with the same shape. `glass.apply` looks when it is called and on each `set`. In your own
rules, write the media query. Check contrast over the busiest backdrop the glass can meet: nothing
adapts the text colour to it.

## Limits

* Glass sees what is painted before it in the same group. Inside an element with `opacity`, `filter`, another `backdrop-filter`,
  `mask` or a blend mode, that is only the group's own content, as in browsers. Glass on glass is therefore
  best avoided, or built from siblings.
* Under a 3D transform with perspective there is no backdrop.
* An ancestor's `overflow` clips the glass to its rectangle, not to its rounded corners.
* It sees the window's own pixels, not the desktop behind a transparent window.
* Each glass surface copies the frame and, when frosted, blurs it: use `merge` for many small shapes
  close together rather than one surface each. A page with glass is not redrawn partially.

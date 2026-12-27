// Liquid glass: one panel with adjustable optics, and a dock whose buttons flow together.
import { glass, type RendrixGlassOptions } from "rendrix";

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

const panel = $("panel");
const lens = glass.apply(panel);

for (const id of ["refraction", "bezel", "blur", "dispersion"] as const) {
  const input = $<HTMLInputElement>(id);
  input.addEventListener("input", () => lens.set({ [id]: id === "dispersion" ? +input.value / 100 : +input.value }));
}
for (const button of $("variant").querySelectorAll("button")) {
  button.addEventListener("click", () => {
    $("variant").querySelector(".on")?.classList.remove("on");
    button.classList.add("on");
    lens.set({ variant: button.dataset.variant as RendrixGlassOptions["variant"] });
  });
}

panel.addEventListener("pointerdown", (down) => {
  if ((down.target as Element).closest("input, button")) return;
  const { left, top } = panel.getBoundingClientRect();
  const move = (e: PointerEvent) => {
    panel.style.right = "auto";
    panel.style.left = `${left + e.clientX - down.clientX}px`;
    panel.style.top = `${top + e.clientY - down.clientY}px`;
  };
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", () => window.removeEventListener("pointermove", move), { once: true });
});

const dock = $("dock");
glass.apply(dock, { variant: "clear", blur: 2, merge: 26, bezel: 18, tint: "rgb(255 255 255 / 0.12)" });
$("more").addEventListener("click", () => {
  const open = dock.classList.toggle("open");
  $("more").setAttribute("aria-expanded", String(open));
  for (const b of dock.querySelectorAll<HTMLElement>(".extra")) b.tabIndex = open ? 0 : -1;
});

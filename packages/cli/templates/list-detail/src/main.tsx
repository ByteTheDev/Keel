import { render } from "rendrix/jsx-runtime";

interface Plant { name: string; latin: string; room: string; water: string; light: string; notes: string }

const plants: Plant[] = [
  { name: "Swiss cheese plant", latin: "Monstera deliciosa", room: "Living room", water: "Every 8 days", light: "Bright, no direct sun", notes: "Tied to the moss pole in April. It drinks less in winter, so check the soil with a finger first." },
  { name: "Boston fern", latin: "Nephrolepis exaltata", room: "Bathroom", water: "Every 3 days", light: "Half shade", notes: "Brown tips mean the air is too dry. It has been much happier since it moved to the bathroom." },
  { name: "Snake plant", latin: "Dracaena trifasciata", room: "Hall", water: "Every 3 weeks", light: "Anything", notes: "Has survived two house moves and one flood. Leave it alone." },
  { name: "Lemon tree", latin: "Citrus × limon", room: "Balcony", water: "Every 4 days", light: "Full sun", notes: "Bring it inside before the first frost. Four lemons last year, all of them small." },
  { name: "Chinese money plant", latin: "Pilea peperomioides", room: "Kitchen", water: "Every 7 days", light: "Bright, turn it weekly", notes: "Three offshoots are ready to pot up. One is promised to the neighbours." },
  { name: "Peace lily", latin: "Spathiphyllum wallisii", room: "Bedroom", water: "When it droops", light: "Half shade", notes: "Droops dramatically, then recovers an hour after watering." },
];

let selected = plants[0]!;
let query = "";
const list = (<ul aria-label="Plants"></ul>) as HTMLElement;
const detail = (<article aria-live="polite"></article>) as HTMLElement;
const found = () => plants.filter((p) => `${p.name} ${p.latin} ${p.room}`.toLowerCase().includes(query));

function draw(): void {
  const items = found();
  render(
    <>
      {items.map((p) => (
        <li><button aria-current={String(p === selected)} onClick={() => select(p)}>{p.name}<span>{p.room}</span></button></li>
      ))}
      {items.length ? null : <li class="none">No plant matches.</li>}
    </>,
    list,
  );
  render(
    <>
      <h1>{selected.name}</h1>
      <p class="latin">{selected.latin}</p>
      <dl>
        <dt>Room</dt><dd>{selected.room}</dd>
        <dt>Water</dt><dd>{selected.water}</dd>
        <dt>Light</dt><dd>{selected.light}</dd>
      </dl>
      <p>{selected.notes}</p>
    </>,
    detail,
  );
}

function select(plant: Plant): void {
  selected = plant;
  draw();
  (list.querySelector('[aria-current="true"]') as HTMLElement | null)?.focus();
}

document.addEventListener("keydown", (event) => {
  if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
  event.preventDefault();
  const items = found();
  const next = items[Math.max(0, items.indexOf(selected) + (event.key === "ArrowDown" ? 1 : -1))];
  if (next) select(next);
});

const search = (<input type="search" placeholder="Search" aria-label="Search plants" />) as HTMLInputElement;
search.addEventListener("input", () => { query = search.value.trim().toLowerCase(); draw(); });

render(<main><aside>{search}{list}</aside>{detail}</main>, document.getElementById("root")!);
draw();

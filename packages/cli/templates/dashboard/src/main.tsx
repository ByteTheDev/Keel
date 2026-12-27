import { render } from "rendrix/jsx-runtime";

// ---- data: replace with your till or database ---------------------------------------------
interface Day { name: string; date: string; takings: number[]; usual: number[] }
const OPEN = 8; // the first bar is 8 am
const days: Day[] = [
  { name: "Mon", date: "Monday 13 October", takings: [148, 312, 405, 366, 298, 351, 402, 377, 290, 121], usual: [160, 290, 380, 390, 330, 320, 360, 350, 280, 140] },
  { name: "Tue", date: "Tuesday 14 October", takings: [96, 214, 268, 305, 241, 199, 256, 310, 188, 74], usual: [130, 240, 320, 340, 290, 270, 300, 310, 240, 110] },
  { name: "Wed", date: "Wednesday 15 October", takings: [171, 288, 344, 412, 379, 266, 318, 294, 247, 133], usual: [140, 250, 330, 350, 300, 280, 310, 320, 250, 120] },
  { name: "Thu", date: "Thursday 16 October", takings: [152, 341, 498, 527, 316, 384, 459], usual: [150, 270, 350, 370, 320, 300, 330, 340, 270, 130] },
];
interface Product { name: string; shelf: string; sold: number; price: number }
const products: Product[] = [
  { name: "Masonry paint, white, 10 L", shelf: "Yard", sold: 14, price: 38.5 },
  { name: "Wood screws 4 × 40, box of 200", shelf: "Aisle 2", sold: 31, price: 7.2 },
  { name: "Frost-proof outdoor tap", shelf: "Aisle 5", sold: 9, price: 18.95 },
  { name: "Pipe insulation, 15 mm × 2 m", shelf: "Aisle 5", sold: 46, price: 2.4 },
  { name: "Extension lead, 10 m", shelf: "Aisle 3", sold: 8, price: 16.5 },
  { name: "Key cutting", shelf: "Counter", sold: 17, price: 5 },
];
const low = [
  { name: "Pipe insulation, 15 mm", left: 4, note: "about an hour’s worth", order: 120, done: false },
  { name: "Rock salt, 25 kg", left: 0, note: "", order: 40, done: false },
  { name: "Halogen bulbs, GU10", left: 11, note: "gone by Saturday", order: 50, done: false },
  { name: "Mouse traps, pack of 2", left: 6, note: "gone by Monday", order: 24, done: false },
];

// ---- state --------------------------------------------------------------------------------
let day = days.length - 1;
let hour: number | null = null;
let sort: "sold" | "total" | "name" = "total";

const pounds = (n: number) => "£" + Math.round(n).toLocaleString("en-GB");
const sum = (list: number[]) => list.reduce((a, b) => a + b, 0);
const clock = (i: number) => { const h = OPEN + i; return h === 12 ? "noon" : `${h % 12 || 12} ${h < 12 ? "am" : "pm"}`; };

// ---- view ---------------------------------------------------------------------------------
function Head() {
  const d = days[day]!;
  const taken = sum(d.takings);
  const usual = sum(d.usual.slice(0, d.takings.length));
  const gap = taken - usual;
  const until = d.takings.length < d.usual.length ? ` by ${clock(d.takings.length)}` : "";
  const detail = hour !== null && d.takings[hour] !== undefined
    ? `${pounds(d.takings[hour]!)} between ${clock(hour)} and ${clock(hour + 1)}. The usual for that hour is ${pounds(d.usual[hour]!)}.`
    : `${pounds(Math.abs(gap))} ${gap >= 0 ? "more" : "less"} than a usual ${d.date.split(" ")[0]}.`;
  return (
    <header class="head">
      <div class="head-bar">
        <span>Halden Hardware, {d.date}</span>
        <div class="days" role="group" aria-label="Day">
          {days.map((x, i) => <button aria-pressed={String(i === day)} onClick={() => { day = i; hour = null; draw(); }}>{i === days.length - 1 ? "Today" : x.name}</button>)}
        </div>
      </div>
      <h1>{pounds(taken)} taken{until}</h1>
      <p role="status">{detail}</p>
    </header>
  );
}

function Hours() {
  const d = days[day]!;
  const top = Math.max(...days.flatMap((x) => [...x.takings, ...x.usual]));
  return (
    <section class="hours" aria-label="Takings by hour">
      {d.usual.map((usual, i) => {
        const value = d.takings[i];
        return (
          <button class="hour" aria-pressed={String(hour === i)} disabled={value === undefined} onClick={() => { hour = hour === i ? null : i; draw(); }}>
            <span class="value">{value === undefined ? "" : pounds(value)}</span>
            <span class="plot">
              <span class="bar" style={{ height: `${((value ?? 0) / top) * 100}%` }}></span>
              <span class="usual" style={{ bottom: `${(usual / top) * 100}%` }}></span>
            </span>
            <span class="name">{clock(i)}</span>
          </button>
        );
      })}
    </section>
  );
}

function Sold() {
  const rows = [...products].sort((a, b) => (sort === "name" ? a.name.localeCompare(b.name) : sort === "sold" ? b.sold - a.sold : b.sold * b.price - a.sold * a.price));
  const head = (key: typeof sort, label: string, cls = "") => (
    <th class={cls} aria-sort={sort === key ? (key === "name" ? "ascending" : "descending") : null}><button onClick={() => { sort = key; draw(); }}>{label}</button></th>
  );
  return (
    <section>
      <h2>Best sellers this week</h2>
      <table class="sold">
        <thead><tr>{head("name", "Product")}<th><span class="small muted">Shelf</span></th>{head("sold", "Sold", "n")}{head("total", "Takings", "n")}</tr></thead>
        <tbody>
          {rows.map((p) => <tr><td>{p.name}</td><td class="muted">{p.shelf}</td><td class="n">{p.sold}</td><td class="n strong">{pounds(p.sold * p.price)}</td></tr>)}
        </tbody>
      </table>
    </section>
  );
}

function Reorder() {
  return (
    <section>
      <h2>Running out</h2>
      {low.map((item) => (
        <div class="reorder">
          <div>
            <span class="strong">{item.name}</span>
            <p>{item.left ? `${item.left} left, ${item.note}` : <span class="out">None left</span>}</p>
          </div>
          <button class={["btn", item.done ? "btn-ghost" : ""]} onClick={() => { item.done = !item.done; draw(); }}>{item.done ? "Undo order" : `Order ${item.order}`}</button>
        </div>
      ))}
    </section>
  );
}

const root = document.getElementById("root")!;
const page = (<main class="day"></main>) as HTMLElement;

function draw(): void {
  const at = page.scrollTop;
  render(
    <>
      <Head />
      <Hours />
      <p class="key"><i></i>A usual {days[day]!.date.split(" ")[0]}, from the last twelve weeks</p>
      <div class="lower"><Sold /><Reorder /></div>
    </>,
    page,
  );
  page.scrollTop = at;
}

render(page, root);
draw();

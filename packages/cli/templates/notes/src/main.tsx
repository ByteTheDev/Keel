import { render } from "rendrix/jsx-runtime";

interface Note { id: number; title: string; body: string; edited: number; pinned?: boolean }

const DAY = 86_400_000;
const ago = (days: number, hour = 10) => { const d = new Date(Date.now() - days * DAY); d.setHours(hour, 20); return d.getTime(); };

// Shown the first time the app starts. After that, notes come from localStorage.
const samples: Note[] = [
  {
    id: 1, title: "Kitchen shelves", edited: ago(0, 8), pinned: true,
    body: "Wall is 2.34 m from the window frame to the door, not 2.4 like the plan says. Measure again at the top, it leans.\n\nThree shelves at 28 cm deep. The big stockpot is 31 cm across, so it goes on the worktop or we make the lowest one deeper.\n\nOak from Mercer’s is 46 a metre planed. Birch ply with an oak edge would be about a third of that and nobody will see the difference from below.\n\nAsk Dad to bring the long spirit level on Saturday.",
  },
  { id: 2, title: "What the boiler engineer said", edited: ago(0, 7), body: "Pressure should sit between 1 and 1.5 bar. It drops because the expansion vessel is flat, not because there is a leak.\n\nHe can recharge it for 85, or replace it for 210. He would not replace it yet.\n\nNext service due in March." },
  { id: 3, title: "Bread, sixth try", edited: ago(2), body: "75 % water was too much for this flour. Went back to 70 and it finally held its shape.\n\nLeft it in the fridge for 16 hours. Best crust so far. Bottom still pale, so put the tray on the lowest shelf next time." },
  { id: 4, title: "Questions for the surveyor", edited: ago(3), body: "Is the crack above the back door old?\nWho owns the wall on the left?\nHas the loft ever been insulated?\nWhen were the electrics last tested?" },
  { id: 5, title: "Books people keep mentioning", edited: ago(5), body: "The Rings of Saturn (Elif, twice)\nA Month in the Country\nThe one about eels" },
  { id: 6, title: "Lisbon, things we liked", edited: ago(24), body: "The tile museum on a weekday morning. Ferry to Cacilhas at sunset, then grilled fish on the quay. Skip the tram, walk up instead." },
  { id: 7, title: "Bike serial number", edited: ago(41), body: "Under the bottom bracket: WTU 284 C 1179 K. Photo is in the insurance folder." },
];

function load(): Note[] {
  try { return JSON.parse(localStorage.getItem("notes") ?? "") as Note[]; } catch { return samples; }
}
let notes = load();
let query = "";
let removed: Note | null = null;
let undoTimer = 0;

const save = () => localStorage.setItem("notes", JSON.stringify(notes));
const matches = () => notes
  .filter((n) => `${n.title} ${n.body}`.toLowerCase().includes(query.toLowerCase()))
  .sort((a, b) => Number(b.pinned ?? false) - Number(a.pinned ?? false) || b.edited - a.edited);
let selected = matches()[0]?.id ?? 0;

function group(n: Note): string {
  if (n.pinned) return "Pinned";
  const midnight = new Date().setHours(0, 0, 0, 0);
  if (n.edited >= midnight) return "Today";
  if (n.edited >= midnight - 7 * DAY) return "Last 7 days";
  return new Date(n.edited).toLocaleDateString("en-GB", { month: "long", year: "numeric" });
}
function when(n: Note): string {
  const d = new Date(n.edited);
  return n.edited >= new Date().setHours(0, 0, 0, 0)
    ? `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`
    : d.toLocaleDateString("en-GB", { day: "numeric", month: "short" });
}

const rows = (<nav class="rows" aria-label="Notes"></nav>) as HTMLElement;
const page = (<section class="page"></section>) as HTMLElement;
const undo = (<div role="status"></div>) as HTMLElement;

function drawRows(): void {
  const list = matches();
  const at = rows.scrollTop;
  let last = "";
  render(
    <>
      {list.map((n) => {
        const name = group(n);
        const heading = name === last ? null : <h2>{name}</h2>;
        last = name;
        return (
          <>
            {heading}
            <button class="note" aria-current={String(n.id === selected)} onClick={() => { selected = n.id; draw(); }}>
              <b class="truncate">{n.title || "New note"}</b>
              <span class="truncate">{when(n)}  {n.body.split("\n")[0] || "Empty"}</span>
            </button>
          </>
        );
      })}
      {list.length ? null : <p class="none">{query ? `Nothing contains “${query}”.` : "No notes yet. Press New to write one."}</p>}
    </>,
    rows,
  );
  rows.scrollTop = at;
}

function drawPage(focus?: "title"): void {
  const n = notes.find((x) => x.id === selected);
  if (!n) { render(<div class="sheet"><p class="muted">Choose a note, or start a new one.</p></div>, page); return; }
  const title = (<input value={n.title} placeholder="Title" aria-label="Title" />) as HTMLInputElement;
  const body = (<textarea placeholder="Write here" aria-label="Note">{n.body}</textarea>) as HTMLTextAreaElement;
  const count = (<p></p>) as HTMLElement;
  const showCount = () => { const words = n.body.split(/\s+/).filter(Boolean).length; count.textContent = `${words} ${words === 1 ? "word" : "words"}, edited ${when(n)}`; };
  const edit = () => { n.title = title.value; n.body = body.value; n.edited = Date.now(); save(); showCount(); drawRows(); };
  title.addEventListener("input", edit);
  body.addEventListener("input", edit);
  title.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); body.focus(); } });
  showCount();
  render(
    <>
      <div class="page-top">
        {count}
        <button class="btn btn-ghost" onClick={() => { n.pinned = !n.pinned; save(); draw(); }}>{n.pinned ? "Unpin" : "Pin"}</button>
        <button class="btn btn-ghost" onClick={() => remove(n)}>Delete</button>
      </div>
      <div class="sheet">{title}{body}</div>
    </>,
    page,
  );
  if (focus) title.focus();
}

function remove(n: Note): void {
  const list = matches();
  const at = list.indexOf(n);
  notes = notes.filter((x) => x !== n);
  selected = (list[at + 1] ?? list[at - 1])?.id ?? 0;
  removed = n;
  save();
  draw();
  clearTimeout(undoTimer);
  undoTimer = setTimeout(() => { removed = null; drawUndo(); }, 6000);
}

function drawUndo(): void {
  const n = removed;
  render(n ? <div class="undo"><span>Deleted “{n.title || "New note"}”</span><button onClick={() => { notes.push(n); selected = n.id; removed = null; save(); draw(); }}>Undo</button></div> : <></>, undo);
}

function create(): void {
  const n: Note = { id: Math.max(0, ...notes.map((x) => x.id)) + 1, title: "", body: "", edited: Date.now() };
  notes.push(n);
  selected = n.id;
  query = search.value = "";
  save();
  drawRows();
  drawPage("title");
}

function draw(): void {
  drawRows();
  drawPage();
  drawUndo();
}

const search = (<input class="input" type="search" placeholder="Search" aria-label="Search notes" />) as HTMLInputElement;
search.addEventListener("input", () => { query = search.value.trim(); drawRows(); });
document.addEventListener("keydown", (e) => {
  if (!(e.metaKey || e.ctrlKey)) return;
  if (e.key === "n") { e.preventDefault(); create(); }
  if (e.key === "f") { e.preventDefault(); search.focus(); }
});

render(
  <>
  <main class="notes">
    <aside class="list">
      <div class="list-top">{search}<button class="btn btn-primary" onClick={create}>New</button></div>
      {rows}
    </aside>
    {page}
  </main>
  {undo}
  </>,
  document.getElementById("root")!,
);
draw();

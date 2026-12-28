import { render } from "rendrix/jsx-runtime";

// ---- data: replace with your own library --------------------------------------------------
interface Record { title: string; artist: string; year: number; paper: string; ink: string; art: string; low?: boolean; sides: [string, number][][] }

// `art` is SVG on a 100 × 100 sleeve; "currentColor" becomes the ink.
const records: Record[] = [
  { title: "Harbour Lights Out", artist: "The Tidewrights", year: 1974, paper: "#e9dfc7", ink: "#1c3a4a", low: true,
    art: '<circle cx="66" cy="32" r="22" fill="#d8472b"/><path d="M0 54h100M0 60h100M0 66h100" stroke="currentColor" stroke-width="2.4"/>',
    sides: [[["Low Water", 214], ["Harbour Lights Out", 251], ["Salt on the Window", 187], ["Marguerite", 302]], [["Six Fathoms", 233], ["The Lamplighter’s Boy", 198], ["Come Home by Sea", 344]]] },
  { title: "Odd Numbers", artist: "Lena Voss Quintet", year: 1961, paper: "#f0b429", ink: "#17120e",
    art: '<path d="M8 92V44h12v48zM28 92V58h12v34zM48 92V32h12v60zM68 92V50h12v42z" fill="currentColor"/>',
    sides: [[["Seven for Breakfast", 372], ["Odd Numbers", 415], ["Blue Stairs", 288]], [["Eleven Eleven", 451], ["Lena’s Way Home", 336]]] },
  { title: "Paper Weather", artist: "Ada Finch", year: 1998, paper: "#b9cfd6", ink: "#23333a", low: true,
    art: '<path d="M14 12 88 24 60 66z" fill="#f7f5ef"/><path d="M14 12 60 66 40 58z" fill="#dfe7e8"/>',
    sides: [[["Folded", 201], ["Paper Weather", 243], ["Second Post", 176], ["Kite Season", 229]], [["Rain on the Allotment", 265], ["Envelope", 154], ["Goodnight, Tuesday", 307]]] },
  { title: "Motorik Sundays", artist: "Autobahnhof", year: 1977, paper: "#d6331f", ink: "#fff4e6",
    art: '<path d="M38 100 49 40h2l11 60z" fill="currentColor"/><path d="M0 40h100" stroke="currentColor" stroke-width="2"/>',
    sides: [[["Ausfahrt", 642], ["Regen, Radio", 388]], [["Motorik Sundays", 1104]]] },
  { title: "Songs from the Boiler Room", artist: "Ruth & the Radiators", year: 1983, paper: "#2f5d50", ink: "#f3e9d2", low: true,
    art: '<path d="M14 14v44M28 14v44M42 14v44M56 14v44M70 14v44M84 14v44" stroke="currentColor" stroke-width="8" stroke-linecap="round"/>',
    sides: [[["Pressure Drop, Mr Hall", 205], ["Bleed the Valves", 189], ["Cold Tap Blues", 256]], [["Tepid", 178], ["Lagging Behind", 221], ["Pilot Light", 299]]] },
  { title: "Nine Small Moons", artist: "Ikumi Sato", year: 2009, paper: "#221f2e", ink: "#efe6d2",
    art: '<g fill="currentColor"><circle cx="20" cy="46" r="8"/><circle cx="50" cy="46" r="8"/><circle cx="80" cy="46" r="8"/><circle cx="20" cy="66" r="8"/><circle cx="50" cy="66" r="8"/><circle cx="80" cy="66" r="8"/><circle cx="20" cy="86" r="8"/><circle cx="50" cy="86" r="8"/></g><circle cx="80" cy="86" r="8" fill="#e2653b"/>',
    sides: [[["First", 121], ["Second", 144], ["Third and Fourth", 262], ["Fifth", 133]], [["Sixth", 158], ["Seventh", 171], ["Eighth", 129], ["Ninth, Rising", 318]]] },
  { title: "Allotment", artist: "Dennis Okoro", year: 1971, paper: "#dfe3c3", ink: "#33421f", low: true,
    art: '<path d="M50 72V26M50 52C34 52 26 42 26 30c14 0 24 8 24 22zM50 44c0-14 8-24 24-24 0 14-8 24-24 24z" fill="currentColor" stroke="currentColor" stroke-width="3"/>',
    sides: [[["Runner Beans", 194], ["Shed Song", 238], ["Mr Patel’s Marrow", 211]], [["Allotment", 276], ["Frost Warning", 249], ["Dig", 163]]] },
  { title: "Long Division", artist: "Parallel Lines Choir", year: 1989, paper: "#efb8b0", ink: "#6a1424",
    art: '<path d="M-10 100 100 -10M10 110 110 10M30 120 120 30M50 130 130 50" stroke="currentColor" stroke-width="7"/>',
    sides: [[["Carry the One", 227], ["Long Division", 352], ["Remainder", 198]], [["Common Factor", 284], ["Show Your Working", 241]]] },
];

// ---- state --------------------------------------------------------------------------------
let open = records[0]!;
let playing = { record: open, track: 1 };
let running = false;
let position = 83;
let query = "";

const tracks = (r: Record) => r.sides.flat();
const time = (s: number) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;

// This template has no sound files, so a clock stands in for them. To play music, set the src of
// an <audio> element here, call play() and pause() on it, and read its currentTime.
let last = performance.now();
setInterval(() => {
  const now = performance.now();
  if (running) {
    position += (now - last) / 1000;
    if (position >= tracks(playing.record)[playing.track]![1]) skip(1);
    showTime();
  }
  last = now;
}, 250);

function play(record: Record, track: number): void {
  playing = { record, track };
  position = 0;
  running = true;
  draw();
}
function skip(by: number): void {
  if (by < 0 && position > 3) { position = 0; showTime(); return; }
  const count = tracks(playing.record).length;
  playing.track = (playing.track + by + count) % count;
  position = 0;
  draw();
}

// ---- view ---------------------------------------------------------------------------------
function Sleeve(props: { record: Record }) {
  const r = props.record;
  const art = (<span class="sleeve" style={`--paper: ${r.paper}; --ink: ${r.ink}`}></span>) as HTMLElement;
  art.innerHTML = `<svg viewBox="0 0 100 100" fill="none">${r.art.replaceAll("currentColor", r.ink)}</svg>`;
  art.append((<i class={r.low ? "low" : ""}>{r.title}</i>) as HTMLElement);
  return art;
}

// The sleeves are made once; searching only hides the ones that do not match.
const buttons = new Map(records.map((r) => [r, (
  <button class="record" onClick={() => { open = r; draw(); }}>
    <Sleeve record={r} />
    <b class="truncate">{r.artist}</b>
    <span>{r.year}</span>
  </button>
) as HTMLElement]));
const nothing = (<p class="muted"></p>) as HTMLElement;
const shelf = (<div class="sleeves">{[...buttons.values()]}{nothing}</div>) as HTMLElement;
const album = (<aside class="album"></aside>) as HTMLElement;

function drawShelf(): void {
  let found = 0;
  for (const [r, button] of buttons) {
    const match = `${r.title} ${r.artist} ${r.year}`.toLowerCase().includes(query.toLowerCase());
    if (match) found += 1;
    button.style.display = match ? "" : "none";
    button.setAttribute("aria-current", String(r === open));
  }
  nothing.textContent = found ? "" : `Nothing on the shelf matches “${query}”.`;
}

function drawAlbum(): void {
  let n = -1;
  const minutes = Math.round(tracks(open).reduce((sum, t) => sum + t[1], 0) / 60);
  render(
    <>
      <h2>{open.title}</h2>
      <p>{open.artist}, {open.year}. {minutes} minutes</p>
      {open.sides.map((side, i) => (
        <section>
          <h3>Side {"AB"[i]}</h3>
          {side.map(([name, length]) => {
            n += 1;
            const index = n;
            return <button class="track" aria-current={String(playing.record === open && playing.track === index)} onClick={() => play(open, index)}><span>{name}</span><time>{time(length)}</time></button>;
          })}
        </section>
      ))}
    </>,
    album,
  );
}

const Icon = (props: { d: string }) => <svg viewBox="0 0 18 18"><path d={props.d} fill="currentColor" /></svg>;
const PLAY = "M4 2 16 9 4 16z", PAUSE = "M3 2h4v14H3zM11 2h4v14h-4z";

const now = (<p class="truncate"></p>) as HTMLElement;
const clock = (<span></span>) as HTMLElement;
const seek = (<input type="range" min="0" step="1" aria-label="Position in track" />) as HTMLInputElement;
const toggle = (<button class="play"></button>) as HTMLElement;
seek.addEventListener("input", () => { position = seek.valueAsNumber; showTime(); });
toggle.addEventListener("click", () => { running = !running; drawDeck(); });

function showTime(): void {
  const length = tracks(playing.record)[playing.track]![1];
  clock.textContent = `${time(position)} / ${time(length)}`;
  seek.max = String(length);
  seek.value = String(Math.floor(position));
}
function drawDeck(): void {
  now.textContent = `${tracks(playing.record)[playing.track]![0]}, ${playing.record.artist}`;
  toggle.setAttribute("aria-label", running ? "Pause" : "Play");
  render(<Icon d={running ? PAUSE : PLAY} />, toggle);
  showTime();
}
function draw(): void { drawShelf(); drawAlbum(); drawDeck(); }

const search = (<input class="input" type="search" placeholder="Title, artist or year" aria-label="Search records" />) as HTMLInputElement;
search.addEventListener("input", () => { query = search.value.trim(); drawShelf(); });
document.addEventListener("keydown", (e) => {
  if (e.key !== " " || /INPUT|BUTTON/.test((e.target as HTMLElement).tagName)) return;
  e.preventDefault();
  running = !running;
  drawDeck();
});

render(
  <main class="room">
    <section class="shelf">
      <header class="shelf-top"><h1>Records</h1>{search}</header>
      {shelf}
    </section>
    {album}
    <footer class="deck">
      <div class="keys">
        <button aria-label="Previous track" onClick={() => skip(-1)}><Icon d="M2 2h3v14H2zM16 2v14L6 9z" /></button>
        {toggle}
        <button aria-label="Next track" onClick={() => skip(1)}><Icon d="M13 2h3v14h-3zM2 2v14l10-7z" /></button>
      </div>
      <div class="readout"><div class="readout-top">{now}{clock}</div>{seek}</div>
      <label class="volume">Volume <input type="range" min="0" max="100" value="60" /></label>
    </footer>
  </main>,
  document.getElementById("root")!,
);
draw();

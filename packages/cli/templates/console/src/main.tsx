import { render } from "rendrix/jsx-runtime";

// ---- data: sample lines from a parcel-tracking service ------------------------------------
type Level = "debug" | "info" | "warn" | "error";
interface Line { at: number; level: Level; service: string; text: string; fields: { [key: string]: string } }
const LEVELS: Level[] = ["error", "warn", "info", "debug"];
const SERVICES = ["api", "tracking", "labels", "courier-sync", "email"];
const SLOT = 10_000; // one column of the chart
const SLOTS = 60;

let seed = 7;
const pick = (n: number) => { seed = (seed * 48271) % 2147483647; return seed % n; };
const parcel = () => `PX${100000 + pick(899999)}`;

/** One made-up line. Replace this with a file you follow, a socket or a child process. */
function sample(at: number, trouble: boolean): Line {
  const p = parcel(), ms = String(8 + pick(140));
  if (trouble && pick(3) > 0) {
    return pick(3) === 0
      ? { at, level: "error", service: "courier-sync", text: `gave up on depot Leeds after 5 tries, 212 scans not fetched`, fields: { depot: "leeds", tries: "5", cause: "connect ETIMEDOUT 10.4.2.18:443", next_try: "in 60 s" } }
      : { at, level: "warn", service: "courier-sync", text: `depot Leeds did not answer within 2000 ms, trying again`, fields: { depot: "leeds", timeout: "2000 ms", attempt: String(1 + pick(4)) } };
  }
  const options: (() => Line)[] = [
    () => ({ at, level: "info", service: "api", text: `GET /v2/parcels/${p} 200 in ${ms} ms`, fields: { method: "GET", path: `/v2/parcels/${p}`, status: "200", duration: `${ms} ms`, client: "web" } }),
    () => ({ at, level: "info", service: "api", text: `GET /v2/parcels/${p} 200 in ${ms} ms`, fields: { method: "GET", path: `/v2/parcels/${p}`, status: "200", duration: `${ms} ms`, client: "ios" } }),
    () => ({ at, level: "info", service: "tracking", text: `${p} scanned at Bristol, out for delivery`, fields: { parcel: p, depot: "bristol", van: `B${10 + pick(30)}` } }),
    () => ({ at, level: "info", service: "labels", text: `printed ${2 + pick(40)} labels on printer 3`, fields: { printer: "3", format: "4x6 zpl" } }),
    () => ({ at, level: "info", service: "email", text: `sent “Your parcel arrives today” for ${p}`, fields: { parcel: p, template: "arriving-today", provider_ms: ms } }),
    () => ({ at, level: "debug", service: "tracking", text: `cache hit for ${p}, ${2 + pick(50)} s old`, fields: { parcel: p, cache: "hit" } }),
    () => ({ at, level: "debug", service: "courier-sync", text: `fetched ${20 + pick(200)} scans from depot Bristol`, fields: { depot: "bristol", duration: `${ms} ms` } }),
    () => ({ at, level: "warn", service: "labels", text: `${p} has no house number, label printed anyway`, fields: { parcel: p, field: "address.line1" } }),
  ];
  return options[pick(20) === 0 ? 7 : pick(7)]!();
}

const end = Date.now();
const log: Line[] = [];
for (let slot = SLOTS - 1; slot >= 0; slot--) {
  const trouble = slot > 12 && slot < 19;
  const count = 4 + pick(6) + (trouble ? 9 : 0);
  for (let i = 0; i < count; i++) log.push(sample(end - slot * SLOT - SLOT + Math.floor(((i + 0.5) * SLOT) / count), trouble));
}

// ---- state --------------------------------------------------------------------------------
let query = "";
let service = "";
let paused = false;
let slotShown: number | null = null; // the start time of the ten seconds clicked in the chart
let opened: Line | null = null;
const shown = new Set<Level>(["error", "warn", "info"]);

const two = (n: number) => String(n).padStart(2, "0");
const clock = (t: number, ms = false) => { const d = new Date(t); return `${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}${ms ? "." + String(d.getMilliseconds()).padStart(3, "0") : ""}`; };

// ---- view ---------------------------------------------------------------------------------
const levels = (<div class="levels"></div>) as HTMLElement;
const volume = (<div class="volume" role="group" aria-label="Lines over time"></div>) as HTMLElement;
const lines = (<div class="lines"></div>) as HTMLElement;

function draw(): void {
  const q = query.toLowerCase();
  const matching = log.filter((l) => (!service || l.service === service) && (!q || `${l.service} ${l.text}`.toLowerCase().includes(q)));
  const visible = matching.filter((l) => shown.has(l.level));
  const inSlot = slotShown === null ? visible : visible.filter((l) => l.at >= slotShown! && l.at < slotShown! + SLOT);
  const newest = inSlot.slice(-200).reverse();

  render(
    <>
      {LEVELS.map((level) => (
        <label class={level}>
          <input type="checkbox" checked={shown.has(level)} onChange={() => { if (!shown.delete(level)) shown.add(level); draw(); }} />
          {{ error: "Errors", warn: "Warnings", info: "Info", debug: "Debug" }[level]} <span class="count">{matching.filter((l) => l.level === level).length}</span>
        </label>
      ))}
      <p>{slotShown === null ? "Last ten minutes" : `${clock(slotShown)} to ${clock(slotShown + SLOT)}`}</p>
      {slotShown === null ? null : <button class="btn btn-sm" onClick={() => { slotShown = null; draw(); }}>Show all</button>}
    </>,
    levels,
  );

  const first = Math.floor(log.at(-1)!.at / SLOT) - SLOTS + 1;
  const slots = Array.from({ length: SLOTS }, (_, i) => visible.filter((l) => Math.floor(l.at / SLOT) === first + i));
  const top = Math.max(12, ...slots.map((s) => s.length));
  render(
    <>
      {slots.map((slot, i) => {
        const start = (first + i) * SLOT;
        return (
          <button class="slot" aria-label={`${clock(start)}, ${slot.length} lines`} aria-pressed={String(start === slotShown)} onClick={() => { slotShown = slotShown === start ? null : start; draw(); }}>
            {LEVELS.map((level) => <span class={level} style={{ height: `${(slot.filter((l) => l.level === level).length / top) * 88}%` }}></span>)}
          </button>
        );
      })}
    </>,
    volume,
  );

  const at = lines.scrollTop;
  render(
    <>
      {newest.map((l) => (
        <>
          <button class={["line", l.level]} aria-expanded={String(l === opened)} onClick={() => { opened = l === opened ? null : l; draw(); }}>
            <span class="at">{clock(l.at, true)}</span><span class="level">{l.level}</span><span class="service">{l.service}</span><span class="truncate">{l.text}</span>
          </button>
          {l === opened ? <dl class="detail">{Object.entries(l.fields).map(([key, value]) => <><dt>{key}</dt><dd>{value}</dd></>)}</dl> : null}
        </>
      ))}
      {newest.length ? null : <p class="none">No lines match. Tick another level, or clear the search.</p>}
    </>,
    lines,
  );
  lines.scrollTop = at;
}

const search = (<input class="input search" type="search" placeholder="Search, for example a parcel number" aria-label="Search lines" />) as HTMLInputElement;
search.addEventListener("input", () => { query = search.value.trim(); draw(); });
const choose = (
  <select class="select" aria-label="Service">
    <option value="">All services</option>
    {SERVICES.map((s) => <option value={s}>{s}</option>)}
  </select>
) as HTMLSelectElement;
choose.addEventListener("change", () => { service = choose.value; draw(); });
const pause = (<button class="btn">Pause</button>) as HTMLElement;
pause.addEventListener("click", () => { paused = !paused; pause.textContent = paused ? "Resume" : "Pause"; });

render(<main class="viewer"><header class="bar">{search}{choose}{pause}</header>{levels}{volume}{lines}</main>, document.getElementById("root")!);
draw();

setInterval(() => {
  // Reading an open line or a chosen moment holds the list still, like Pause does.
  if (paused || opened || slotShown !== null) return;
  log.push(sample(Date.now(), false));
  if (log.length > 5000) log.shift();
  draw();
}, 1400);

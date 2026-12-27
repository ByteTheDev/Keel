import { render } from "rendrix/jsx-runtime";

// ---- settings of a backup app: replace with your own --------------------------------------
const defaults = {
  name: "Kitchen laptop", atLogin: true, menuBar: true, closing: "keep",
  folders: ["Documents", "Pictures", "Projects"], every: "hour", keep: "90",
  limited: true, limit: 12, wifiOnly: true, onBattery: false,
  notify: "problems", weekly: true, email: "", quiet: true, from: "22:00", to: "07:00",
  oldVersions: 41.2,
};
type Settings = typeof defaults;

let settings: Settings = { ...defaults };
try { settings = { ...defaults, ...JSON.parse(localStorage.getItem("settings") ?? "{}") }; } catch { /* unreadable: use the defaults */ }

/** Save one setting. Pass `redraw` when other controls on the page depend on it. */
function set<K extends keyof Settings>(key: K, value: Settings[K], redraw = false): void {
  settings[key] = value;
  localStorage.setItem("settings", JSON.stringify(settings));
  if (redraw) draw();
}

// ---- controls -----------------------------------------------------------------------------
type Keys<T> = { [K in keyof Settings]: Settings[K] extends T ? K : never }[keyof Settings];

const Row = (props: { label: string; hint?: string; children?: unknown }) => (
  <div class="pref"><span>{props.label}</span><div>{props.children as Node}{props.hint ? <p class="hint">{props.hint}</p> : null}</div></div>
);
const Tick = (props: { name: Keys<boolean>; label: string; redraw?: boolean }) => (
  <label><input type="checkbox" checked={settings[props.name]} onChange={(e: Event) => set(props.name, (e.target as HTMLInputElement).checked, props.redraw)} />{props.label}</label>
);
const Radio = (props: { name: Keys<string>; value: string; label: string }) => (
  <label><input type="radio" name={props.name} checked={settings[props.name] === props.value} onChange={() => set(props.name, props.value)} />{props.label}</label>
);
const Text = (props: { name: Keys<string>; label: string; type?: string; placeholder?: string; disabled?: boolean }) => (
  <input class="input" type={props.type ?? "text"} aria-label={props.label} placeholder={props.placeholder ?? ""} value={settings[props.name]} disabled={props.disabled ?? false}
    onInput={(e: Event) => set(props.name, (e.target as HTMLInputElement).value)} />
);
const Choice = (props: { name: Keys<string>; label: string; options: { [value: string]: string } }) => (
  <select class="select" aria-label={props.label} onChange={(e: Event) => set(props.name, (e.target as HTMLSelectElement).value)}>
    {Object.entries(props.options).map(([value, label]) => <option value={value} selected={settings[props.name] === value}>{label}</option>)}
  </select>
);

// ---- pages --------------------------------------------------------------------------------
const General = () => (
  <>
    <Row label="Name of this computer" hint="Shown next to its backups when you restore from another device."><Text name="name" label="Name of this computer" /></Row>
    <Row label="When you log in"><div class="choices"><Tick name="atLogin" label="Start backing up" /><Tick name="menuBar" label="Show the icon in the menu bar" /></div></Row>
    <Row label="Closing the window"><div class="choices"><Radio name="closing" value="keep" label="Keeps backing up" /><Radio name="closing" value="quit" label="Quits the app" /></div></Row>
  </>
);

function Backup() {
  const folder = (<input class="input" aria-label="Folder to add" placeholder="Another folder" />) as HTMLInputElement;
  const add = (event: Event) => {
    event.preventDefault();
    const name = folder.value.trim();
    folder.value = "";
    if (name && !settings.folders.includes(name)) set("folders", [...settings.folders, name], true);
  };
  return (
    <>
      <Row label="Folders">
        <div class="folders">
          {settings.folders.map((f) => <div><span>{f}</span><button class="btn btn-ghost btn-sm" aria-label={`Remove ${f}`} onClick={() => set("folders", settings.folders.filter((x) => x !== f), true)}>Remove</button></div>)}
          <form onSubmit={add}>{folder}<button class="btn" type="submit">Add</button></form>
        </div>
      </Row>
      <Row label="Back up"><Choice name="every" label="Back up" options={{ hour: "Every hour", day: "Once a day, at noon", change: "Whenever a file changes" }} /></Row>
      <Row label="Keep old versions for" hint="The latest version of a file is always kept."><Choice name="keep" label="Keep old versions for" options={{ 30: "30 days", 90: "90 days", 365: "A year" }} /></Row>
    </>
  );
}

function Network() {
  const speed = (<output>{settings.limit} MB/s</output>) as HTMLElement;
  return (
    <>
      <Row label="Upload speed">
        <div class="choices">
          <Tick name="limited" label="Limit it, so calls and films don’t stutter" redraw />
          <div class="inline">
            <input type="range" min="1" max="50" value={String(settings.limit)} disabled={!settings.limited} aria-label="Upload limit"
              onInput={(e: Event) => { set("limit", (e.target as HTMLInputElement).valueAsNumber); speed.textContent = `${settings.limit} MB/s`; }} />
            {speed}
          </div>
        </div>
      </Row>
      <Row label="Wait when" hint="Backups carry on by themselves afterwards."><div class="choices"><Tick name="wifiOnly" label="Connected to a phone hotspot" /><Tick name="onBattery" label="Running on battery" /></div></Row>
    </>
  );
}

const Notifications = () => (
  <>
    <Row label="Tell me about"><div class="choices"><Radio name="notify" value="problems" label="Problems only" /><Radio name="notify" value="all" label="Every finished backup" /><Radio name="notify" value="none" label="Nothing" /></div></Row>
    <Row label="Quiet hours">
      <div class="choices">
        <Tick name="quiet" label="Hold notifications overnight" redraw />
        <div class="inline"><Text name="from" label="Quiet from" disabled={!settings.quiet} /> to <Text name="to" label="Quiet until" disabled={!settings.quiet} /></div>
      </div>
    </Row>
    <Row label="Email"><div class="choices"><Tick name="weekly" label="Send a summary every Monday" redraw /><Text name="email" label="Email address" type="email" placeholder="you@example.com" disabled={!settings.weekly} /></div></Row>
  </>
);

function Storage() {
  const total = 500;
  const parts = [
    { name: "Pictures", size: 186.4, colour: "var(--accent)" },
    { name: "Projects", size: 73.9, colour: "var(--accent-2)" },
    { name: "Documents", size: 12.6, colour: "var(--chart-3)" },
    { name: "Old versions", size: settings.oldVersions, colour: "var(--chart-4)" },
  ];
  const used = parts.reduce((sum, p) => sum + p.size, 0);
  return (
    <div class="usage">
      <p>{used.toFixed(1)} GB used, {(total - used).toFixed(1)} GB free</p>
      <div class="space">{parts.map((p) => <span style={{ width: `${(p.size / total) * 100}%`, background: p.colour }}></span>)}</div>
      {parts.map((p) => <div class="usage-row"><i style={{ background: p.colour }}></i><span>{p.name}</span><b>{p.size.toFixed(1)} GB</b></div>)}
      {settings.oldVersions
        ? <button class="btn" onClick={() => set("oldVersions", 0, true)}>Delete old versions</button>
        : <button class="btn" onClick={() => set("oldVersions", defaults.oldVersions, true)}>Put old versions back</button>}
    </div>
  );
}

const pages = { General, Backup, Network, Notifications, Storage };
let page: keyof typeof pages = "General";

const root = (<main class="prefs"></main>) as HTMLElement;
function draw(focusPage = false): void {
  const Page = pages[page];
  render(
    <>
      <nav class="pages" aria-label="Settings">
        {(Object.keys(pages) as (keyof typeof pages)[]).map((name) => <button aria-current={name === page ? "page" : "false"} onClick={() => { page = name; draw(true); }}>{name}</button>)}
      </nav>
      <section class="sheet"><h1>{page}</h1><Page /></section>
    </>,
    root,
  );
  if (focusPage) (root.querySelector('[aria-current="page"]') as HTMLElement).focus();
}

render(root, document.getElementById("root")!);
draw();

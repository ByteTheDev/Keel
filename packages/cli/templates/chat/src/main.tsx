import { render } from "rendrix/jsx-runtime";

// ---- data: replace with your own server ---------------------------------------------------
interface Message { from: string; at: string; text: string }
interface Poll { question: string; detail: string; yes: number; no: number; mine?: "yes" | "no" }
interface Thread { name: string; people: string; unread: number; poll?: Poll; messages: Message[] }
const ME = "You";

const threads: Thread[] = [
  {
    name: "Saturday crew", people: "Bea, Callum, Femi, Hana, Joost, Mo, Ottilie, Priya and you", unread: 0,
    poll: { question: "Saturday outing, 7:30 at the slip", detail: "We need eight and a cox", yes: 6, no: 1 },
    messages: [
      { from: "Hana", at: "18:02", text: "River’s dropped to 1.4 m so we’re allowed out again." },
      { from: "Hana", at: "18:02", text: "Plan is the long stretch to the weir and back, steady state, nothing heroic." },
      { from: "Joost", at: "18:09", text: "Is the blue boat fixed? Seat three was coming off its runner last week." },
      { from: "Mo", at: "18:15", text: "Fixed it on Tuesday. New wheels, and I taped the footplate while I was there." },
      { from: ME, at: "18:21", text: "Mo, you’re a hero. I’ll bring the spare cox box, the old one keeps cutting out." },
      { from: "Ottilie", at: "18:40", text: "I can cox but I need a lift from the station. The first train gets in at 7:04." },
      { from: "Callum", at: "18:44", text: "I drive past it. Be by the bike racks." },
    ],
  },
  { name: "Femi", people: "Rows at two", unread: 2, messages: [
    { from: ME, at: "Tue", text: "Did you find your other glove?" },
    { from: "Femi", at: "17:31", text: "It was in the dryer. It now fits a child." },
    { from: "Femi", at: "17:32", text: "Can I borrow your spares on Saturday?" },
  ] },
  { name: "Boathouse rota", people: "All members, 41 people", unread: 1, messages: [
    { from: "Graham", at: "Wed", text: "Bins go out on Thursday this week because of the holiday." },
    { from: "Priya", at: "16:10", text: "Someone left the bay two lights on overnight. Please check before you lock up." },
  ] },
  { name: "Regatta, 14 June", people: "Bea, Hana, Priya and you", unread: 0, messages: [
    { from: "Bea", at: "Mon", text: "Entries close on the 30th. It’s 18 per seat, plus the trailer." },
    { from: ME, at: "Mon", text: "I can tow if someone else books the campsite." },
    { from: "Priya", at: "Tue", text: "Booked. Two pitches, by the hedge, away from the road." },
  ] },
  { name: "Bea", people: "Club captain", unread: 0, messages: [
    { from: "Bea", at: "Sun", text: "Your subs came through, thank you." },
    { from: ME, at: "Sun", text: "Great. Sorry it took me three reminders." },
  ] },
  { name: "Learn to row, spring", people: "Callum, Ottilie and you", unread: 0, messages: [
    { from: "Callum", at: "12 May", text: "Eleven signed up, nine turned up, one fell in. A good first week." },
  ] },
];

let current = threads[0]!;
let query = "";

function send(text: string): void {
  const now = new Date();
  current.messages.push({ from: ME, at: `${String(now.getHours()).padStart(2, "0")}:${String(now.getMinutes()).padStart(2, "0")}`, text });
  // Send `text` to your server here, for example over a WebSocket, and push what comes back
  // into the right thread before calling draw().
}

// ---- view ---------------------------------------------------------------------------------
const list = (<nav class="threads" aria-label="Conversations"></nav>) as HTMLElement;
const head = (<div></div>) as HTMLElement;
const lines = (<div class="lines" role="log"></div>) as HTMLElement;

function drawList(): void {
  const q = query.toLowerCase();
  const found = threads.filter((t) => `${t.name} ${t.messages.map((m) => m.text).join(" ")}`.toLowerCase().includes(q));
  render(
    <>
      {found.map((t) => {
        const last = t.messages.at(-1)!;
        const hit = q ? t.messages.find((m) => m.text.toLowerCase().includes(q)) ?? last : last;
        return (
          <button class="thread" aria-current={String(t === current)} onClick={() => { current = t; t.unread = 0; draw(); }}>
            <div><b class="truncate">{t.name}</b><span>{hit.at}</span></div>
            <div><span class="truncate">{hit.from}: {hit.text}</span>{t.unread ? <span class="new">{t.unread}</span> : null}</div>
          </button>
        );
      })}
      {found.length ? null : <p class="none">No messages contain “{query}”.</p>}
    </>,
    list,
  );
}

function vote(poll: Poll, answer: "yes" | "no"): void {
  if (poll.mine) poll[poll.mine] -= 1;
  poll.mine = poll.mine === answer ? undefined : answer;
  if (poll.mine) poll[poll.mine] += 1;
  drawHead();
}

function drawHead(): void {
  const { poll } = current;
  render(
    <>
      <header class="talk-top"><h2>{current.name}</h2><p>{current.people}</p></header>
      {poll ? (
        <section class="poll" aria-label="Poll">
          <div><b class="strong">{poll.question}</b><p>{poll.detail}. {poll.yes} in, {poll.no} out</p></div>
          <button class="btn" aria-pressed={String(poll.mine === "yes")} onClick={() => vote(poll, "yes")}>I’m in</button>
          <button class="btn" aria-pressed={String(poll.mine === "no")} onClick={() => vote(poll, "no")}>Can’t make it</button>
        </section>
      ) : null}
    </>,
    head,
  );
}

function drawLines(): void {
  const all = current.messages;
  render(
    <>
      {all.map((m, i) => (
        <div class={m.from === ME ? "me" : ""}>
          {/* The name is shown once for messages in a row from the same person. */}
          {all[i - 1]?.from === m.from ? null : <h3>{m.from}<time>{m.at}</time></h3>}
          <p>{m.text}</p>
        </div>
      ))}
      {all.at(-1)!.from === ME ? <p class="sent">Sent</p> : null}
    </>,
    lines,
  );
  lines.scrollTop = lines.scrollHeight;
}

function draw(): void {
  drawList();
  drawHead();
  drawLines();
  box.placeholder = `Message ${current.name}`;
}

const box = (<textarea class="textarea" aria-label="Message"></textarea>) as HTMLTextAreaElement;
function submit(event: Event): void {
  event.preventDefault();
  const text = box.value.trim();
  if (!text) return;
  send(text);
  box.value = "";
  draw();
  box.focus();
}
box.addEventListener("keydown", (e) => { if (e.key === "Enter" && !e.shiftKey) submit(e); });

const search = (<input class="input" type="search" placeholder="Search messages" aria-label="Search messages" />) as HTMLInputElement;
search.addEventListener("input", () => { query = search.value.trim(); drawList(); });

render(
  <main class="chat">
    <aside class="inbox">
      <header><h1>Weir Lane Rowing Club</h1>{search}</header>
      {list}
    </aside>
    <section class="talk">
      {head}
      {lines}
      <form class="compose" onSubmit={submit}>{box}<button class="btn btn-primary" type="submit">Send</button></form>
    </section>
  </main>,
  document.getElementById("root")!,
);
draw();

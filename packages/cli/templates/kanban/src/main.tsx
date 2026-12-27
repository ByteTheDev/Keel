import { render } from "rendrix/jsx-runtime";

// ---- data: replace with your own store ----------------------------------------------------
const columns = ["Booked in", "On the stand", "Waiting for parts", "Ready to collect"];
interface Job { ticket: number; column: number; bike: string; work: string; owner: string; due: string; late?: boolean }
const jobs: Job[] = [
  { ticket: 418, column: 0, bike: "Brompton C Line", work: "Rear hub slips in second gear", owner: "R. Adeyemi", due: "Friday" },
  { ticket: 419, column: 0, bike: "Trek FX 2", work: "Full service before a tour", owner: "Joan Pryce", due: "Saturday" },
  { ticket: 421, column: 0, bike: "Child’s Islabike 20", work: "New tyres, fit mudguards", owner: "Pavel Novak", due: "Saturday" },
  { ticket: 412, column: 1, bike: "Surly Long Haul", work: "Rebuild rear wheel, 36 spokes", owner: "Tom Whitlock", due: "Today" },
  { ticket: 415, column: 1, bike: "Specialized Sirrus", work: "Brakes rub after a crash. Check the fork", owner: "Mina Castell", due: "Friday" },
  { ticket: 397, column: 2, bike: "Raleigh Twenty, 1974", work: "Bottom bracket, cotter pins", owner: "Geoff Lund", due: "Was Tuesday", late: true },
  { ticket: 409, column: 2, bike: "Tern GSD", work: "Motor cuts out on hills", owner: "Bakery on Mill Road", due: "Monday" },
  { ticket: 404, column: 3, bike: "Canyon Endurace", work: "Headset and bar tape", owner: "Sara Holt", due: "Called Wednesday" },
  { ticket: 411, column: 3, bike: "Dutch roadster", work: "Dynamo light rewired", owner: "Ines Baptista", due: "Called today" },
];

// ---- state --------------------------------------------------------------------------------
let query = "";
let booking = false;

const board = (<div class="board"></div>) as HTMLElement;
const dialog = (<div></div>) as HTMLElement;

function moveTo(job: Job, column: number): void {
  job.column = Math.max(0, Math.min(columns.length - 1, column));
  // A moved ticket goes to the end of its new column.
  jobs.splice(jobs.indexOf(job), 1);
  jobs.push(job);
  draw();
  (board.querySelector(`[data-ticket="${job.ticket}"]`) as HTMLElement | null)?.focus();
}

/** Drag with the pointer: the ticket follows it, and drops into the column underneath. */
function drag(event: PointerEvent, job: Job, element: HTMLElement): void {
  const lists = Array.from(board.querySelectorAll(".column")) as HTMLElement[];
  const start = { x: event.clientX, y: event.clientY };
  let target = job.column;
  const move = (e: PointerEvent) => {
    const x = e.clientX - start.x, y = e.clientY - start.y;
    if (Math.abs(x) + Math.abs(y) < 5) return;
    board.classList.add("dragging");
    lists[job.column]!.classList.add("from");
    element.classList.add("held");
    element.style.transform = `translate(${x}px, ${y}px)`;
    target = lists.findIndex((list) => { const box = list.getBoundingClientRect(); return e.clientX >= box.left && e.clientX <= box.right; });
    lists.forEach((list, i) => list.classList.toggle("over", i === target && i !== job.column));
  };
  const drop = () => {
    document.removeEventListener("pointermove", move);
    document.removeEventListener("pointerup", drop);
    board.classList.remove("dragging");
    if (target >= 0 && target !== job.column) moveTo(job, target);
    else draw();
  };
  document.addEventListener("pointermove", move);
  document.addEventListener("pointerup", drop);
}

// ---- view ---------------------------------------------------------------------------------
function Ticket(props: { job: Job }) {
  const { job } = props;
  const element = (
    <article class="ticket" tabindex="0" data-ticket={String(job.ticket)} aria-label={`Ticket ${job.ticket}, ${job.bike}. Arrow keys move it.`}>
      <h3>{job.bike}</h3>
      <p>{job.work}</p>
      <footer><span>{job.ticket}, {job.owner}</span><span class={job.late ? "late" : ""}>{job.due}</span></footer>
    </article>
  ) as HTMLElement;
  element.addEventListener("pointerdown", (e) => drag(e as PointerEvent, job, element));
  element.addEventListener("keydown", (e) => {
    const by = { ArrowLeft: -1, ArrowRight: 1 }[(e as KeyboardEvent).key];
    if (by) { e.preventDefault(); moveTo(job, job.column + by); }
  });
  return element;
}

function draw(): void {
  const found = jobs.filter((j) => `${j.ticket} ${j.bike} ${j.work} ${j.owner}`.toLowerCase().includes(query.toLowerCase()));
  render(
    <>
      {columns.map((name, i) => {
        const list = found.filter((j) => j.column === i);
        return (
          <section class="column">
            <header><h2>{name}</h2><span>{list.length}</span></header>
            <div class="tickets">
              {list.map((job) => <Ticket job={job} />)}
              {list.length ? null : <p class="none">{query ? "No match here" : "Nothing here"}</p>}
            </div>
          </section>
        );
      })}
    </>,
    board,
  );
}

function drawDialog(): void {
  if (!booking) { render(<></>, dialog); return; }
  const bike = (<input class="input" name="bike" required />) as HTMLInputElement;
  const work = (<textarea class="textarea" name="work" required></textarea>) as HTMLTextAreaElement;
  const owner = (<input class="input" name="owner" required />) as HTMLInputElement;
  const close = () => { booking = false; drawDialog(); };
  const save = (event: Event) => {
    event.preventDefault();
    jobs.push({ ticket: Math.max(...jobs.map((j) => j.ticket)) + 1, column: 0, bike: bike.value.trim(), work: work.value.trim(), owner: owner.value.trim(), due: "No date yet" });
    query = search.value = "";
    close();
    draw();
  };
  render(
    <div class="cover" onKeyDown={(e: KeyboardEvent) => { if (e.key === "Escape") close(); }}>
      <form class="book" role="dialog" aria-label="Book a bike in" onSubmit={save}>
        <h2>Book a bike in</h2>
        <label class="field"><span class="field-label">Bike</span>{bike}</label>
        <label class="field"><span class="field-label">What needs doing</span>{work}</label>
        <label class="field"><span class="field-label">Owner</span>{owner}</label>
        <div class="actions"><button type="button" class="btn btn-ghost" onClick={close}>Cancel</button><button type="submit" class="btn btn-primary">Book in</button></div>
      </form>
    </div>,
    dialog,
  );
  bike.focus();
}

const search = (<input class="input" type="search" placeholder="Ticket, bike or owner" aria-label="Search jobs" />) as HTMLInputElement;
search.addEventListener("input", () => { query = search.value.trim(); draw(); });

render(
  <main class="shop">
    <header class="top">
      <h1>Northside Cycles workshop</h1>
      {search}
      <button class="btn btn-primary" onClick={() => { booking = true; drawDialog(); }}>Book a bike in</button>
    </header>
    {board}
    {dialog}
  </main>,
  document.getElementById("root")!,
);
draw();

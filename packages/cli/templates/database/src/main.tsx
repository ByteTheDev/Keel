import { render } from "rendrix/jsx-runtime";
import { db } from "rendrix";

interface Loan { id: number; item: string; person: string; since: string }

// ":memory:" is empty again on every start. To keep the data, open a file path instead and
// allow it in rendrix.json: "permissions": { "db": true, "fs_read": [...], "fs_write": [...] }.
const conn = await db.open(":memory:");
await conn.migrate([
  { version: 1, name: "create_loans", sql: "CREATE TABLE loans (id INTEGER PRIMARY KEY, item TEXT NOT NULL, person TEXT NOT NULL, since TEXT NOT NULL DEFAULT CURRENT_DATE)" },
]);
await conn.transaction(async (t) => {
  const add = "INSERT INTO loans (item, person, since) VALUES (?1, ?2, ?3)";
  await t.run(add, ["Cordless drill", "Marek next door", "2026-03-02"]);
  await t.run(add, ["Big paella pan", "Aunt Carol", "2026-05-17"]);
  await t.run(add, ["Tent, four person", "Jo and Sam", "2026-07-24"]);
});

const rows = (<div class="rows"></div>) as HTMLElement;
const status = (<p class="status" role="status"></p>) as HTMLElement;
const item = (<input placeholder="What" aria-label="What was lent" required />) as HTMLInputElement;
const person = (<input placeholder="Who has it" aria-label="Who has it" required />) as HTMLInputElement;

async function draw(): Promise<void> {
  const loans = await conn.all<Loan>("SELECT id, item, person, since FROM loans ORDER BY since DESC, id DESC");
  render(
    <table>
      <thead><tr><th>Thing</th><th>Who has it</th><th>Since</th><th></th></tr></thead>
      <tbody>
        {loans.map((loan) => (
          <tr>
            <td>{loan.item}</td>
            <td>{loan.person}</td>
            <td>{new Date(`${loan.since}T00:00`).toLocaleDateString("en-GB", { day: "numeric", month: "long" })}</td>
            <td><button onClick={() => returned(loan)}>It’s back</button></td>
          </tr>
        ))}
      </tbody>
    </table>,
    rows,
  );
  status.textContent = `${loans.length} ${loans.length === 1 ? "row" : "rows"} in SQLite, ${conn.path}`;
}

async function returned(loan: Loan): Promise<void> {
  await conn.run("DELETE FROM loans WHERE id = ?1", [loan.id]);
  await draw();
}

async function add(event: Event): Promise<void> {
  event.preventDefault();
  if (!item.value.trim() || !person.value.trim()) return;
  await conn.run("INSERT INTO loans (item, person) VALUES (?1, ?2)", [item.value.trim(), person.value.trim()]);
  item.value = person.value = "";
  item.focus();
  await draw();
}

render(
  <main>
    <h1>Things I’ve lent out</h1>
    <form onSubmit={add}>{item}{person}<button class="primary" type="submit">Add</button></form>
    {rows}
    {status}
  </main>,
  document.getElementById("root")!,
);
await draw();

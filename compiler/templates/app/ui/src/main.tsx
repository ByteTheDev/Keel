import { render } from "rendrix/jsx-runtime";
import { keel, KeelError } from "./keel";

// The front end of {{name}}: Rendrix draws it, the Keel backend (../src/main.kl) owns the data.

type Todo = { id: number; text: string; done: boolean };

const list = (<ul id="todos"></ul>) as HTMLUListElement;
const input = (<input id="new-todo" placeholder="What needs doing?" />) as HTMLInputElement;
const status = (<p id="status" class="status">Connecting to the Keel backend…</p>) as HTMLParagraphElement;

function show(todos: Todo[]) {
  list.replaceChildren(
    ...todos.map(t => (
      <li class={t.done ? "done" : ""}>
        <label>
          <input type="checkbox" checked={t.done} onChange={() => run(keel.post<Todo[]>(`/api/todos/${t.id}`))} />
          <span>{t.text}</span>
        </label>
        <button class="remove" title="Remove" onClick={() => run(keel.delete<Todo[]>(`/api/todos/${t.id}`))}>×</button>
      </li>
    )),
  );
  const open = todos.filter(t => !t.done).length;
  status.textContent = `${open} open of ${todos.length}`;
}

async function run(req: Promise<Todo[]>) {
  try {
    show(await req);
  } catch (e) {
    status.textContent = e instanceof KeelError ? `Backend: ${e.message}` : `Cannot reach the backend: ${e}`;
  }
}

function add(e: Event) {
  e.preventDefault();
  const text = input.value;
  input.value = "";
  run(keel.post<Todo[]>("/api/todos", { text }));
}

render(
  <main>
    <h1>{"{{name}}"}</h1>
    <p class="sub">A Rendrix front end on a native Keel backend.</p>
    <form id="add" onSubmit={add}>
      {input}
      <button id="add-btn" type="submit">Add</button>
    </form>
    {list}
    {status}
  </main>,
  document.getElementById("root")!,
);

run(keel.get<Todo[]>("/api/todos"));

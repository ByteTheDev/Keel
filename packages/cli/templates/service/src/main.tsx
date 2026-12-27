import { render } from "rendrix/jsx-runtime";
import { http } from "rendrix";

// Answers every request with JSON. Port 0 asks the system for a free one; set your own to keep it.
const server = http.createServer(
  async (request) => {
    show(request.method, request.path, new TextDecoder().decode(request.body));
    return {
      status: 200,
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ ok: true, method: request.method, path: request.path }),
    };
  },
  { host: "127.0.0.1", port: 0 },
);
const address = `http://${server.address}`;

const empty = (<p>Nothing has called yet. Send a test request, or point another program at the address above.</p>) as HTMLElement;
const log = (<section class="log" role="log">{empty}</section>) as HTMLElement;

function show(method: string, path: string, body: string): void {
  empty.remove();
  log.prepend(
    (
      <div class="request">
        <div><b>{method}</b><span>{path}</span><time>{new Date().toLocaleTimeString("en-GB")}</time></div>
        {body ? <pre>{body}</pre> : null}
      </div>
    ) as HTMLElement,
  );
}

const copy = (<button>Copy</button>) as HTMLButtonElement;
copy.addEventListener("click", async () => {
  await navigator.clipboard.writeText(address);
  copy.textContent = "Copied";
  setTimeout(() => { copy.textContent = "Copy"; }, 1500);
});

const test = () => fetch(`${address}/orders`, { method: "POST", body: JSON.stringify({ order: 1042, item: "Tea towel", quantity: 2 }) });

render(
  <main>
    <header>
      <div><h1>Listening on</h1><p class="address">{address}</p></div>
      {copy}
      <button class="primary" onClick={test}>Send a test request</button>
    </header>
    {log}
  </main>,
  document.getElementById("root")!,
);

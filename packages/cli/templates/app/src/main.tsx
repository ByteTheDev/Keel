import { render } from "rendrix/jsx-runtime";

let count = 0;
const button = (<button class="primary">Count: 0</button>) as HTMLButtonElement;
button.addEventListener("click", () => {
  count += 1;
  button.textContent = `Count: ${count}`;
});

render(
  <main>
    <h1>Hello, Rendrix</h1>
    <p>Edit <code>src/main.tsx</code> and save. The window updates while <code>rendrix dev</code> is running.</p>
    {button}
  </main>,
  document.getElementById("root")!,
);

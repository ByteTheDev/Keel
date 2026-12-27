import { render } from "rendrix/jsx-runtime";

const PRICE = 24;

const name = (<input id="name" type="text" autocomplete="name" />) as HTMLInputElement;
const email = (<input id="email" type="email" autocomplete="email" />) as HTMLInputElement;
const day = (
  <select id="day">
    <option value="Friday">Friday 6 March, 19:00</option>
    <option value="Saturday">Saturday 7 March, 19:00</option>
    <option value="Sunday">Sunday 8 March, 13:00</option>
  </select>
) as HTMLSelectElement;
const seats = (<input id="seats" type="range" min="1" max="8" value="2" />) as HTMLInputElement;
const seatCount = (<output></output>) as HTMLOutputElement;
const diet = (<textarea id="diet" placeholder="Allergies, or anything you don’t eat"></textarea>) as HTMLTextAreaElement;
const result = (<p role="status"></p>) as HTMLParagraphElement;

const showSeats = () => { seatCount.textContent = `${seats.value} ${seats.value === "1" ? "seat" : "seats"}, £${seats.valueAsNumber * PRICE}`; };
seats.addEventListener("input", showSeats);
showSeats();

/** Each check returns what is wrong, or an empty string. */
const checks = new Map<HTMLInputElement, () => string>([
  [name, () => (name.value.trim() ? "" : "Enter the name for the table.")],
  [email, () => (/^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(email.value) ? "" : "Enter an address like ada@example.com.")],
]);

function check(input: HTMLInputElement): boolean {
  const problem = checks.get(input)!();
  input.setAttribute("aria-invalid", String(problem !== ""));
  document.getElementById(`${input.id}-error`)!.textContent = problem;
  return problem === "";
}

function submit(event: Event): void {
  event.preventDefault();
  const wrong = [...checks.keys()].filter((input) => !check(input));
  wrong[0]?.focus();
  // Send the values to your server here.
  result.textContent = wrong.length ? "" : `Booked: ${day.value}, ${seatCount.textContent}. We’ll write to ${email.value}.`;
}

const Field = (props: { label: string; for: string; children?: unknown }) => (
  <div class="field">
    <label for={props.for}>{props.label}</label>
    <div>{props.children as Node}<p class="error" id={`${props.for}-error`}></p></div>
  </div>
);

render(
  <form onSubmit={submit} novalidate>
    <h1>Supper club, March</h1>
    <p class="about">Four courses at one long table. £{PRICE} a seat, paid on the night.</p>
    <Field label="Name" for="name">{name}</Field>
    <Field label="Email" for="email">{email}</Field>
    <Field label="Evening" for="day">{day}</Field>
    <Field label="Seats" for="seats"><div class="pick">{seats}{seatCount}</div></Field>
    <Field label="Food" for="diet">{diet}</Field>
    <div class="end"><button class="primary" type="submit">Book the table</button>{result}</div>
  </form>,
  document.getElementById("root")!,
);

// Once a field has been marked wrong, check it again as it is corrected.
for (const input of checks.keys()) input.addEventListener("input", () => { if (input.getAttribute("aria-invalid") === "true") check(input); });

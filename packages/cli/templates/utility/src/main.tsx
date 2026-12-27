import { render } from "rendrix/jsx-runtime";
import { app, sys } from "rendrix";

// Only one copy runs at a time.
if (!app.requestSingleInstanceLock()) console.log("Already running.");

const info = sys.info();
const gigabytes = (bytes: number) => (bytes / 1024 ** 3).toFixed(1);

function uptime(seconds: number): string {
  const days = Math.floor(seconds / 86400), hours = Math.floor((seconds % 86400) / 3600), minutes = Math.floor((seconds % 3600) / 60);
  return days ? `${days} d ${hours} h` : `${hours} h ${minutes} min`;
}

function Meter(props: { name: string; text: string; part: number }) {
  return (
    <div class="meter">
      <div>{props.name}<span>{props.text}</span></div>
      <div class="track"><i style={{ width: `${props.part * 100}%` }}></i></div>
    </div>
  );
}

const meters = (<div></div>) as HTMLElement;
function draw(): void {
  const cpu = sys.cpu(), memory = sys.memory(), battery = sys.battery();
  const used = memory.usedBytes ?? 0, total = memory.totalBytes ?? 1;
  // Not every system reports how busy the processor is; the load average is the next best thing.
  const busy = cpu.utilizationPercent ?? Math.min(100, ((cpu.loadAverage?.[0] ?? 0) / cpu.cores) * 100);
  render(
    <>
      <Meter name="Processor" text={`${Math.round(busy)}% of ${cpu.cores} cores`} part={busy / 100} />
      <Meter name="Memory" text={`${gigabytes(used)} of ${gigabytes(total)} GB`} part={used / total} />
      {battery.present && battery.percent !== null ? <Meter name="Battery" text={`${Math.round(battery.percent)}%${battery.charging ? ", charging" : ""}`} part={battery.percent / 100} /> : null}
    </>,
    meters,
  );
}

const awake = (<input type="checkbox" />) as HTMLInputElement;
awake.addEventListener("change", () => { sys.setKeepAwake(awake.checked); });

render(
  <main>
    <h1>{info.hostname ?? "This computer"}</h1>
    <p class="about">{sys.cpu().model ?? info.arch}, up for {uptime(sys.uptime())}</p>
    {meters}
    <label>{awake} Keep the computer awake</label>
  </main>,
  document.getElementById("root")!,
);
draw();
setInterval(draw, 2000);

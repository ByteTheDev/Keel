// Usage:
//   node tok.mjs words <w1> <w2> ...      per-word token counts (bare / with leading space)
//   node tok.mjs files <f1> <f2> ...      token counts of files (comments stripped with --strip)
//   node tok.mjs text                     count stdin
import { getEncoding } from "js-tiktoken";
import { readFileSync } from "node:fs";
const cl = getEncoding("cl100k_base"), o2 = getEncoding("o200k_base");
const [mode, ...rest] = process.argv.slice(2);
const strip = rest.includes("--strip");
const args = rest.filter(a => a !== "--strip");
function stripComments(src) {
  // removes // line comments (not inside strings) and blank lines
  const out = [];
  for (const line of src.split("\n")) {
    let inS = false, q = "", res = "";
    for (let i = 0; i < line.length; i++) {
      const ch = line[i];
      if (inS) { res += ch; if (ch === "\\") { res += line[++i] ?? ""; continue; } if (ch === q) inS = false; continue; }
      if (ch === '"' || ch === "`") { inS = true; q = ch; res += ch; continue; }
      if (ch === "/" && line[i + 1] === "/") break;
      res += ch;
    }
    if (res.trim() !== "") out.push(res.replace(/\s+$/, ""));
  }
  return out.join("\n") + "\n";
}
if (mode === "words") {
  console.log("word\tcl100k\tcl100k(' '+w)\to200k\to200k(' '+w)");
  for (const w of args) console.log([w, cl.encode(w).length, cl.encode(" " + w).length, o2.encode(w).length, o2.encode(" " + w).length].join("\t"));
} else if (mode === "files") {
  for (const f of args) {
    let s = readFileSync(f, "utf8"); if (strip) s = stripComments(s);
    console.log([f, cl.encode(s).length, o2.encode(s).length].join("\t"));
  }
} else {
  const s = readFileSync(0, "utf8");
  console.log(cl.encode(s).length + "\t" + o2.encode(s).length);
}

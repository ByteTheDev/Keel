// Relative file references out of an HTML, CSS or JavaScript source (regex-based first pass).

const isRemote = ref => /^[a-z][a-z0-9+.-]*:/i.test(ref) || ref.startsWith('#');
const cleanRef = ref => ref.split('#')[0].split('?')[0].trim();

export function scanRefs(kind, text) {
  const out = new Set();
  const push = r => {
    let c = cleanRef(r);
    if (!c || isRemote(c)) return;
    if (c.startsWith('/')) c = c.replace(/^\/+/, ''); // site-rooted: resolve against the page directory, like buildApp
    if (c) out.add(c);
  };
  if (kind === 'html') {
    for (const m of text.matchAll(/(?:src|href)\s*=\s*"([^"]+)"|(?:src|href)\s*=\s*'([^']+)'/gi)) push(m[1] ?? m[2]);
  } else if (kind === 'css') {
    for (const m of text.matchAll(/url\(\s*"([^"]+)"\s*\)|url\(\s*'([^']+)'\s*\)|url\(\s*([^"'()\s][^()\s]*)\s*\)/gi)) push(m[1] ?? m[2] ?? m[3]);
    // `@import "file.css"` / `@import 'file.css'` (the `url()` form is covered above).
    for (const m of text.matchAll(/@import\s+(?:"([^"]+)"|'([^']+)')/gi)) push(m[1] ?? m[2]);
  } else {
    for (const m of text.matchAll(/(?:import\s+(?:[^'"]*?\s+from\s+)?|export\s+[^'"]*?\s+from\s+|import\()\s*["']([^"']+)["']/g)) push(m[1]);
  }
  return out;
}

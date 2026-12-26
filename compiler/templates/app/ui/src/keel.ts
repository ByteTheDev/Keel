// The front end's side of the Keel backend (src/*.kl in the project root). `keel app dev` and
// `keel app run` start the backend on 127.0.0.1 and tell this module where in the KEEL_BACKEND
// environment variable (rendrix.json permits reading only that one). When it is not set,
// keel.json, which keel writes next to rendrix.json before every build, names the address.

import { env } from "rendrix";

let base: Promise<string> | null = null;

/** The backend's address, such as `http://127.0.0.1:7070`. */
export function backend(): Promise<string> {
  base ??= (async () => {
    try {
      const url = env.get("KEEL_BACKEND");
      if (url) return url;
    } catch {
      // not permitted, or a Rendrix without rendrix.env: use keel.json
    }
    try {
      const res = await fetch("keel.json");
      const cfg = (await res.json()) as { backend?: string };
      if (cfg.backend) return cfg.backend;
    } catch {
      // fall through to the default
    }
    return "http://127.0.0.1:7070";
  })();
  return base;
}

/** An error response from the backend: its status and the `error` field of its JSON body. */
export class KeelError extends Error {
  constructor(readonly status: number, message: string) {
    super(message);
  }
}

/** Calls the backend: `body` is sent as JSON, and a JSON reply is parsed. */
export async function call<T = unknown>(method: string, path: string, body?: unknown): Promise<T> {
  const url = (await backend()) + path;
  const init: RequestInit = { method };
  if (body !== undefined) {
    init.body = JSON.stringify(body);
    init.headers = { "Content-Type": "application/json" };
  }
  const res = await fetch(url, init);
  const text = await res.text();
  const ctype = res.headers.get("Content-Type") ?? "";
  const data = ctype.includes("json") && text ? JSON.parse(text) : text;
  if (!res.ok) {
    const msg = data && typeof data === "object" && "error" in data ? String(data.error) : `${res.status} ${text}`;
    throw new KeelError(res.status, msg);
  }
  return data as T;
}

export const keel = {
  get: <T = unknown>(path: string) => call<T>("GET", path),
  post: <T = unknown>(path: string, body?: unknown) => call<T>("POST", path, body),
  put: <T = unknown>(path: string, body?: unknown) => call<T>("PUT", path, body),
  delete: <T = unknown>(path: string) => call<T>("DELETE", path),
};

// The error every command reports as a plain message rather than a stack trace. It lives on its
// own so that the launch path can use it without loading the TypeScript compiler.
export class BuildError extends Error {
  constructor(message, diagnostics = []) { super(message); this.name = 'BuildError'; this.diagnostics = diagnostics; }
}

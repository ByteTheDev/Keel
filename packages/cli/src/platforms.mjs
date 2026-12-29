// The platforms npm installs a prebuilt runtime for. `scripts/stage-runtime.mjs`, the release
// workflow and the package manifests must agree with this list (the release tests check it).

export const RUNTIME_PACKAGES = Object.freeze({
  'darwin-arm64': { os: 'darwin', cpu: 'arm64', binary: 'rendrix-runtime' },
  'darwin-x64': { os: 'darwin', cpu: 'x64', binary: 'rendrix-runtime' },
  'linux-arm64': { os: 'linux', cpu: 'arm64', libc: 'glibc', binary: 'rendrix-runtime' },
  'linux-x64': { os: 'linux', cpu: 'x64', libc: 'glibc', binary: 'rendrix-runtime' },
  'win32-x64': { os: 'win32', cpu: 'x64', binary: 'rendrix-runtime.exe' },
});

export const packageName = key => `@renasine-studios/rendrix-runtime-${key}`;

/** `glibc`, `musl`, or `null` off Linux. */
export function hostLibc(report = process.report) {
  if (process.platform !== 'linux') return null;
  return report?.getReport?.().header?.glibcVersionRuntime ? 'glibc' : 'musl';
}

// Matches the public 3.x tag grammar used for package selection in Rust.
const TAG = /^3\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-(?:dev|rc)\.([1-9]\d*))?$/;

export function isProkopRelease(value: unknown): value is string {
  if (typeof value !== 'string') return false;
  const parts = TAG.exec(value);
  return (
    parts !== null &&
    parts.slice(1).every((n) => n === undefined || Number(n) <= 0xffffffff)
  );
}

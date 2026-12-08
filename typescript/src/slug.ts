import { slugTable } from "./slug-table.js";

const DEVICE = /^(con|prn|aux|nul|com[0-9]|lpt[0-9])$/i;
const encoder = new TextEncoder();

/** Check the portable `_slug` path segment contract. */
export function isValidSlug(value: string): boolean {
  if (!value || value.length > 255 || value.startsWith("-") || value.endsWith(".")
      || encoder.encode(value).length > 255 || DEVICE.test(value.split(".", 1)[0])) {
    return false;
  }
  let attached = false;
  for (const char of value) {
    if (char === "-" || char === "_" || char === "." || char === "@") {
      attached = false;
      continue;
    }
    const scalar = char.codePointAt(0)!;
    let low = 0;
    let high = slugTable.ranges.length;
    while (low < high) {
      const middle = (low + high) >>> 1;
      if (slugTable.ranges[middle].last < scalar) low = middle + 1;
      else high = middle;
    }
    const range = slugTable.ranges[low];
    if (!range || range.first > scalar || (range.kind === "mark" && !attached)) return false;
    attached = true;
  }
  return true;
}

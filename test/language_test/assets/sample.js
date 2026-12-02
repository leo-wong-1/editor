"use strict";
// TODO: keyword in a comment
import fs, { promises as fsp } from "node:fs";

/**
 * @param {string} name
 * @returns {Promise<number>}
 */
export async function size(name) {
  const { size = 0 } = await fsp.stat(name);
  return size;
}

class Counter extends EventTarget {
  static #instances = 0;
  count = 0n;
  constructor() {
    super();
    Counter.#instances++;
  }
  *[Symbol.iterator]() {
    yield* [1, 2.5e3, 0b1010, 0o17, 0xff];
  }
}

const pattern = /(?<year>\d{4})-\d{2}/u;
const text = `total: ${[...new Counter()].reduce((a, b) => a + b, 0)}\n`;
var legacy = function () {
  return typeof undefined === "undefined" ? null : void 0;
};
if (pattern.test(text) || !legacy()) fs.writeFileSync("/dev/null", text);

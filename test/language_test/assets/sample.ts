// TODO: keyword in a comment
import { readFile } from "node:fs/promises";
import type { Stats } from "node:fs";

/** Doc comment. */
export enum Kind {
  Circle = "circle",
  Square = 2,
}

export interface Shape<T extends number = number> {
  readonly kind: Kind;
  size?: T;
  area(scale: number): number;
}

type Result<T> = { ok: true; value: T } | { ok: false; error: Error };

const LIMIT = 0x1f + 1_000n;
const pattern = /^[a-z]+\d*$/gi;

export abstract class Base implements Shape {
  static count = 0;
  #secret = `template ${Base.count} text`;
  constructor(public readonly kind: Kind, private size = 1) {}

  abstract area(scale: number): number;

  get label(): string {
    return this.#secret ?? "none";
  }
}

export async function load<T>(path: string, parse: (raw: string) => T): Promise<Result<T>> {
  try {
    const raw = await readFile(path, "utf8");
    return { ok: true, value: parse(raw) };
  } catch (error: unknown) {
    return { ok: false, error: error as Error };
  }
}

declare function stat(path: string): Stats | undefined;
for (const [key, value] of Object.entries({ a: 1, b: null })) {
  if (typeof value === "number" && pattern.test(key)) console.log(key, value satisfies number);
}

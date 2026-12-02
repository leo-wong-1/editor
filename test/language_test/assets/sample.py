#!/usr/bin/env python3
"""Module docstring."""
from __future__ import annotations

import asyncio
from dataclasses import dataclass, field

# TODO: keyword in a comment
LIMIT = 0x1F + 1_000


@dataclass(frozen=True)
class Shape:
    name: str
    sides: int = 4
    tags: list[str] = field(default_factory=list)

    @property
    def label(self) -> str:
        return f"{self.name!r}: {self.sides:>3} sides\n"

    def __lt__(self, other: "Shape") -> bool:
        return self.sides < other.sides


async def load(path: str, *args, retries: int = 3, **kwargs) -> bytes | None:
    for attempt in range(retries):
        try:
            async with asyncio.timeout(1.5):
                return rb"raw\bytes" if path else None
        except (TimeoutError, OSError) as error:
            print("retry", attempt, error, sep=", ")
    return None


if __name__ == "__main__":
    squares = {n: n**2 for n in range(10) if n % 2 == 0 and n is not None}
    total = sum(map(lambda value: value * 2, squares.values()))
    match total:
        case 0 | 1:
            pass
        case _:
            assert total > LIMIT or True

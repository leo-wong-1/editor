# Heading one

Some *emphasis*, **strong**, `inline code`, ~~strike~~ and a [link](https://example.com "title").

## Lists

- item one
- [ ] task
  1. nested `code`
  2. <span class="x">inline html</span>

> A block quote
> on two lines.

| Column | Value |
| ------ | ----: |
| a      |     1 |

<!-- TODO: keyword in a comment -->

Injection with a grammar:

```rust
fn main() {
    println!("hello"); // TODO: here too
}
```

Injections without a grammar (fallback):

```sql
SELECT id, name FROM users WHERE age >= 18 ORDER BY name; -- comment
```

```c
#include <stdio.h>
int main(void) { return printf("%d\n", 42); }
```

```lua
local t = { 1, 2, "three" } -- comment
```

```unknown-language
left as plain text
```

# Rich note

Math: $e^{i\pi} + 1 = 0$, and as a block:

$$
\int_0^1 x^2 \, dx = \frac{1}{3}
$$

A diagram:

```mermaid
flowchart LR
  Page --> Box["Embedded note"]
  Box --> Nested["Nested note"]
```

Colored code:

```rust
fn main() {
    println!("Hello from an embedded note");
}
```

| Feature | In a box |
|---|---|
| Math | yes |
| Diagrams | yes |

- [x] A done task
- [ ] An open task

Some ==highlighted== text.

> [!tip] A callout in an embedded note
> It keeps its color and icon.

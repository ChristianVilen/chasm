# Heading level 1

Running text with **strong**, *emphasis*, ~~strikethrough~~, `inline code`, a [link](https://example.com) and an autolink: https://example.com/docs. Emoji sit in the text 🎉 and keep their line height, and a paragraph this long wraps at the window's width.

## Heading level 2

### Heading level 3 with `code`

#### Heading level 4

##### Heading level 5

###### Heading level 6

## Code

```rust
/// Sums the even numbers.
fn sum_even(values: &[i64]) -> i64 {
    let total: i64 = values.iter().filter(|v| *v % 2 == 0).sum();
    println!("total = {total}");
    total
}
```

```ts
interface Session {
  id: string;
  title?: string;
}

export const titled = (s: Session): boolean => s.title !== undefined;
```

```diff
-let retries = 3;
+let retries = 5;
```

```
A fence without a language stays uncolored, and a long line scrolls sideways instead of wrapping: 0123456789 0123456789 0123456789 0123456789
```

## Tables

| Left | Center | Right |
| :--- | :----: | ----: |
| `chasmd` | **running** | 12 |
| shim | idle | 3 |
| app | *stopped* | 0 |

## Lists

- First bullet
- Second bullet, with a nested list:
  - Nested bullet
    - Deeper bullet
- Third bullet

1. First step
2. Second step
   1. Nested step
   2. Another nested step
3. Third step

- [x] Done task
- [ ] Open task

A loose list:

- First paragraph item.

- Second paragraph item.

## Quotes and alerts

> A quoted paragraph.
>
> > A nested quote.

> [!NOTE]
> Notes carry their octicon.

> [!TIP]
> A tip.

> [!IMPORTANT]
> Something important.

> [!WARNING]
> A warning.

> [!CAUTION]
> A caution.

---

<details><summary>Raw HTML shows as written.</summary></details>

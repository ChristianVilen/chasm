_⚠️ Potential issue_ | _🟡 Minor_

**Rename unused patched args to satisfy ruff (ARG002).**  
`mock_print_rank_last` is never used in these tests; prefix with `_` or remove if not needed.

Also applies to: 206-208, 258-260, 293-295

<details>
<summary>🧰 Tools</summary>

<details>
<summary>🪛 Ruff (0.15.1)</summary>

[warning] 163-163: Unused method argument: `mock_print_rank_last`

(ARG002)

</details>

</details>

<details>
<summary>🤖 Prompt for AI Agents</summary>

```
Verify each finding against the current code and only fix it if needed.

In `@tests/unit_tests/training/test_eval.py` around lines 162 - 164, Rename the
unused patched parameter mock_print_rank_last to _mock_print_rank_last.
```

</details>

<!-- fingerprinting:phantom:medusa:eagle -->

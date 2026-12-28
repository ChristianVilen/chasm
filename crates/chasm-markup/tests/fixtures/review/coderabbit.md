<!-- coderabbit-ai-generated:v1 -->

**<picture><img src="https://storage.googleapis.com/coderabbit_public_assets/review-comment-icons-v1/major-16.svg" width="16" height="16" align="absmiddle" alt=""></picture> Major** · **Security & Privacy** · **Quick win**

**Apply the non-host attendee filter before the early return.**

The early return at line 165 skips the `seatsShowAttendees` check for every booking without seat references.

<details>
<summary>Proposed fix</summary>
<dl>
<dd>
<br>

```diff
-  if (!bookingInfo.seatsReferences?.length) return bookingInfo;
+  if (!bookingInfo.seatsReferences?.length) {
+    return bookingInfo;
+  }
```
</dd>
</dl>
</details>

The fix keeps the title source (`responses`) unchanged.

<!-- suggestion_start -->

<details>
<summary>Committable suggestion</summary>
<dl>
<dd>
<br>

> <picture><img src="https://storage.googleapis.com/coderabbit_public_assets/pre-merge-checks-warning.svg" width="20" height="20" align="absmiddle" alt=""></picture> **IMPORTANT**
> Review the replacement and indentation, then test before committing.

```suggestion
  if (!bookingInfo.seatsReferences?.length) {
    return bookingInfo;
  }
```

</dd>
</dl>
</details>

<!-- suggestion_end -->

<!-- consolidated_sites_start -->
<!--
<consolidated_sites>
<site>
<role>anchor</role>
</site>
</consolidated_sites>
-->
<!-- consolidated_sites_end -->

<!-- This is an auto-generated comment by CodeRabbit -->

✅ Addressed in commit 44fa604

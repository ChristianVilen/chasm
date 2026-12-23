Here's the plan for passkey sign-in, then I'll wire it up.

## How it fits

The password form stays as it is. A **Sign in with a passkey** button goes above it and runs the WebAuthn ceremony:

1. `POST /api/passkey/options` returns a challenge bound to the session
2. The browser asks the authenticator with `navigator.credentials.get()`
3. `POST /api/passkey/verify` checks the assertion against the stored public key

```ts
export async function signInWithPasskey(): Promise<Session> {
  const options = await post("/api/passkey/options");
  const credential = await navigator.credentials.get({ publicKey: options });
  return post("/api/passkey/verify", serialize(credential));
}
```

## Why CI fails

The failing check is `e2e/sign-in.spec.ts`: it waits for the password field by its placeholder, which the new layout moved into a label. I'll switch the selector to the field's role and name, which survives layout changes.

## Next

- Store credentials in a `passkeys` table keyed by user, with the counter
- Reject an assertion whose counter didn't increase
- Fall back to the password form when the browser has no passkey support

Starting with the table and the options endpoint now. The migration adds `passkeys(id, user_id, public_key, counter, created_at)` with an index on `user_id`, and the options endpoint reuses the session store for the challenge so it expires with the session.

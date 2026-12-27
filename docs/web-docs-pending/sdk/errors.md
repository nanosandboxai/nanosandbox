<!-- target: content/docs/sdk/errors.md (add as a section after "Codes"; the rest of the page is unchanged) -->
## Starting a stopped sandbox

The values of a sandbox's `env` and `secret_env` are saved nowhere. `start` or
`restart` of a stopped sandbox that had some fails with `invalid_state` and names
them, and nothing is started. Pass the values to the same call: `start(env)` in
Python, TypeScript, Ruby, Java, Kotlin and C#, `StartWithEnv` in Go,
`start_with_env` in Rust; the same for `restart`.

## Errors in streams

`exec_stream`, `attach`, following logs and the metrics stream can fail after
they have started. The callback gets everything that came before, then the call
raises the protocol error.

In an attach session, `send_input` and `resize` fail with `transport` when the
console has ended. `read_events` still gives out the remaining output, and then
the end.

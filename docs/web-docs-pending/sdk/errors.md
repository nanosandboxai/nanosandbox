<!-- target: content/docs/sdk/errors.md (add as a section after "Codes"; the rest of the page is unchanged) -->
## Errors in streams

`exec_stream`, `attach`, following logs and the metrics stream can fail after
they have started. The callback gets everything that came before, then the call
raises the protocol error.

In an attach session, `send_input` and `resize` fail with `transport` when the
console has ended. `read_events` still gives out the remaining output, and then
the end.

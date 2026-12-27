<!-- target: content/docs/sdk/errors.md ("Which code when" replaces the rows of the same codes in "Codes"; add the other section after it; the rest of the page is unchanged) -->
## Which code when

| Code | When |
| --- | --- |
| `not_found` | There is no sandbox, snapshot or volume of that name. This holds for every call: a `stop` or an `exec` of a sandbox that does not exist is `not_found`, not `invalid_state`. |
| `invalid_state` | It exists, but can't do that now: an `exec` in a stopped sandbox, the removal of a running one. |
| `bad_request` | The request is malformed: a missing name, a name that is none (`../x`), a relative guest path. |

## Errors in streams

`exec_stream`, `attach`, following logs and the metrics stream can fail after
they have started. The callback gets everything that came before, then the call
raises the protocol error.

In an attach session, `send_input` and `resize` fail with `transport` when the
console has ended. When sending a large input fails in the middle, a part of it was
delivered. `read_events` still gives out the remaining output, and then
the end.

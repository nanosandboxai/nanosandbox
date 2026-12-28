<!-- target: content/docs/sdk/images.md (new page; register it in that folder's _meta.json as "Images") -->
# Which image a sandbox starts with

`pull_policy` in a sandbox's spec says when a start asks the image's registry. It counts for
the first start and for every later one.

| `pull_policy`      | The image is whole here                                     | It is not                          |
| ------------------ | ----------------------------------------------------------- | ---------------------------------- |
| `always` (default) | The registry is asked when it last confirmed the tag more than an hour ago | It is pulled        |
| `missing`          | It is used, however old it is                               | It is pulled                       |
| `never`            | It is used, however old it is                               | The start is refused               |

With `always`, a registry that does not answer within 5 seconds does not hold up the start:
the sandbox uses the image that is here. The same when a newer image can't be pulled whole.
A notice says so in both cases; when you are offline, only once the registry last confirmed
the image more than 24 hours ago.
`NANOSB_IMAGE_MAX_AGE_SECS` changes the hour (`0`: ask at every start); it has no effect for
`missing` and `never`.

`nanosb pull <image>` always asks the registry, and gets the newest image for all three.

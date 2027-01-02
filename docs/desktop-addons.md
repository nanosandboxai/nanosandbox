# Desktop add-ons (format 1)

An add-on is a separate, signed program that adds to the desktop app: lines in
the account menu, a box at the foot of the left panel, a dialog, and places
where sandboxes run besides this computer. Without an add-on the app shows
nothing about add-ons.

The app draws everything itself with its own controls. An add-on sends data,
never HTML, scripts or styles, and gets no access to the app's window.

## Where it is, and what is checked

The app looks in two folders: `addon/` among its own resources (put there by an
installer) and `$NANOSB_HOME/desktop/addon/`. Of the add-ons that pass every
check it takes the one with the higher `release`; it runs at most one.

    addon.json        what it is
    addon.json.sig    signature of addon.json (minisign)
    bin/acme-lab      its program

    {
      "kind": "nanosandbox-desktop-addon",
      "format": 1,
      "id": "acme-lab",
      "name": "Acme Lab",
      "version": "1.2.0",
      "release": 14,
      "system": "macos-arm64",
      "program": "bin/acme-lab",
      "pages": ["example.test"],
      "files": { "bin/acme-lab": "<sha256>" }
    }

The app checks this before every start of the program and
does not start it otherwise:

- the signature over the bytes read, which are the bytes then parsed, against
  the add-on key built into the app (`addon.pub`, not the updater's key). An app
  built without one takes no add-ons. Only a development build, or a
  trial build made with `NSB_TRIAL_BUILD=1`, also takes a test key
  (`NSB_ADDON_TEST_PUBKEY`); Settings → About then says so. A key given twice in the file is refused.
- every file's sha256, and that `program` is one of `files`. A file that is not
  listed is refused, except `.DS_Store`. So are links and any path that is not
  plain (`..`, an absolute one, `:`, a trailing dot or space, two that differ
  only in case).
- On macOS and Linux, that no other user can change its folder, anything in it,
  or the two folders above it. (A program of the same user could swap a file
  between the check and the start. It could also do anything the add-on can.)
- `system` is this computer's.
- `release`, a number that only goes up, is not below the minimum built into the
  app (`addon.min`, raised by hand to block a bad one) nor below the highest
  this computer has run. The second is kept in the user's own files, apart for
  each `id` and key, once the program has said `ready`; it guards against mistakes, only the first is firm.

A refused add-on leaves one line in the app's log, and nothing on screen.

**An add-on is not sandboxed.** It runs as the user and could read what the app
reads. The signature is what decides that it is trusted.

An update is written into a new folder and put in place by renaming, while no
program of the add-on runs. The app does not look for add-on updates.

## How they talk

The app starts `<program> --format 1` at launch and ends it by closing its
input. The environment is cleared except for `NANOSB_HOME` and what a program of
the system needs: `HOME`, `LANG`, `TMPDIR`; on Windows `SYSTEMROOT`,
`USERPROFILE`, `LOCALAPPDATA`, `APPDATA`, `TEMP`; on Linux
`DBUS_SESSION_BUS_ADDRESS`, `XDG_RUNTIME_DIR`; a `PATH` of the system's own folders; and `HTTPS_PROXY`, `HTTP_PROXY`,
`ALL_PROXY`, `NO_PROXY`, which can hold a password, because no program behind such a proxy
works without them. Both sides write one JSON object per line, at most
1 MiB. A line with an unknown `is` or field is ignored. A program that ends by
itself is started again after 1, 5 and 30 seconds, then left alone until the
next launch. What it writes to its error output is not kept.

### From the app

| Line | Meaning |
|---|---|
| `{"is":"hello","format":1,"app":"0.5.0"}` | First line |
| `{"is":"focus","on":true}` | The window got or lost the focus: do work in the background only while it has it |
| `{"is":"chosen","item":"sign-in"}` | A menu line, the box, or a button of the dialog was chosen |
| `{"is":"ask","id":7,"do":"stop","place":"lab","sandbox":"a1"}` | A question about a place; exactly one `answer` with the same `id` follows |

### From the add-on

| Line | Meaning |
|---|---|
| `{"is":"ready","format":1}` | First line, within 10 s |
| `{"is":"view", …}` | All that the app shows now; replaces the last one |
| `{"is":"notice","tone":"success","title":"…","detail":"…"}` | One notification (`info`, `success`, `warning`, `error`); at most one in 2 s, more are dropped |
| `{"is":"open","page":"https://…"}` | Open a page in the person's browser. Only `https` to a host in the signed `pages`, exactly, on the default port, without a user name or control characters; one page for each thing the person chose (closing a dialog is none), within 60 s of it, and only while the window has the focus. The address is never logged or shown to the window. With the test key also `http://127.0.0.1` with any port |
| `{"is":"sandboxes","place":"lab","list":[…]}` | The sandboxes of a place shown in the last `view`; replaces the last list |
| `{"is":"projects","place":"lab","list":[…],"old":null}` | The projects of a place shown in the last `view`; replaces the last list |
| `{"is":"progress","id":7,"text":"…"}` | What a `create` is doing |
| `{"is":"answer","id":7,"ok":{}}` / `{"is":"answer","id":7,"error":"…"}` | `error` is a sentence for the person. With `"unsure": true` it may have been done all the same: a `create` pressed again then has the same `request`. With `"over": true` this `request` is finished: the next press gets a new one |

`view`:

    {
      "is": "view",
      "account": { "name": "Dana", "detail": "dana@example.test" },
      "menu": [{ "item": "sign-out", "label": "Sign out of Acme Lab", "icon": "plug" }, { "heading": "Signed in on two computers" }],
      "box": { "label": "Hours left", "value": "12", "short": "12", "tone": "info", "note": null, "item": null },
      "dialog": { "title": "Finish in your browser", "text": "…", "buttons": [{ "item": "again", "label": "Open the page again" }], "close": "cancel" },
      "places": [{ "id": "lab", "name": "Acme Lab", "icon": "plug", "off": null, "library": ["skills", "mcp"], "identities": true, "images": true }]
    }

Every part can be `null` or missing. Texts are shown as plain text, without
control characters and characters that turn the direction, and cut at a fixed
length; dialogs and notifications carry the add-on's `name`; `icon` is one
of the app's own names (`BAR_ICONS`). A menu line with `off` is shown but can't
be chosen, and `off` says why. `close` is the item chosen when the person closes
the dialog, which is always possible. An `item` has letters, digits,
`-` and `_`, starts with a letter or digit and has at most 64. `off` of a place says why no
new sandbox can be made there now; for its sandboxes, `can` alone decides. At most 8 menu lines, 4 buttons, 4 places, 500 sandboxes a
place and 50 lines a second: the app reads on more slowly then, and drops none.

### Sandboxes in a place

One in a list has `id`, `name`, `agent`, `state` (`starting`, `running`,
`stopping`, `stopped`, `error`), `project` (its name, for the person), `project_id`, `branch`, `started_ms`, `ends_ms`
(when it ends by itself), `note`, `paused` (it is `running`, and stands still)
and `can`: what the person can do with it now, of `start`, `stop`, `remove`,
`pause`, `resume`, `restart`, `retry` (try the failed step of its start again), `extend` (it ends an hour later), `terminal`, `shell` (one
beside its agent), `logs`, `files`, `changes`, `sessions`, `outputs`, `artifacts`, `gets`, `usage`, `pull_request`, `allow` (the place asks on a page of its own
whether this computer may use the sandbox, and lists it anew after the answer) and `page` (open its page in the
browser, for what the app can't do with it). An entry or a `can` the app does not know is left out. They stand
in the app's one Sandboxes list, after this computer's, with the place's name
beside them, and count in its totals. They have no tick box and no details. An
`id` follows the rule for an `item`. The app asks the person before `stop`
(files that are only in the sandbox can be lost), `restart` and `remove`, and shows the `error` of an answer. An answer that never comes changes nothing:
the list says what a sandbox does. The list of a place that leaves the `view` is
forgotten. Of two with one `id` the first counts, also among places and fields.

`steps` are those of its start, at most 20, in order: `id`, `label`, `state` (`pending`, `active`,
`done`, `failed`), `started_ms`, `elapsed_ms`, `detail` (why it failed,
or a sentence on why the running one takes long), `bytes_done` and
`bytes_total`. The app draws them as it draws the start of a sandbox on this computer: all
of them from the first moment, so give those to come too, and only the ones it will have. `problem` says why it
does not work. `facts` are more lines of its Details, `{ "label", "value" }`, at most 12.

### Projects of a place

A place that sent `projects` has projects of its own: `{ "id", "name", "revision",
"agent", "repositories": [{ "address", "branch" }], "last_used_ms" }`, at most 500 with
50 repositories each. They stand in the app's one list of projects, with the
place's `icon` and name. `old` says why the list may be out of date: the app then
shows it in grey, and nothing can be launched in it. An empty list hides them.

The project decides where a new sandbox runs. `form` and `create` have the `id`
of the place's project as `project`, or `null` when the person chose none: the
place then keeps the sandbox without a project, and must not choose or make one.
A sandbox belongs to the project whose `id` is its `project_id`. The app never
matches a name, a folder or a repository. Without a `project_id` it stands under
Uncategorized.

`project_new` makes a project. Its `project` is a UUID that the app chose: the same
question again, after an answer was lost, must not make a second one. The add-on
sends `projects` with the new one right after its answer. The app can keep with a
project of this computer that it now runs in a place. Its folders then stay on
this computer unused, and the place isn't told about them.

`revision` says which state of the project the list shows, by the rule for an `item`.
It goes back with `project_change` and `project_delete`. When the project has another
one by then, nothing may be done, and the answer is an `error` with `"changed": true`:
the app shows the project as it is now, and asks the person to repeat the change. A
project without a `revision` can't be changed in the app. The add-on sends `projects`
right after a change. The sandboxes of a deleted project go on without one.

When a project of this computer moves to the place, the app asks `project_home` whether its home
volume can go along: `can`, and `about`, one or two sentences on what that means or why not. Only
when the person chooses it, `project_new` has its name in `home_volume`. The place then goes on
with the volume, and sandboxes here can't write to it until the person brings it back. That can
take long: a `progress` at least every 2 minutes keeps the app waiting. When only that fails, the
answer is an `error`, and the same `project_new` can come again, with or without `home_volume`.

`project_form` answers with what can be chosen: `agents` (ids), and `fields` like those
of a launch, of which the app shows the `choice` ones. For a `project` that is there it
also has `name`, `revision`, `repositories`, and `agent`, which is `custom` with an
`image` of the person's own. The value `""` leaves a choice open for each launch; an
`agent` that comes back as `custom` leaves the image as it is.

Its `gets` is what a launch in the project offers first, in the groups of a launch. For the kinds
in the place's `library` the form has New there too. An
entry with `held` can't be changed here, and the text says why. What the person ticks or
unticks goes back as `picks` (`true` or `false` by id), only where it changed. When the
project was saved but not all of what it gets, the `error` says so, and the app may send
the same again.

### The library of a place

`library` in a place's part of the `view` names the kinds of entries that the person can
manage there from the app: `skills`, `mcp`, `variables`, `secrets`, `artifacts`, `registries`. Their pages
then have a switch between this computer and the place. A kind the app does not know is left out.

An entry in the list has `id`, `revision` (both by the rule for an `item`), `name`, `about`,
`variable`, `all` (every sandbox there gets it), `projects` (ids of the place's projects that get
it), `sandboxes` (how many have it) and, for an MCP server that the place can sign in to for the
person, `sign_in`: `in`, `out`, `ended` (by the server) or `unknown` (whether it wants one). At most 1000. `library_entry` answers with `revision` and
the whole `entry`, in the fields of its kind:

| Kind | Fields |
|---|---|
| `skills` | `name`, `description`, `instructions`; for a copy from this computer only `text`, the whole `SKILL.md` |
| `mcp` | `name`, `description`, `transport` (`stdio`, `http`, `sse`), then `command`, `args`, `env` or `url`, `headers`; `env` and `headers` are lists of `name` and `value` |
| `variables` | `name`, `variable`, `value` |
| `secrets` | the same. The add-on never sends the `value`, and the app drops one that comes. A change without one keeps it |
| `artifacts` | `name`; and `file`, the path of a file on this computer, for a new one or new content |
| `registries` | `name`, the registry as an image's name has it before the first slash; `username`; and `value`, the password, by the rules of a secret. Every project there can use it, so `project` is `null`. The name never changes |

The app saves nothing there by itself. `library_save` has 1 to 20 `changes` (`kind`, `id`,
`revision`, `entry`, `project`); the `id` of a new entry is a UUID that the app chose, its
`revision` is `null`, and `project` is the place's project that gets it. The add-on prepares them,
sends an `open` with the place's own page, and answers with an id, `asked`. **Only the person's yes
on that page may save them.** The page says what will be saved: it is the place's protection
against a program on this computer that asks in the person's name.

While its dialog is open the app asks `library_asked` every 2 seconds: `state` is `waiting`,
`saving`, `answered`, `expired` or `unknown` (the place can't say whether they were saved), and `results` has `id`, `state` (`done`, `refused`, `failed`)
and `why` for each change. `library_cancel` takes changes back that wait, and does nothing to
others. `library_delete` is the one change that is done at once; the app has asked the person
before and said who has the entry. It follows the rule for `revision` of a project.

### Images of the person's own

`images` in a place's part of the `view` says that the place answers `image_check`, and that a
project there can have an image instead of an agent. `project_new` and `project_change` then have
the `agent` `custom` with the `image`; without an `image` it stays as it is. Such an image counts
only after the person's yes: the add-on saves the rest of the project, sends one `open` with the
place's own page, a `progress` at least every 2 minutes, and its answer after theirs. When only the
image was not saved, the answer is an `error` that says so, and the same question can come again.
In the list the project's `agent` is `custom` then, and the `form` for it begins with its image.

The app never sends its own logins for registries. `login` in the answer to `image_check` says that
one at the place would help.

A sign-in to a server is given only on the place's own page: `library_sign_in` opens it, and the
app reads the list again when its window is in front. `library_sign_out` ends it at once; the app
has asked the person before.

An entry of this computer goes to a place only when the person copies it. The secret values
inside an MCP server stay here: `${NAME}` stands in their place, and the app says which secrets
to add there.

`do` is one of:

| `do` | With | Answer |
|---|---|---|
| `project_form` | `place`, `project` (`null` for a new one) | `name`, `revision`, `repositories`, `agents`, `agent`, `image`, `fields`, `gets` |
| `project_home` | `place`, `home_volume` | `can`, `about` |
| `project_new` | `place`, `project`, `name`, `repositories`, `agent`, `image`, `values`, `picks`, `home_volume` | `{ "id" }` of the new project |
| `project_change` | the same, and `revision` | `{}` |
| `project_delete` | `place`, `project`, `revision` | `{}`, also when it is already gone |
| `image_check` | `place`, `image` | `good`, `text` (one or two sentences), `login` |
| `library` | `place`, `kind` | `entries` |
| `library_entry` | `place`, `kind`, `entry` | `revision`, `entry` |
| `library_save` | `place`, `kind`, `changes` | `{ "asked" }`, after an `open` with the page |
| `library_asked` | `place`, `kind`, `asked` | `state`, `results` |
| `library_again` | `place`, `kind`, `asked` | `{}`, after an `open` with the same page |
| `library_cancel` | `place`, `kind`, `asked` | `{}` |
| `library_delete` | `place`, `kind`, `entry`, `revision` | `{}`, also when it is already gone |
| `library_sign_in` | `place`, `kind`, `entry` | `{}`, after an `open` with the page |
| `library_sign_out` | `place`, `kind`, `entry` | `{}`, also when it is already signed out |
| `identities` | `place` | `identities`: `id`, `name`, `about` (what it can do there), `on`, `used_ms` |
| `identity_off` | `place`, `identity` | `{}`: its access has ended |
| `identity_page` | `place` | `{}`, after an `open` with the page where they are made and changed |
| `form` | `place`, `project`, `agent`, `repositories`, `home_volume`, `values`, `picks`, `extras`, `again` | `fields`, `notes`, `problem`, `repositories`, `most`, `cost`, `copies`, `variables`, `gets`, `volumes`, `extras_problem`, `links` |
| `create` | `place`, `project`, `agent`, `repositories`, `home_volume`, `values`, `picks`, `extras`, `variables`, `request` | `{ "id" }` of the new sandbox, which the app then opens; without it the app shows the list |
| `start`, `stop`, `remove`, `pause`, `resume`, `restart`, `retry`, `extend` | `place`, `sandbox` | `{}` |
| `allow` | `place`, `sandbox` | `{}`, after an `open` with the page |
| `forget` | `place`, `sandbox`, `session` | `{}`: this saved conversation is deleted. Asked only with `sessions` in `can` |
| `page` | `place`, `sandbox` | `{}`, after an `open` with the page |
| `look` | `place`, `sandbox`, `look` | what was looked at |

`look` only reads. The app asks for it when the person opens a view, and again
every 10 seconds while the logs are shown. The side panel asks for the last five and `changes`
once a minute while it is on screen, and for `usage` twice. A path is one inside the sandbox's
home, which is `.`:

| `look` | Needs in `can` | Answer |
|---|---|---|
| `{"do":"logs"}` | `logs` | `text`, the last lines |
| `{"do":"folder","path":"."}` | `files` | `entries` (`name`, `kind`: `folder`, `file` or `other`, `size`, `link`) and `more` |
| `{"do":"file","path":"a.txt"}` | `files` | `size`, `text` (`null` when it is no text or too long), `too_long` |
| `{"do":"changes"}` | `changes` | `repositories`: `path`, `branch`, `files` (`path`, `added`, `removed`, `status`: `added`, `changed` or `deleted`), `more` and `pull_request` (`number`, `url`), when one was made of it |
| `{"do":"diff","repository":"shop","file":"a.ts"}` | `changes` | `text` as git writes it, `binary`, `more` (it was cut) |
| `{"do":"pull_request","repository":"shop"}` | `pull_request` | What a pull request would hold: `repository`, `into`, `as` (the login it is made with), a free `branch`, `before` (`branch`, `number`, `url`, `open_at`: one that was made earlier), `by_hand` (the place only pushes), `commits` (at most 50 first lines) with `more`, and `uncommitted` (a count). Or `problem` and `give`, an `item` with its `label` that helps, such as "Give login" |
| `{"do":"sessions"}` | `sessions` | `supported`, `can_delete`, `sessions` (`id`, `title`, `updated_ms`, `messages`), the newest first |
| `{"do":"outputs"}` | `outputs` | `files` (`path`, `size`, `updated_ms`) that it made and that are no code |
| `{"do":"artifacts"}` | `artifacts` | `files` that it was given, the same |
| `{"do":"gets"}` | `gets` | `entries`: `id`, `kind` (`skill`, `mcp`, `variable`), `name`, `about`, `state` (what is the matter with it), `secret`. Never a value |
| `{"do":"usage"}` | `usage` | `cpus` that are busy, `of_cpus`, `memory`, `of_memory` in bytes |

`more` says that there is more than was sent. The app shows all of it as plain
text, at most 5000 entries or files.

`identities` in a place's part of the `view` says that programs can sign in there with identities, and that the
app may list them. The app shows a page for them only then. It turns one off after a question.

### In the Workspace

`pull_request` has a dialog of its own, from what the look said. The ask has `place`, `sandbox`, `repository`,
`branch`, `title`, `text`, `draft` and `commit`: `null`, or the `message`, `name` and `email` with which the place
commits what isn't committed yet. The author is suggested from the person's own git settings and can be changed. The answer
has `branch`, `number`, `url` and `open_at` (where one is opened by hand), and may take 120 s. **The place must never push to the
base branch or to a branch that it didn't make itself**, and the login it pushes with never comes to the app. An address in
an answer is opened only when the person clicks on it, and only `https` without a user name or a port.

A sandbox with `terminal`, `shell`, `files` or `logs` opens from its
row as a tab or panel of the Workspace, beside this computer's, with a view for
each of these. A cloud icon beside its name has the place's `name` as its label. While it starts, and when it failed or ended, the pane shows its `steps` first. The side
panel is that of this computer's sandboxes, from the same parts. With `changes` it
lists the changed files of each repository; the diff of one shows over the
sandbox's views. Closing the tab leaves the sandbox running. The app does not
open these tabs again at its next start.

### The terminal of a sandbox

For `terminal` the app starts the program once more, checked again and with the
same environment: `<program> --format 1 terminal <place> <sandbox>`. For `shell`
it adds the word `shell`. For another conversation it adds `session <id>`, or `new`: the person was asked, so
the program ends the agent that runs and starts it with that one. It ends when
the terminal does. At most 8 run at a time. Again one JSON object per line.

From the app:

| Line | Meaning |
|---|---|
| `{"is":"size","cols":80,"rows":24}` | First line, and at each change |
| `{"is":"data","b64":"…"}` | What was typed or pasted. Only while the last state is `live`, and never a second time |

From the program:

| Line | Meaning |
|---|---|
| `{"is":"live"}` | Connected: it takes what is typed |
| `{"is":"again"}` | Not connected, and it tries again by itself. The app says so |
| `{"is":"data","b64":"…","replayed":false}` | Output, base64. With `replayed` it was on a screen before: the app draws it, but doesn't send the answers that a terminal gives to questions in it |
| `{"is":"reset","modes":"…"}` | Output was lost: the app empties the screen and writes `modes` to it |
| `{"is":"end","code":0,"error":null}` | The last line: the exit code, or a sentence for the person |

The app reads on while it has less than 4 MiB that is not on the screen yet;
then the program waits. When the person closes the terminal, the app closes the
program's input. The program then has 5 seconds to end, and the sandbox goes on.

### A new sandbox in a place

New sandbox asks first where it runs: on this computer, or in a place without
`off`. For a place it shows the agent, the project with its Git repositories, and the `fields`:
`{ "id", "label", "help", "kind": "choice" | "text" | "lines" | "switch", "choices":
[{ "value", "label", "disabled" }], "value", "problem", "link" }`, at most 16 with 100 choices each. A choice with
`"disabled": true` is shown but can't be picked, and the field's `help` says why. An app that doesn't know `disabled` lets
the person pick it, so the place has to refuse that value. A `text` is one line of at most 256 bytes; `lines` is a text of more lines, at most 128 KiB. An app that doesn't know a kind leaves the field out. The app
asks `form` again when a value, the agent, the project or its repositories change, sends the
`values` by field `id`, and shows the values that come back; an answer to an
older `form` is dropped. `notes` (at most 8) are lines under the fields, such as
a hint. `cost` is one line of text about what the sandbox costs with these values, or `null`. With `"copies": true` the sandbox starts with a copy of the home volume that is chosen, and the button says "Launch with a copy". With `"variables": true` the place takes variables only for this
sandbox. They can be secrets: only `create` has them, as `"variables": { "NAME": "value" }`, and an add-on must not
write them down or repeat them in a message. `gets` is what the sandbox gets, in the kinds `skills`,
`mcp`, `variables` and `artifacts`: `{ "kind", "off", "entries": [{ "id", "name", "about", "secret", "given", "on",
"slot" }] }`, at most 500 of a kind and never a value. With `off` nothing of the kind can be chosen there, and it
says why. `given` says for whom the entry is; a launch has nothing `on` before the person ticks it, and
it gets only what is. And of the entries with the same `slot` only one can be `on`. What
the person ticks or unticks comes back as `"picks": { "id": true }`; the place answers with the new `on`. For the
kinds in the place's `library` the form has New (Upload for files) as well: that is a `library_save` like any other,
with the person's yes on the place's page, and then the entry's id is among the `picks`. A new secret is always given
to the sandbox's project, and none can be added for a sandbox without one. `problem` keeps the button off and says why. A field's own `problem` does too, and stands
under it once it has a value.

`volumes` is what can be a volume beside the home: `{ "value", "label", "held" }`, at most 200. `held` says why one can
only be read now. Without `volumes` the place takes none. Those that the person adds come back as
`"extras": [{ "name", "path", "readonly" }]`, `name` being the `value`, and `extras_problem` says by name what is wrong
with one. A field can have one `link` as well, which stands behind its `help`. `links` (at most 4) are `{ "item", "label" }`: a click sends `chosen` with the `item`, and the place opens its page.

The app draws the list of repositories: those of the project, and those that the person adds
only for this sandbox. The place gets each as `{ "address", "ticked", "start", "branch",
"commit", "unpushed" }`. `start` is the branch to start from, or `null` until one is picked.
`branch`, `commit` and `unpushed` (the number of commits no branch of `origin` has, as last
fetched) say what the project's folder on this computer has of it; each is `null` when that is
not known. A user name, password, token or query in an address is removed, and a repository
that is only on this computer isn't sent. A `create` gets only the ticked ones, each with its
`start`. `home_volume` is the name of the project's home volume on this computer, or `null`.
The app sends all this only once the person has picked the place, and says itself which work
stays behind.

The place answers with `repositories`, one for each `address` as it was sent:
`{ "address", "access": "public" | "private" | "none" | null, "problem", "branches", "base", "give" }`. `give` is `{ "item", "label" }`, or `null`: where the person can give the place access, a
button beside the repository sends `chosen` with the `item`, and the place opens its page.
`private` is one that the place read with the person's own login, `none` one it can't read,
and `null` one it knows nothing of now; `problem` says why. `branches` has at most 100 names,
and `base` is the one to start from when none is picked. `most` is how many one sandbox takes;
without it, one. The button stays off while a ticked one can't be read, is still being
checked, or there are more than `most`. With `"again": true` the person asks to look again at
those that could not be read.

A `create` may `open` one page, when the place needs a yes of the person first, and says so in a `progress`.

`request` is a UUID for one press of the button. A `create` may say nothing for 2
minutes; after that the app says that it doesn't know whether there is a sandbox,
and the same create, pressed again, has the same `request`: the add-on must never
make two for one, and what came with the first counts. A `library_save` has 3 minutes, every other
question 30 seconds. A create goes on when the
person closes the form.

## What the app never does

- It asks an add-on for no key, password or token, and shows none that comes.
- It sends an add-on no secret, sign-in, variable or file content, except what the person
  types into or copies to the library of a place.
- It takes no decision from an add-on's word about rights or limits; these are
  for the add-on to check.

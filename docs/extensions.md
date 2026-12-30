# Extensions of `nanosb`

An extension adds commands to `nanosb`. `nanosb <command>` starts the program of the
extension that has the command, with the same arguments and the same terminal, and ends
with its exit code. `nanosb --help` lists the commands of all extensions, and
`nanosb help <command>` asks the program for its own help (`<command> --help`).

## Install one

An extension is a folder in `~/.nanosandbox/extensions` (`$NANOSB_HOME/extensions`), with
a description and a program:

```
~/.nanosandbox/extensions/hello/extension.json
~/.nanosandbox/extensions/hello/nanosb-hello
```

```json
{
  "format": 1,
  "program": "nanosb-hello",
  "commands": [{ "name": "hello", "about": "Say hello" }]
}
```

- Names of folders and commands have small letters, digits and `-`, and start with a letter.
- `program` is the name of a file in the same folder. The command is its first argument.
- To remove an extension, delete its folder.

The program gets `NANOSB_BINARY_PATH`, the path of the `nanosb` that started it, unless it
is set already.

## What is not used

- **Nothing is searched for on the `PATH` or in the current folder.**
- **A command of `nanosb` itself always wins.** If two extensions have the same command,
  neither is used for it.
- The home, the folder of the extensions, that of the extension, its description and its
  program must belong to you or to root, and nobody else may be able to change them. On
  Windows they must be in your profile. Links are not followed (the home itself may be one).

`nanosb --help` says which extension is not used, and why. So does a command that `nanosb`
does not know.

An extension runs with all your rights, as any program that you install. Its files are not
checked for who made them.

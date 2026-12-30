# What 1.0 promises

From 1.0 Genoma follows [semantic versioning](https://semver.org). An
interface written for 1.x runs on every later 1.x.

## What is covered

- What `genoma reference` lists (`docs/reference.md`): the nodes and their
  properties, `g`, the `@genoma/*` services, the kit's components and what
  they take, with the behaviour written there.
- The commands of `genoma` and what they print for programs (`genoma ipc`).

## What is not

- The Rust crates: they are Genoma's own parts, and Stroma builds against a
  precise version.
- The look of the kit to the pixel, the text of logs and errors, the content
  of a crash report, `genoma snapshot`'s `tree.json`.
- What the reference does not mention.

## How it changes

- **Something new** (a property, a service, a field, an option left out by
  default) comes in a minor version.
- **A name that changes** gets the new one in a minor version, and the old one
  goes on answering until 2.0. The log says once where it was used, the
  reference calls it an old name, the changelog lists both.
- **What is removed**, or changes its meaning, waits for 2.0 and is marked
  **Breaking** with what to write instead.
- **A defect**: when the behaviour is not what the reference says, it is
  mended in a patch version and told in the changelog, also where something
  leaned on it.
- An app asks for the least version that has what it uses (`genoma>=1.2`) and
  stays under the next major (`genoma<2`).

## How names are written

- A property of a node or of a component is `color`, as CSS has it, and so is
  `color_bottom`. Everywhere else it is `colour`: `g.colour`, a service's
  fields, the terminal's `colours`.
- What a service has several of is its plural when it has a name of its own
  (`devices`, `players`, `windows`) and `list` when the service is named after
  it (`apps.list`, `displays.list`).
- What went wrong is `error`: `""` or `nil` when nothing did.
- `g.folder` gives what is in a folder at once; `g.directory` reads off the
  loop and hands out a window at a time, for a file manager.

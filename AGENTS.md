# Working instructions

These instructions apply to everybody who works on this repository, people and agents.

Jaime Rivas decides what SynckHub PDF is. Decisions are recorded in
[`docs/decisions.md`](docs/decisions.md); a chat is not the record. Ask in an issue before you
build something large, and keep a pull request to one thing.

**What people run:** the newest tag `v…`. `main` is ahead of it.

## Engineering style

Be optimal, efficient, pragmatic, opinionated, and obsessed with correctness,
simplicity, and long-term maintainability. Prefer the smallest complete model.
Do not add speculative abstractions, indirection, configurability, or fallback
paths without a present requirement. Delete code that a decision made obsolete.

## Hard rules

- **One app here.** Folio and every other app has a repository of its own. What two apps need is in
  [synckhub/shared](https://github.com/synckhub/shared), and its `shell` is their frontend; code one app needs stays in
  that app until a second app needs it. A change of the shared code is
  finished when Folio and SynckHub PDF both use it, the same day: [how](docs/building.md#the-shared-code).
- **Reuse first.** Before writing anything substantial, look for a
  maintained open-source project whose licence fits, and build on it: pin a
  revision, contribute fixes upstream. Write our own only when nothing fits.
  Our added value is the interface: one consistent look and interaction
  across every app, and one AI integration. Interface two apps share
  lives in the shell of `shared`.
- **Licence.** Everything of ours is Apache-2.0. Never depend on, copy or
  adapt GPL, LGPL or AGPL code. Vendored third-party code lives under
  `vendor/<project>/` with its pinned upstream revision and licence file. Every
  crate takes its `license` and `authors` from the workspace.
- **Byte fidelity.** Opening and saving an unchanged document reproduces its
  exact bytes. An edit changes only the bytes it intends to change, preserving
  line endings and the spelling of untouched syntax. Every editing command gets a
  test that asserts the resulting source bytes, selection, and undo/redo.
- **No legacy.** Never keep an old form of the code, of a setting key or of
  a file name beside the new one; delete it with its tests.
- **No notices that nobody asked for.** Never add a notice, disclaimer, warning, consent question,
  explanation, or extra security or privacy step that Jaime did not ask for. If you think that one is
  necessary, say so in the chat in one or two sentences, and build without it until Jaime decides.
  Before a release, show Jaime every new text that people will see. Confirmations before an action,
  error messages and facts about the person's own file are not notices.
- **User-facing strings** go through the localisation catalogue, never inline
  literals in UI code. English is the only shipped language for now.
- **Platforms.** macOS and Windows.

## Verification

Builds and tests are the main cost of agent work, and somebody waits for them.
Do the minimum useful check for the change, once, when the change is done.

- **Text, docs, comments, formatting:** read the diff. Run nothing.
- **Code:** `cargo fmt --all`, then the tests of the changed behaviour by name
  or module, such as `cargo test workspace::tests::recovery`. They compile the
  package, so no separate `cargo check`. When no test covers the change, one
  `cargo check -p <package>`.
- **Look and feel:** look at it in the app or in a picture. No tests per tweak.

The full suite is `cargo clippy --workspace --all-targets -- -D warnings` and
`cargo test --workspace`. It runs on macOS and Windows before a version is tagged, and
otherwise only when a maintainer asks for it.

Do not repeat a check that passed unless the code changed since or something
points to a problem. Do not run the tests first just to see that they pass.

**Write a test only when it guards** a bug just fixed that could come back, a
contract (file formats, byte fidelity and undo of editing commands, imports and
exports), or logic with edge cases that are hard to check by hand. Do not test
pixel values, labels or wiring that the compiler checks. Extend an existing
test before adding one.

Say briefly what was run and what was not, and never call something verified
that was not. Performance or UI claims need the measurement or screenshot that
supports them. Report failures as failures; never weaken a test to make it pass.

## References

- `docs/building.md` is how to build. In `shared` are [the look](https://github.com/synckhub/shared/blob/main/docs/design-system.md)
  and [how a version is made](https://github.com/synckhub/shared/blob/main/docs/releasing.md).
- Zed's `editor`, `text`, `rope`, `clock` and `workspace` crates are GPL-3.0-or-later: learn how
  they behave, never copy or adapt their code. `gpui` and `sum_tree` are Apache-2.0.
- Use primary sources for claims about other software and formats.

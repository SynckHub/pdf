# Decisions

What was decided about SynckHub PDF, and why, newest last. A later decision that changes an
earlier one says so. Those before 1.0.0 are in the code itself.

## 1 · The work is done in public (28 Dec 2026)

- **This repository is the only one where SynckHub PDF is developed. It starts with version 1.0.0.** Every change is made here, faults and wishes are its issues, and a change from
  anybody comes in by a pull request.
- **Only the signing is elsewhere,** in a private repository without any code of the apps, since it has the
  certificates of Synergy Inc. and the computers that build. It builds a tag of this repository, whose
  commit must be in `main`. This one has no secret and no computer of ours, so a
  pull request can never reach them.

## 2 · Each app has its own repository (31 Dec 2026)

- **Folio, SynckHub PDF and each new app have a repository of their own,** and what two of them need is in
  [synckhub/shared](https://github.com/synckhub/shared). Each app has its own version and is released alone.
- **An app takes one commit of `shared`,** which its `Cargo.toml` names. A change there is finished when Folio and
  SynckHub PDF both use it, the same day, so that the apps stay alike.

## 3 · SynckHub PDF can have the person's SynckHub account (31 Dec 2026)

- **Whoever signs in, and whose company has an Assistant in SynckHub, has it in the pane of SynckHub PDF,** with the
  same conversations. [How that works](https://github.com/synckhub/shared/blob/main/docs/decisions.md) is the same
  in each app. Without an account the app does all that it did before.
- **What the Assistant changes in a PDF is one step to undo,** as it is with Claude and ChatGPT.

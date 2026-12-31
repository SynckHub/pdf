# SynckHub PDF

**Everything you need to do with a PDF, in one free app.** Read it, edit it, comment, fill it in, sign it, compare two
versions, and redact what others must not see.

![An agreement in SynckHub PDF with comments beside it](docs/pictures/comments.png)

[Download it for macOS or Windows](https://github.com/synckhub/pdf/releases/latest). It is free, and needs no account.

- **Edit** the text and the pictures of a page, and add your own.
- **Comment** with notes, highlights, drawings and stamps.
- **Fill in and sign** forms, with a typed, drawn or scanned signature, or with a certificate.
- **Compare** two versions and see every change.
- **Protect** with passwords, and redact so that what is under the bar is gone.
- **Search** scanned pages too, after their text is recognised.
- **Ask your own Claude or ChatGPT** about what you are reading.

See more of it at [synckhub.com/pdf](https://synckhub.com/pdf/).

## The code

[How to build it](docs/building.md). The app is in `apps/pdf`, and in `vendor/pdfcraft` what we changed
of [PdfCraft](https://github.com/storytold/pdfcraft), the engine it is built on. The windows, panels,
settings and AI assistant that it has in common with our other apps are in
[synckhub/shared](https://github.com/synckhub/shared).

## Questions, faults and changes

Tell us in the [issues](https://github.com/synckhub/pdf/issues) what does not work or what you
miss. Best is a file that shows it, if nothing in it is private. A
security problem goes to [a private report](https://github.com/synckhub/pdf/security/advisories/new)
instead.

All work on SynckHub PDF is done here, and pull requests are welcome. [AGENTS.md](AGENTS.md) says how we
work, for people and for agents. For something large, open an issue first. What you send is under the
licence below.

## Authors and licence

Created by Jaime Rivas, it belongs to Synergy Inc. It is under the
[Apache License 2.0](LICENSE): anyone may use, change and share it, also in a closed
product, if the licence and the [copyright notice](NOTICE) stay with it. Code from other projects in `vendor/`
keeps its own licences.

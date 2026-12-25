# Contributing

Bug reports, times from other Macs and pull requests are welcome.

## Before you write code

For a small mend, open a pull request. For a new feature or a change of the Rust or C API, open an issue first and say what your program needs.

## Where code may come from

binkr was written from a description of the format. To keep it that way:

- Do not send code, tables or comments taken from the SDK or the source of Epic Games or RAD, or from a leak of it.
- If you have read that source, please do not write decoder code for binkr. Reports and tests are still welcome.
- Do not add video files of games to the repository or to an issue. `examples/make_file` writes a file to test with.
- Code from another free project needs a licence that fits GPL-3.0-only, and a line that says where it comes from.

## Checks

You need a Mac with Apple Silicon and Rust 1.88 or later.

    ./check.sh          format, clippy, tests, examples, words
    ./check.sh --gpu    the test of the Metal bridge too

Without Metal 4, set `BINKR_TEST_NO_METAL=1`. GitHub runs the same script on every pull request.

- All four modes must give the same pictures. If you touch a decoder, compare `examples/checksum` in every mode.
- If a change is about speed, give the times before and after, with the Mac, the size of the video and the mode.
- A new test should fail without your change.
- Every file names its licence and the author in its first lines; `check.sh` looks for them.

## Licence

Your contribution is published under GPL-3.0-only, like the rest.

<!-- SPDX-License-Identifier: GPL-3.0-only
     Copyright (C) 2026 fxd0h <weimaraner@gmail.com> -->

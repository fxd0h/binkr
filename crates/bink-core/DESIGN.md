# bink-core: design (one page)

Written from the format description and from earlier kernel work of the author. No other decoder was read. "(04, 4.3)" = part and section of the description.

**One walk.** `walk.rs` goes through the macroblock rows once. A macroblock is read, predicted, transformed and written to the picture
at once; no coefficient outlives its block (one 128-byte scratch block). After each macroblock row the smoothing (06) follows **one
block row behind**, on rows still in the first or second level cache.

| choice | why it should be cheaper | how it is measured |
|---|---|---|
| Smoothing one block row behind the drawing | Slopes need the DC values of the row below, so a lag of 8 rows is forced anyway. The same lag keeps the last block row unfiltered until the next macroblock row is read, so averages (03, 3.4) come from the picture, only when an intra block asks, with no store of their own | bench, `smooth` share |
| A block that did not change is not touched | The target buffer is the picture before the last. A per-macroblock serial says when its samples last changed; if the target already holds them, nothing is copied. Otherwise runs of blocks become long row copies | bench `still` with and without the target's serial |
| Runs of skipped macroblocks from one count | Skip moves to the front of the type list, then a run is a string of 1 bits | bench `still` |
| Flat intra blocks are drawn once | The slope pass replaces every flat block, so the walk does not fill them | bench `key` |
| Edge filter in 8 bits | halving subtract, rounding shift, saturating signed add give the exact result without widening: 16 columns an instruction | bench, `smooth` share |
| Motion edges as bit masks | four vector pairs compared at once; a row with even motion costs a few instructions | same |
| Transform by the places used | an OR of the places tells which halves of the block are zero: four variants | bench `key` |
| One vector for four quarters = one 32x32 prediction | the vertical filter starts once, not twice | bench `pan` |
| Up to two pairs of zeros and level, and the end after them, from one 2048-entry table; place and weight in one word | fewer steps, so fewer wrong guesses of the branch at the end of a block | bench |
| DC differences always two at a time, flat residuals always added | a fixed number of steps has no wrong guesses | bench |
| The next macroblock's reference is asked for ahead | it most often lies to the right of this one's | bench |
| Threads by slice | An option (`set_threads`): it lowers the wait, not the work. Each slice leaves out the block rows at its borders; they are finished after all slices, vertical edges before horizontal ones | bench with 1, 2, 4, 8 threads: wall and CPU time |

**Memory.** Per block one 16-bit word a plane (intra mark, class, DC), per quarter one vector, per macroblock kind, two quantisers, serial.
1080p: about 0.2 MB, touched in order. Pitch: multiple of 64, never of 1024 (32 rows of two pictures would fall in the same cache sets).

**Safety.** Bits: before each piece of bounded length the reader checks that the whole piece is inside the packet; near the end it moves to a
padded copy. All sample positions come from limited vectors (04, 4.3) and checked plane sizes. Quantisers, vector lengths and slice
positions are checked. On an error the picture is unfinished and the serials are void.

**Parts** (one file each, so that a change of the contract stays local): `tables` 07, `bits`, `syntax` 01 to 04.1, `motion` 04, `transform` 05,
`smooth` 06, `walk` = the order of work, `pool` = the threads, `lanes` = eight 16-bit numbers as one, `plain` = the same format written slowly, whole picture by whole picture (test reference),
`maker` = random valid streams, `container` + `bin/judge` = files.

<!-- SPDX-License-Identifier: GPL-3.0-only
     Copyright (C) 2026 fxd0h <weimaraner@gmail.com> -->

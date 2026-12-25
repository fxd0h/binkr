# Changes

## 0.2.0

The video core and the audio decoder were written anew, for the CPU and for Metal 4. The Rust and C APIs keep their names. New:
`backend_in_use`, subtitles from SRT files, the example `checksum`, and tests that need no video file. Tickets of overwritten pictures are
now refused. The first Bink Audio coding is not supported.

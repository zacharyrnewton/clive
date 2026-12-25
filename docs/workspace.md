# Choose a workspace

Choose an existing media directory and a separate, private work directory.
The operator supplies these trusted roots and executable locations.

- **Media** can stay in subfolders. Use the same path relative to the media
  root in inspection commands and in each source's `file` field. Separate
  names with `/`. Clive rejects absolute paths, empty components, `.` and `..`.
- **Work files** including projects, edit JSON, exports and other outputs use
  single filenames directly in the work directory. Keep it under your control.
  Clive checks for hard-link support before encoding so it can publish new
  outputs without overwriting existing files.

Both directories require regular files. Hidden names and symlinks are
rejected at every step below either root.

```sh
mkdir -p work
clive-studio media work probe left.mp4
clive-studio media work frame left.mp4 1500 640 left.png
clive-studio media work levels left.mp4 -38 500
clive-studio media work compare left.mp4 right.mp4 500
```

Each `.clive` project is one versioned JSON file. It stores the accepted
edit, source fingerprints, revision and history. Keep the original
recordings in place. Rename older `.clive.json` files to end in `.clive`
before opening them.

## Recordings with the same filename

Give each recording its own source key. For two synchronized tracks with
at least one second of audio, use the common folder as the media root.

```sh
clive-studio media work probe Host/Tracks/take.wav
clive-studio media work probe Guest/Tracks/take.wav
clive-studio media work apply session.clive 0 <<'JSON'
{
  "audio": {"end_sample": 48000},
  "sources": {
    "host":  {"file": "Host/Tracks/take.wav", "gain_db": -6},
    "guest": {"file": "Guest/Tracks/take.wav", "gain_db": -6}
  }
}
JSON
clive-studio media work show session.clive --edit
clive-studio media work render session.clive wav session.wav
```

Render again with the same media root or a copy of the tree. If a required
recording is missing, restore it at the saved path and retry. Clive never
substitutes another file with the same name.

`show` needs an existing media directory but never opens the recordings.
If the media drive is offline, use the work directory for both arguments
to recover the saved paths with `clive-studio work work show session.clive --edit`.

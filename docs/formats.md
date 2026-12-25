# Input support

The bundle enables FFmpeg's available decoders and parsers under
LGPL 2.1 or later. Clive uses dav1d for CPU decoding of AV1. Input
containers are selected for local, single-file recordings. See
[Choose an export](export.md) for output formats.

- Video containers include MP4/MOV, Matroska/WebM, AVI, MXF, MPEG-TS,
  MPEG-PS, DV, ASF, FLV, IVF and YUV4MPEG. Examples of video codecs are
  H.264, HEVC, AV1, VP8, VP9, ProRes and DNxHD/DNxHR. Clive rejects
  non-square pixels, including standard-definition DV and anamorphic
  DVCPRO HD picture. Their audio can still be used.
- Audio inputs include WAV, Wave64, AIFF, CAF, AU, FLAC, MP3, Ogg,
  AAC (ADTS or LOAS), AC-3, E-AC-3, DTS, AMR, APE, WavPack, TTA and
  audio in video files. Codecs include ALAC, AAC, Opus, Vorbis and
  big- or little-endian PCM.
- Still images use PNG or JPEG.

Run `clive-studio doctor | jq '{input_formats, input_codecs}'` to see the
installed demuxers and audio and video codec names. Compare them with
`format_name` and `codec_name` in `probe`. Format aliases stay grouped
(for example, `matroska,webm`). These lists describe separate capabilities.
The `rawvideo` and `f32le` readers serve internal pipes. Clive cannot
auto-detect those headerless formats in standalone files.
Check the actual file with `frame` or `levels` and try a short render.
The container, stream profile, timing and edit requirements also determine
whether a recording is usable. Use trusted local recordings. Clive restricts
media access to file descriptors and runs decoders without a sandbox.

## Current limits

Clive uses the first video and audio streams
in each file. Use progressive SDR video with square pixels. Check
`field_order` in `probe` when available. Clive does not deinterlace
video, so interlaced footage can show combing in motion. Clive rejects
tagged HLG, PQ, BT.2020 primaries and non-square pixels. When a YUV
video has no matrix tag, frame extraction and rendering assume BT.709 at
1280 pixels wide or 720 lines and above. Smaller untagged video and JPEGs
use the decoder's BT.601 default. Inspect untagged footage visually.
`levels`, `align`, `compare` and `sync` reject audio longer than two hours per file,
even for a short edit.
Transcript requests cover up to two hours each. Projects and edit inputs
are capped at 16 MiB including history. Branch before reaching this limit.
Rendering runs in the foreground. Repeated short shots can be slow
because switching to another camera can require a new seek.
Rendering can fail if a video with rotation metadata changes resolution
or pixel format midstream. Use a copy with both held constant.
Each selected clip or sound still decodes audio from the start of its
program or file to preserve processing and timing. Without a storyline,
previews process the microphone mix from the start. There is no
persistent worker, automatic relinking, cross-camera drift correction, GUI or MCP server.
A killed process may leave an unpublished hidden temporary file.

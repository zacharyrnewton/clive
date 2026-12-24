# Development dependency inventory

This is a source build. No production media, models or third-party executables
are checked into the repository. Review actual platform builds before distribution.

## Rust

[Cargo.lock](Cargo.lock) records crates.io sources, versions and checksums.
Cargo links runtime code into the executable. Build scripts, proc macros
and their helpers run on the build host. Use Apache-2.0 where offered,
MIT otherwise, plus Unicode-3.0 for unicode-ident. Preserve required
copyright, license and NOTICE text, including Unicode notices, in releases.
Keep notices for modified Apache-licensed files and identify changes.

| Purpose | Locked crates |
| --- | --- |
| Typed JSON project, probe results and command output | serde 1.0.230, serde_core 1.0.230, serde_derive 1.0.230, serde_json 1.0.157, itoa 1.0.19, memchr 2.8.4, zmij 1.0.23 |
| SHA-256 original fingerprints | sha2 0.10.9, digest 0.10.7, crypto-common 0.1.7, block-buffer 0.10.4, generic-array 0.14.7, typenum 1.20.1, cpufeatures 0.2.17, cfg-if 1.0.5, version_check 0.9.5 |
| Directory-relative file access, descriptor limits and explicit child descriptors | nix 0.32.0 (fs, resource), command-fds 0.3.4, libc 0.2.192, bitflags 2.13.2, cfg_aliases 0.2.2, thiserror 2.0.21, thiserror-impl 2.0.21 |
| Derive macro infrastructure | proc-macro2 1.0.107, quote 1.0.47, syn 3.0.10, unicode-ident 1.0.27 |

Manual build review includes generic-array, libc, nix, proc-macro2, quote,
serde, serde_core, serde_json, thiserror and zmij build scripts and the
serde_derive and thiserror-impl macros. The native boundary uses Unix file
descriptors. No Cargo crate links FFmpeg.

## Media

[Build script](scripts/build-media) pins the [FFmpeg 8.1.4 release](https://ffmpeg.org/releases/ffmpeg-8.1.4.tar.xz)
by SHA-256. Its source signature was verified against the FFmpeg release key
`FCF9 86EA 15E6 E293 A564 4F10 B432 2F04 D676 58D8`. The approved target
is LGPL-2.1-or-later, shared libraries and separate ffmpeg/ffprobe processes.
GPL, nonfree, version 3, networking and automatic external library detection
are disabled. The only protocols are fd and pipe. Replace a compatible library
in the local bundle's lib directory or select a rebuilt bundle using
`CLIVE_BUNDLE`. Reverse engineering for debugging such changes is permitted.

The build enables available decoders and parsers within these constraints.
It checks FFmpeg's generated license before compiling. Demuxers are limited
to selected local formats. Encoders, muxers, filters and protocols remain
explicitly selected. Review the generated component lists on FFmpeg upgrades.

Source scans enable FFmpeg's native `select` and `settb` filters for
sampling by presentation timestamp under the same shared-library license.

Range assembly uses the native IVF muxer and demuxer in the same pinned
shared libraries to pipe compressed VP9 packets on the project frame clock.

Audio production uses FFmpeg's native FLAC reader, parser and decoder,
24-bit PCM encoder, WAV/RF64 muxer and audio filters, including
`amultiply` for per-microphone gain envelopes. MP4 and M4A exports use
its native AAC encoder and MP4 muxer. The synthetic benchmark also uses
the native FLAC encoder and muxer. These features use the same pinned source
and shared-library license. Include AAC encoding in the platform patent review.

Development builds use platform development packages. The local Linux build
used [libvpx](https://chromium.googlesource.com/webm/libvpx/) 1.17.0 for VP9,
[Opus](https://opus-codec.org/) 1.6.1 for audio (both BSD-3-Clause, retain
notices and disclaimers, no endorsement) and [zlib](https://zlib.net/) API
1.4 for PNG (Zlib, preserve the notice and mark modified source).
For CPU AV1 decoding, FFmpeg links the platform's shared
[dav1d](https://code.videolan.org/videolan/dav1d) library (1.5.5 in the local
Linux build, BSD-2-Clause). Preserve its copyright, conditions and disclaimer
in binary distribution materials and in redistributed source.

dav1d also includes the [Alliance for Open Media Patent License 1.0](https://code.videolan.org/videolan/dav1d/-/raw/1.5.5/doc/PATENTS).
When relying on that grant, make Necessary Claims available under its terms
and reproduce the license with the implementation. Section 1.2.1 specifies
the source root for source distributions and accompanying written materials
such as legal notices for binaries. Review these terms before distribution.

The input regression test contains an original 24-byte AV1 keyframe.
It was encoded once from a 64 × 64 YUV420p frame filled with 128 using
[libaom](https://aomedia.googlesource.com/aom/) 3.15.3 at CRF 0. Its source
license is BSD-2-Clause, with a separate Alliance for Open Media Patent
License 1.0. Clive does not link or distribute libaom.

NASM 3.02 is a build-only assembler (BSD-2-Clause). CI package versions
can differ. Before shipping, verify actual linkage, source provenance,
patents and codec terms across the enabled decoders and encoders. Include
matching sources, licenses, patches, instructions, checksums, required
notices and replacement tests for each platform. Generate release notices
from the actual binaries after licensing review.

## Optional speech analysis

The operator supplies [CPython 3.12](https://www.python.org/downloads/)
(PSF License), [sherpa-onnx and sherpa-onnx-core 2.0.4](https://pypi.org/project/sherpa-onnx/2.0.4/)
(Apache-2.0, native CPU inference with ONNX Runtime, MIT) and
[NumPy 2.2.6](https://pypi.org/project/numpy/2.2.6/) (BSD-3-Clause, PCM
processing). Clive invokes the interpreter as a separate process. Before
any redistribution, review platform wheels and bundled native libraries,
retain copyright and license texts, and include applicable NOTICE files.

[NVIDIA Parakeet TDT 0.6B v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3)
provides multilingual speech recognition. The sherpa-onnx project converted
and quantized the weights for its
[int8 ONNX archive](https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2).
The weights are [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
Retain attribution, source and license links and identify modifications.
The tested archive SHA-256 is
`a2bc508667e1016024d4a335627c1f3d866a0b9e70a2279fed299b18e756e3d1`.
Clive neither ships nor fetches these components.

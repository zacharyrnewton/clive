# Assemble an episode

Add a `storyline` to play any part of a cut more than once or in a new order.
This example takes a cold open from the middle of the [multicamera edit](multicamera.md),
adds a title and plays the whole cut with a cutaway. Put an opaque
`card.png` and at least six seconds of `theme.wav` in the media directory.
The music starts under the title and drops 14 dB as the dialogue returns.

```sh
clive-studio media work show show.clive |
  jq '.frames as $end | .edit |
      .sources.card = {file:"card.png",still:true} |
      .sources.theme = {file:"theme.wav"} |
      .storyline = [
        {id:"quote",range:[140,230]},
        {id:"title",source:"card",range:[0,60],sounds:[
          {source:"theme",at_sample:0,samples:[0,288000],gain_db:-8,
           fade_in_samples:9600,fade_out_samples:48000,
           gain_points:[{at_sample:72000,db:0},{at_sample:96000,db:-14}]}
        ]},
        {id:"conversation",range:[0,$end],
         b_roll:[{source:"b",at_frame:15,frames:[30,75]}]}
      ]' |
  clive-studio media work apply episode.clive 0
clive-studio media work show episode.clive | jq '.layout'
clive-studio media work render episode.clive preview opening.webm 75 240
clive-studio media work render episode.clive wav episode.wav
```

- **Order.** Give each clip a unique, nonempty `id` of your choice. Insert,
  remove or move objects in the list. Later clips close up automatically.
  Copy a clip with a new ID to repeat it. Its connections move with it.
  `show` and `apply` report the resolved output `layout`, including overlap.
  Check `previous_layout` on a revision's dry run. Removing `storyline`
  returns to the underlying cut if it is a valid edit on its own.
- **Ranges.** Use half-open `[first,end]` ranges in output-rate frames for
  picture, or 48 kHz samples for audio-only projects. Without `source`, a
  clip reads the shared program **after** omissions and camera switches,
  with the microphone mix intact. Ranges stay numeric when you revise the
  underlying cut. Check them again after changing omissions.
- **Independent originals.** A clip with `source` reads that file from
  its own zero. Set `gain_db` on the clip to include its audio. Omit it
  for picture alone. To start without a shared program, use `size` and
  `rate` with no shots or time range, or `"audio": {}` and a gain on
  each audio clip. For example, two independent five-second audio clips
  with `"crossfade": 48000` on the second make nine seconds. Leave source
  gains unset when there is no microphone program.
- **Transitions.** `crossfade` on the incoming clip overlaps its start
  with the previous clip's end in the same units as `range`. Picture
  switches at the overlap start. Primary audio fades linearly across it.
  Leave the first clip at zero, keep incoming and outgoing fades disjoint
  and leave each clip some visible duration before the next starts.
  Hard cuts fade down and back up over as much as 5 ms on each side,
  even between adjacent ranges of the same recording. Keep continuous
  speech in one clip when possible. Fractional rates round absolute
  boundaries. Clive trims the last sample or adds one silent
  sample when needed to fit a moved clip without accumulating drift.
- **B-roll.** Each `b_roll` entry replaces picture alone at a clip-local
  `at_frame`. `frames` selects a range in the named file at the output
  rate. List entries in order, without overlap, within the clip's visible
  portion. For a still, use `[0,duration]`.
- **Music and effects.** Each `sounds` entry starts at a clip-local
  `at_sample` in that same visible portion and can run across later clips
  up to the end of the episode. `samples` selects a range in the file.
  Use `gain_db`, optional non-overlapping fades and `gain_points` to duck
  the sound. All positions use 48 kHz samples. Point zero is the start of
  the selected sound. These fades run independently of clip crossfades.

Named clips and connections read originals directly, ignoring shared
offsets, padding and microphone processing. Their audio is downmixed to
mono. Clive applies master gain, limiting and outer fades to the assembled
mix. Preview and render ranges use this final output clock. An assembly
needs at least one audio layer and supports up to 24 hours. Each connected
sound can have up to 512 gain points of its own, separate from the 512
shared across the microphones.

## Large projects and render capacity

Register media once under `sources` and reuse those keys throughout the
edit. Leave `gain_db` off a source to keep it out of the microphone mix.
There is no fixed count of sources, shots, clips or connections. Keep
each edit and the saved project including history within 16 MiB.

Applying an edit checks every registered file and probes the streams used
by the shared program, clips and connections. Rendering only needs originals
for the selected range, including audio processing around its boundaries.
Clive decodes one picture at a time, or two for a split. A cutaway replaces
the underlying picture. WAV and M4A exports skip picture entirely.

Run `clive-studio doctor | jq .audio_input_limit` to see how many audio
inputs Clive will mix at once on this machine. Each connected sound or
independent clip with audio counts once. Each program clip counts all its
enabled microphones. A crossfade between two four-mic program clips under
music peaks at nine inputs. Adjacent clips without overlap share capacity.

Clive budgets two inputs per available logical CPU with a floor of 24
to accommodate existing mixes. The process open-file limit can lower that
budget. Clive reserves 24 descriptors for the workspace, picture and
encoder, plus one per range during assembly. It then budgets three per
audio input for files and pipes. This is
an estimate. Other processes and memory pressure can still affect a render.
You can save and revise a project that exceeds the local budget. A render
over budget stops before encoding and reports the limiting resource,
peak input count and 48 kHz output sample. The peak can fall in the
limiter's preroll or lookahead. Reduce overlap or export a less demanding
range. Raising the open-file limit helps only when it sets the budget.

The render report includes `sources_used` (distinct keys), `peak_picture_inputs`
and `peak_audio_inputs`. With limiting enabled, storyline ranges include up
to one second of earlier audio and 5 ms of lookahead for the master limiter.
These extra samples don't appear in the export.

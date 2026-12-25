# Offline transcription

Clive uses NVIDIA Parakeet TDT 0.6B v3 in 25 European languages on CPU.
For this optional command, prepare a trusted Python 3.12 virtual environment
and the sherpa-onnx int8 model once. Run these commands in a fresh directory
with Python 3.12, curl, shasum and tar installed.

```sh
export CLIVE_SPEECH="$PWD/speech"
python3.12 -m venv "$CLIVE_SPEECH"
"$CLIVE_SPEECH/bin/python" -m pip install sherpa-onnx==2.0.4 numpy==2.2.6
model=sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8
curl -fLSs "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/$model.tar.bz2" -o "$model.tar.bz2"
echo "a2bc508667e1016024d4a335627c1f3d866a0b9e70a2279fed299b18e756e3d1  $model.tar.bz2" | shasum -a 256 -c - &&
  tar -xjf "$model.tar.bz2" && mv "$model" "$CLIVE_SPEECH/model"
```

Keep `CLIVE_SPEECH` set to the absolute virtual environment path in later
sessions. `clive-studio doctor` reports `speech_files` when the interpreter,
three model graphs and token file are present. Clive downloads nothing.

Use `clive-studio media work transcribe left.mp4 0 60000 review.srt`.
SRT times are relative to the excerpt. Clive splits long audio near quiet
points every 12–18 seconds. Review text and timing against the recording,
especially when speech continues across a split.

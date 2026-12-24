import json
import sys

import numpy as np
import sherpa_onnx

if sherpa_onnx.__version__ != "2.0.4":
    sys.exit("use sherpa-onnx 2.0.4 for Parakeet v3")

recognizer = sherpa_onnx.OfflineRecognizer.from_transducer(
    encoder="encoder.int8.onnx",
    decoder="decoder.int8.onnx",
    joiner="joiner.int8.onnx",
    tokens="tokens.txt",
    model_type="nemo_transducer",
    provider="cpu",
    num_threads=6,
)

rate = 16000
window = 18 * rate
offset = 0
pending = b""
while True:
    data = pending + sys.stdin.buffer.read(window * 4 - len(pending))
    if not data:
        break
    samples = np.frombuffer(data, dtype="<f4")
    pending = b""
    if len(samples) == window:
        block = rate // 10
        tail = samples[12 * rate:].reshape(-1, block)
        quietest = np.argmin(np.mean(tail ** 2, axis=1))
        cut = 12 * rate + quietest * block + block // 2
        pending = data[cut * 4:]
        samples = samples[:cut]

    peak = np.max(np.abs(samples))
    if peak > 0 and len(samples) >= rate // 10:
        stream = recognizer.create_stream()
        stream.accept_waveform(rate, samples / peak)
        recognizer.decode_stream(stream)
        result = stream.result
        limit = (offset + len(samples)) // 16
        for token, time, duration in zip(
            result.tokens, result.timestamps, result.durations, strict=True
        ):
            start = offset // 16 + round(time * 1000)
            end = min(limit, start + max(1, round(duration * 1000)))
            if start < end:
                print(json.dumps([start, end, token]))
    offset += len(samples)

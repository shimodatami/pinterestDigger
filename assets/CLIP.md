# Local visual features

- `clip-v1.onnx` is `onnx/vision_model_quantized.onnx` from [Xenova/clip-vit-base-patch32](https://huggingface.co/Xenova/clip-vit-base-patch32/tree/6b7c523703ae26e39be4b03774966f8571c7f523), based on OpenAI CLIP ViT-B/32. SHA-256 `583fd1110a514667812fee7d684952aaf82a99b959760c8d7dca7e0ab9839299`. See `LICENSE-CLIP.txt`.
- To rebuild `subjects.json`, put `onnx/text_model_quantized.onnx` and `tokenizer.json` from that revision in a separate directory as `pd-text.onnx` and `pd-tokenizer.json`. With Python, numpy, tokenizers and onnxruntime installed, run `python tools/subjects.py DIRECTORY` at the project root. Only the normalized text vectors and labels ship in the binary. These are fixed comparison phrases, not free-form captions.
- `native/onnxruntime_c_api.h` is from [ONNX Runtime 1.17.1](https://github.com/microsoft/onnxruntime/tree/v1.17.1/include/onnxruntime/core/session). See `native/LICENSE-onnxruntime.txt`. The runtime itself is not redistributed. Never load a DLL from the working directory.
- The `clip1` cache format depends on both the model and preprocessing. Bump the cache suffix and the feedback schema when changing either.

// Use only the Windows system runtime. No app-directory DLL search or GPU provider.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include "onnxruntime_c_api.h"

namespace {
struct Encoder {
    HMODULE module = nullptr;
    const OrtApi* api = nullptr;
    OrtEnv* env = nullptr;
    OrtSession* session = nullptr;
    OrtMemoryInfo* memory = nullptr;

    bool ok(OrtStatus* status) const {
        if (!status) return true;
        api->ReleaseStatus(status);
        return false;
    }
    Encoder(const void* bytes, size_t size) {
        module = LoadLibraryExW(L"onnxruntime.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
        if (!module) return;
        auto entry = reinterpret_cast<decltype(&OrtGetApiBase)>(GetProcAddress(module, "OrtGetApiBase"));
        if (!entry) return;
        api = entry()->GetApi(ORT_API_VERSION);
        if (!api || !ok(api->CreateEnv(ORT_LOGGING_LEVEL_ERROR, "viewer", &env))) return;
        OrtSessionOptions* options = nullptr;
        if (!ok(api->CreateSessionOptions(&options))) return;
        if (ok(api->SetIntraOpNumThreads(options, 2)) &&
            ok(api->AddSessionConfigEntry(options, "session.intra_op.allow_spinning", "0")) &&
            ok(api->CreateCpuMemoryInfo(OrtArenaAllocator, OrtMemTypeDefault, &memory))) {
            ok(api->CreateSessionFromArray(env, bytes, size, options, &session));
        }
        api->ReleaseSessionOptions(options);
    }
    ~Encoder() {
        if (session) api->ReleaseSession(session);
        if (memory) api->ReleaseMemoryInfo(memory);
        if (env) api->ReleaseEnv(env);
        if (module) FreeLibrary(module);
    }
};
}

// Model bytes have static lifetime. OrtSession supports concurrent Run calls.
extern "C" int pd_encode(const void* bytes, size_t size, float* pixels, float* result) {
    static Encoder encoder(bytes, size);
    if (!encoder.session) return -1;
    const auto* api = encoder.api;
    const int64_t input_shape[] = {1, 3, 224, 224};
    const int64_t output_shape[] = {1, 512};
    OrtValue *input = nullptr, *output = nullptr;
    const char *in = "pixel_values", *out = "image_embeds";
    bool success = encoder.ok(api->CreateTensorWithDataAsOrtValue(encoder.memory, pixels,
        3 * 224 * 224 * sizeof(float), input_shape, 4, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &input)) &&
        encoder.ok(api->CreateTensorWithDataAsOrtValue(encoder.memory, result,
        512 * sizeof(float), output_shape, 2, ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &output)) &&
        encoder.ok(api->Run(encoder.session, nullptr, &in, &input, 1, &out, 1, &output));
    if (input) api->ReleaseValue(input);
    if (output) api->ReleaseValue(output);
    return success ? 1 : 0;
}

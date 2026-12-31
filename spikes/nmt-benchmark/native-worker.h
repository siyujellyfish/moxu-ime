// Research MXN1 child adapter. Only a trusted, verified local config is
// accepted from the supervisor at launch. No paths or options in the wire.
#pragma once
#include <array>
#include <cstdio>
#include <cstdint>
#include <cstring>
#include <fcntl.h>
#include <io.h>
#include <memory>
#include <string>
#include <vector>
#include <windows.h>

namespace moxu {
constexpr size_t header_size = 44;
constexpr size_t max_input = 512;
constexpr size_t max_output = 2048;

static uint32_t get_u32(const unsigned char* p) {
    return uint32_t(p[0]) | (uint32_t(p[1]) << 8) |
           (uint32_t(p[2]) << 16) | (uint32_t(p[3]) << 24);
}
static void put_u32(unsigned char* p, uint32_t n) {
    for (unsigned i = 0; i < 4; ++i) p[i] = static_cast<unsigned char>(n >> (8 * i));
}
static bool nonzero(const unsigned char* p) {
    for (size_t i = 0; i < 8; ++i) if (p[i] != 0) return true;
    return false;
}
static uint64_t get_u64(const unsigned char* p) {
    uint64_t result = 0;
    for (unsigned i = 0; i < 8; ++i) result |= uint64_t(p[i]) << (8 * i);
    return result;
}
// Windows strict UTF-8 decoder rejects overlong, invalid and surrogate bytes.
// Reject C0/C1 control codepoints and Unicode whitespace-only inputs, matching
// the Rust protocol's accepted string domain.
static bool valid_text(const std::string& s, size_t limit) {
    if (s.empty() || s.size() > limit) return false;
    std::vector<wchar_t> wide(s.size());
    int n = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, s.data(),
                                static_cast<int>(s.size()), wide.data(),
                                static_cast<int>(wide.size()));
    if (n <= 0) return false;
    bool visible = false;
    for (int i = 0; i < n; ++i) {
        unsigned c = static_cast<unsigned>(wide[i]);
        if (c <= 0x1f || (c >= 0x7f && c <= 0x9f)) return false;
        if (c != 0x20 && c != 0xa0 && c != 0x1680 &&
            !(c >= 0x2000 && c <= 0x200a) && c != 0x2028 &&
            c != 0x2029 && c != 0x202f && c != 0x205f && c != 0x3000)
            visible = true;
    }
    return visible;
}

// Reserve an independent duplicate of stdout for binary replies. Redirect
// ordinary CRT stdout to the already inherited stderr sink. Do not open a
// device by name inside an AppContainer. The parent owns the NUL handle.
// The DLL uses a separate CRT; quiet flags and strict frame validation remain.
struct FileClose {
    void operator()(FILE* f) const { if (f) std::fclose(f); }
};

static int serve(const char* config, unsigned char direction) {
    if (_setmode(_fileno(stdin), _O_BINARY) == -1) return 20;
    if (_setmode(_fileno(stdout), _O_BINARY) == -1) return 21;
    int fd = _dup(_fileno(stdout));
    if (fd < 0) return 22;
    FILE* raw = _fdopen(fd, "wb");
    if (!raw) { _close(fd); return 23; }
    std::unique_ptr<FILE, FileClose> reply(raw);
    if (_dup2(_fileno(stderr), _fileno(stdout)) != 0) return 24;
    HANDLE sink = GetStdHandle(STD_ERROR_HANDLE);
    if (!sink || sink == INVALID_HANDLE_VALUE ||
        !SetStdHandle(STD_OUTPUT_HANDLE, sink)) return 25;
    // The parent keeps authority. This child never accepts user paths or
    // launches another process; load only after a valid request arrives.
    std::unique_ptr<void, decltype(&translator_free)> model(nullptr, translator_free);
    uint64_t last_id = 0;
    std::array<unsigned char, 24> context{};
    for (;;) {
        std::array<unsigned char, 4> prefix{};
        size_t got = std::fread(prefix.data(), 1, prefix.size(), stdin);
        if (got == 0 && std::feof(stdin)) return 0;
        if (got != prefix.size()) return 11;
        uint32_t length = get_u32(prefix.data());
        if (length <= header_size || length > header_size + max_input) return 11;
        std::vector<unsigned char> body(length);
        if (std::fread(body.data(), 1, body.size(), stdin) != body.size()) return 11;
        auto* p = body.data();
        if (std::memcmp(p, "MXN1", 4) != 0 || p[4] != 1 ||
            p[5] != direction || p[6] != 0 || p[7] != 0 ||
            !nonzero(p+8) || !nonzero(p+16) || !nonzero(p+24) || !nonzero(p+32) ||
            get_u32(p+40) != length-header_size) return 11;
        uint64_t id = get_u64(p+8);
        if (id <= last_id) return 11;
        if (last_id == 0) std::memcpy(context.data(), p+16, context.size());
        else if (std::memcmp(context.data(), p+16, context.size()) != 0) return 11;
        std::string input(reinterpret_cast<char*>(p+header_size), length-header_size);
        if (!valid_text(input, max_input)) return 11;
        last_id = id;
        std::string output;
        unsigned char status = 3; // failure: no text
        try {
            if (!model) model.reset(translator_initialize(&config, 1));
            if (model) {
                const char* text = input.c_str();
                std::unique_ptr<char*, decltype(&translator_free_translations)> result(
                    translator_translate_multiple(model.get(), &text, 1, false),
                    translator_free_translations);
                if (result && result.get()[0]) {
                    size_t n = strnlen_s(result.get()[0], max_output+1);
                    if (n > 0 && n <= max_output) {
                        output.assign(result.get()[0], n);
                        if (valid_text(output, max_output)) status = 1;
                    }
                }
            }
        } catch (...) { status = 3; }
        if (status != 1) output.clear();
        body.resize(header_size);
        body[4] = 2;
        body[6] = status;
        put_u32(body.data()+40, static_cast<uint32_t>(output.size()));
        put_u32(prefix.data(), static_cast<uint32_t>(body.size()+output.size()));
        if (std::fwrite(prefix.data(), 1, prefix.size(), reply.get()) != prefix.size() ||
            std::fwrite(body.data(), 1, body.size(), reply.get()) != body.size() ||
            std::fwrite(output.data(), 1, output.size(), reply.get()) != output.size() ||
            std::fflush(reply.get()) != 0) return 12;
        if (status != 1) return 13;
    }
}
} // namespace moxu

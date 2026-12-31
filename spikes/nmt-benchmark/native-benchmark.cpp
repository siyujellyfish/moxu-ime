// MoXu research only. Local pinned assets and invented fixture text.
#include "bergamot.h"
#include <algorithm>
#include <chrono>
#include <windows.h>
#include <psapi.h>
#include <combaseapi.h>
#include <fstream>
#include <iostream>
#include <memory>
#include <stdexcept>
#include <string>
#include <vector>
#include "native-worker.h"

using Clock = std::chrono::steady_clock;
static long long us(Clock::time_point start) {
    return std::chrono::duration_cast<std::chrono::microseconds>(Clock::now() - start).count();
}
// Measure phase boundaries without including diagnostic IO in translation timing.
static void memory(const char* phase) {
    PROCESS_MEMORY_COUNTERS_EX counters{};
    counters.cb = sizeof(counters);
    if (!K32GetProcessMemoryInfo(GetCurrentProcess(),
            reinterpret_cast<PROCESS_MEMORY_COUNTERS*>(&counters), sizeof(counters))) {
        throw std::runtime_error("process memory query failed");
    }
    std::cout << "MEMORY_PHASE " << phase
              << " ws_bytes=" << counters.WorkingSetSize
              << " peak_ws_bytes=" << counters.PeakWorkingSetSize
              << " private_bytes=" << counters.PrivateUsage
              << " peak_commit_bytes=" << counters.PeakPagefileUsage << std::endl;
}
int main(int argc, char** argv) {
    if (argc != 4) return 2;
    try {
        const std::string direction = argv[3];
        if (direction != "zh-Hant-en" && direction != "en-zh-Hant") return 2;
        if (std::string(argv[2]) == "--mxn1-worker") {
            return moxu::serve(argv[1], direction == "zh-Hant-en" ? 1 : 2);
        }
        std::ifstream corpus(argv[2], std::ios::binary);
        std::vector<std::string> inputs;
        std::string line;
        while (std::getline(corpus, line)) {
            if (!line.empty() && line.back() == '\r') line.pop_back();
            auto tab = line.find('\t');
            if (tab == std::string::npos || tab == 0 || tab == line.size()-1) return 3;
            inputs.push_back(direction == "zh-Hant-en" ? line.substr(0, tab) : line.substr(tab+1));
        }
        if (inputs.size() != 20 && inputs.size() != 50) return 3;
        const int warmRounds = 100 / static_cast<int>(inputs.size());
        const char* config = argv[1];
        memory("before_model");
        auto start = Clock::now();
        std::unique_ptr<void, decltype(&translator_free)> model(translator_initialize(&config, 1), translator_free);
        if (!model) return 4;
        std::cout << "SETUP_US " << us(start) << std::endl;
        memory("after_initialize");
        std::vector<long long> times;
        for (int repeat = 0; repeat <= warmRounds; ++repeat) {
            for (size_t i = 0; i < inputs.size(); ++i) {
                const char* input = inputs[i].c_str();
                start = Clock::now();
                std::unique_ptr<char*, decltype(&translator_free_translations)> result(
                    translator_translate_multiple(model.get(), &input, 1, false), translator_free_translations);
                auto elapsed = us(start);
                if (!result || !result.get()[0] || !result.get()[0][0]) return 5;
                std::string output(result.get()[0]);
                if (output.find_first_of("\r\n\t") != std::string::npos) return 5;
                if (repeat == 0) std::cout << "OUTPUT\t" << i << '\t' << elapsed << '\t' << output << std::endl;
                else times.push_back(elapsed);
                result.reset();
                if (repeat == 0 && i == 0) memory("after_first");
            }
        }
        if (times.size() != 100) return 7;
        std::sort(times.begin(), times.end());
        std::cout << "WARM_COUNT " << times.size() << " P50_US " << times[49]
                  << " P95_US " << times[94] << " P99_US " << times[98] << std::endl;
        memory("after_warm");
        model.reset();
        memory("after_unload");
        return 0;
    } catch (...) { std::cerr << "native fixture exception\n"; return 6; }
}

// Import-free numeric RPC example. See README.md for build and submission steps.
// count_primes(limit) returns the number of primes strictly below limit.
// Returns -1 when limit is negative or greater than 1,000,000,000.

#include <stdint.h>

namespace {

constexpr uint32_t kMaxLimit = 1'000'000'000;

// Bit i represents the odd number 2i + 1. The maximum sieve uses about 60 MiB.
uint8_t composite[kMaxLimit / 16 + 1];

bool is_composite(uint32_t odd) {
    return (composite[odd / 16] >> (odd / 2 % 8)) & 1;
}

void mark_composite(uint32_t odd) {
    composite[odd / 16] |= 1 << (odd / 2 % 8);
}

}  // namespace

extern "C" __attribute__((export_name("count_primes")))
int32_t count_primes(int32_t input) {
    if (input < 0 || static_cast<uint32_t>(input) > kMaxLimit) return -1;
    const uint32_t limit = static_cast<uint32_t>(input);
    if (limit <= 2) return 0;

    // Also support repeated calls on the same instance. Build with -fno-builtin
    // so the compiler does not replace this loop with a libc memset call.
    for (uint32_t i = 0; i <= limit / 16; ++i) composite[i] = 0;

    for (uint32_t p = 3; p * p < limit; p += 2) {
        if (is_composite(p)) continue;
        for (uint32_t multiple = p * p; multiple < limit; multiple += 2 * p) {
            mark_composite(multiple);
        }
    }

    uint32_t primes = 1;  // Include 2.
    for (uint32_t n = 3; n < limit; n += 2) {
        if (!is_composite(n)) ++primes;
    }
    return static_cast<int32_t>(primes);
}

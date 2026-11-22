#include <stdint.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>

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

int32_t count_primes(int32_t input) {
    if (input < 0 || static_cast<uint32_t>(input) > kMaxLimit) return -1;
    const uint32_t limit = static_cast<uint32_t>(input);
    if (limit <= 2) return 0;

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

int main(int argc, char **argv) {
    if (argc != 2) {
        fprintf(stderr, "usage: primes LIMIT\n");
        return 1;
    }
    char *end = nullptr;
    errno = 0;
    const long limit = strtol(argv[1], &end, 10);
    if (errno || end == argv[1] || *end || limit < 0
        || limit > kMaxLimit) {
        fprintf(stderr, "LIMIT must be between 0 and 1000000000\n");
        return 1;
    }
    printf("%d\n", count_primes(static_cast<int32_t>(limit)));
    return 0;
}

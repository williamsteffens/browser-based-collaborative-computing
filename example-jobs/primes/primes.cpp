
// $WASI_SDK/bin/clang++ --target=wasm32 -O3 -nostdlib -fno-exceptions -fno-rtti -Wl,--no-entry -o samples/bytecode/primes.wasm samples/bytecode/primes.cpp




// Counts the primes below a limit with a sieve of Eratosthenes.
//
// Payload: the limit as ASCII digits, e.g. "1000000". Trailing whitespace is ignored.
// Output: one line of JSON, e.g. {"limit":1000000,"primes":78498,"largest":999983,"twin_pairs":8169}
// Status: 0 ok, 1 payload is not a number, 2 limit above 1000000000.
//
// Input and output are text, so curl and base64 are enough to run and inspect it.

#include "../bbcc.h"

namespace {

constexpr uint32_t kMaxLimit = 1'000'000'000;

// Bit i is set when the odd number 2i + 1 is composite. Every job runs in a
// fresh instance, so this starts zeroed.
uint8_t composite[kMaxLimit / 16 + 1];

bool is_composite(uint32_t odd) { return composite[odd / 16] >> (odd / 2 % 8) & 1; }
void mark_composite(uint32_t odd) { composite[odd / 16] |= 1 << (odd / 2 % 8); }

char text[128];
uint32_t text_length = 0;

void append(const char *s) {
    while (*s) text[text_length++] = *s++;
}

void append(uint32_t value) {
    char digits[10];
    int count = 0;
    do {
        digits[count++] = '0' + value % 10;
        value /= 10;
    } while (value);
    while (count) text[text_length++] = digits[--count];
}

}  // namespace

BBCC_EXPORT("run") int run() {
    char input[32];
    uint32_t length = bbcc_input_len();
    if (length == 0 || length > sizeof input) return 1;
    bbcc_input_read(input, length);
    while (length > 0 && input[length - 1] <= ' ') --length;
    if (length == 0) return 1;

    uint64_t parsed = 0;
    for (uint32_t i = 0; i < length; ++i) {
        if (input[i] < '0' || input[i] > '9') return 1;
        parsed = parsed * 10 + (input[i] - '0');
        if (parsed > kMaxLimit) return 2;
    }
    uint32_t limit = static_cast<uint32_t>(parsed);

    for (uint32_t p = 3; p * p < limit; p += 2) {
        if (is_composite(p)) continue;
        for (uint32_t multiple = p * p; multiple < limit; multiple += 2 * p) {
            mark_composite(multiple);
        }
    }

    uint32_t primes = limit > 2 ? 1 : 0;
    uint32_t largest = limit > 2 ? 2 : 0;
    uint32_t twin_pairs = 0;
    for (uint32_t n = 3; n < limit; n += 2) {
        if (is_composite(n)) continue;
        if (n - largest == 2) ++twin_pairs;
        ++primes;
        largest = n;
    }

    append("{\"limit\":");
    append(limit);
    append(",\"primes\":");
    append(primes);
    append(",\"largest\":");
    append(largest);
    append(",\"twin_pairs\":");
    append(twin_pairs);
    append("}\n");
    bbcc_output_write(text, text_length);
    return 0;
}

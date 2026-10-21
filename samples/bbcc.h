
#pragma once

#include <stdint.h>

#define BBCC_IMPORT(name) __attribute__((import_module("bbcc"), import_name(name)))
#define BBCC_EXPORT(name) __attribute__((export_name(name)))

#ifdef __cplusplus
extern "C" {
#endif

BBCC_IMPORT("input_len") uint32_t bbcc_input_len(void);
BBCC_IMPORT("input_read") uint32_t bbcc_input_read(void *dst, uint32_t len);
BBCC_IMPORT("output_write") void bbcc_output_write(const void *src, uint32_t len);

#ifdef __cplusplus
}
#endif

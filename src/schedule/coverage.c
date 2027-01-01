/* Linked into programs that `atto test --fuzz` runs. The runner names shared
 * memory in ATTO_FUZZ_COVERAGE (OFFSET:NAME). It keeps hit counts of edges there,
 * then the place and the operands of the last comparisons, also if the program aborts. */
#include <fcntl.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>

enum { EDGES = 1 << 16, COMPARES = 1 << 12 };
struct map {
    uint8_t edges[EDGES];
    uint64_t compared;
    uint64_t operands[COMPARES][3];
};
static struct map *map;
static uint32_t guards;

#ifdef ATTO_OBJECT_GUARDS
/* orescranelift writes no code that runs at the start, as clang does for its objects. */
void __sanitizer_cov_trace_pc_guard_init(uint32_t *start, uint32_t *stop);
extern uint32_t atto_fuzz_guards_v1[];
extern const uint64_t atto_fuzz_guard_count_v1;
__attribute__((constructor)) static void start(void) {
    __sanitizer_cov_trace_pc_guard_init(atto_fuzz_guards_v1, atto_fuzz_guards_v1 + atto_fuzz_guard_count_v1);
}
#endif

void __sanitizer_cov_trace_pc_guard_init(uint32_t *start, uint32_t *stop) {
    if (start == stop || *start) return;
    for (uint32_t *at = start; at < stop; ++at) *at = guards++ % (EDGES - 1) + 1;
    const char *place = getenv("ATTO_FUZZ_COVERAGE");
    if (map || !place) return;
    char *path;
    const size_t offset = strtoul(place, &path, 10);
    if (*path != ':') return;
    const int fd = shm_open(path + 1, O_RDWR, 0);
    if (fd < 0) return;
    char *at = mmap(NULL, offset + sizeof *map, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (at != MAP_FAILED) map = (struct map *)(at + offset);
    close(fd);
}
void __sanitizer_cov_trace_pc_guard(uint32_t *guard) {
    if (map && map->edges[*guard] != 255) ++map->edges[*guard];
}
static void record(uint64_t place, uint64_t a, uint64_t b) {
    if (!map || a == b) return;
    uint64_t *slot = map->operands[map->compared++ % COMPARES];
    slot[0] = place;
    slot[1] = a;
    slot[2] = b;
}
/* Counted from this file's own code: the system loads each copy of a program at
 * another address, and a seed has to mean one search. */
#define compare(a, b) record((uint64_t)((uintptr_t)__builtin_return_address(0) - (uintptr_t)&record), a, b)
void __sanitizer_cov_trace_cmp1(uint8_t a, uint8_t b) { compare(a, b); }
void __sanitizer_cov_trace_cmp2(uint16_t a, uint16_t b) { compare(a, b); }
void __sanitizer_cov_trace_cmp4(uint32_t a, uint32_t b) { compare((uint64_t)(int32_t)a, (uint64_t)(int32_t)b); }
void __sanitizer_cov_trace_cmp8(uint64_t a, uint64_t b) { compare(a, b); }
void __sanitizer_cov_trace_const_cmp1(uint8_t a, uint8_t b) { compare(b, a); }
void __sanitizer_cov_trace_const_cmp2(uint16_t a, uint16_t b) { compare(b, a); }
void __sanitizer_cov_trace_const_cmp4(uint32_t a, uint32_t b) { compare((uint64_t)(int32_t)b, (uint64_t)(int32_t)a); }
void __sanitizer_cov_trace_const_cmp8(uint64_t a, uint64_t b) { compare(b, a); }
void __sanitizer_cov_trace_switch(uint64_t value, uint64_t *cases) {
    for (uint64_t i = 0; i < cases[0] && i < 64; ++i) compare(value, cases[2 + i]);
}

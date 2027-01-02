// A synchronous nominal callback exports a checked entry and no actor root.
#include <stdint.h>

extern int32_t oreslang_nominal_entry_v1(int64_t *result);

int main(void) {
    int64_t result = 0;
    return oreslang_nominal_entry_v1(&result) != 0 || result != 0;
}

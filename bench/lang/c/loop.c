// 100 million passes of integer arithmetic, as `bench/lang/rift/loop.rift`.

#include <stdint.h>
#include <stdio.h>

int main(void) {
  int64_t total = 0;
  int64_t i = 0;
  while (i < 100000000) {
    total = (total + i * 7) % 1000000007;
    i += 1;
  }
  printf("%lld\n", (long long)total);
  return 0;
}

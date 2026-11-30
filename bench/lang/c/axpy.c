// 1,000,000-element y = y + a * x repeated 50 times, as `bench/lang/rift/axpy.rift`.

#include <stdio.h>
#include <stdlib.h>

int main(void) {
  const int n = 1000000;
  double *x = (double *)malloc((size_t)n * sizeof(double));
  double *y = (double *)malloc((size_t)n * sizeof(double));
  if (!x || !y) return 1;

  for (int i = 0; i < n; i++) {
    x[i] = (i + 1 == n) ? 2.0 : 1.0 + (double)i / (double)(n - 1);
    y[i] = (i + 1 == n) ? 1.0 : (double)i / (double)(n - 1);
  }

  for (int r = 0; r < 50; r++) {
    for (int i = 0; i < n; i++) {
      y[i] = y[i] + x[i] * 0.25;
    }
  }

  double sum = 0.0;
  for (int i = 0; i < n; i++) {
    sum += y[i];
  }
  printf("%.6f\n", sum);
  free(x);
  free(y);
  return 0;
}

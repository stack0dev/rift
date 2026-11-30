// 200x200 matrix multiply 10 times with three plain loops, as `bench/lang/rift/matmul.rift`.

#include <stdio.h>
#include <stdlib.h>

int main(void) {
  const int n = 200;
  const int total = n * n;
  double *a = (double *)malloc((size_t)total * sizeof(double));
  double *b = (double *)malloc((size_t)total * sizeof(double));
  double *c = (double *)malloc((size_t)total * sizeof(double));
  if (!a || !b || !c) return 1;

  for (int i = 0; i < total; i++) {
    a[i] = (i + 1 == total) ? 1.0 : (double)i / (double)(total - 1);
    b[i] = (i + 1 == total) ? 0.0 : 1.0 - (double)i / (double)(total - 1);
  }

  double checksum = 0.0;
  for (int r = 0; r < 10; r++) {
    for (int i = 0; i < n; i++) {
      for (int j = 0; j < n; j++) {
        double s = 0.0;
        for (int k = 0; k < n; k++) {
          s += a[i * n + k] * b[k * n + j];
        }
        c[i * n + j] = s;
      }
    }
    double sum = 0.0;
    for (int i = 0; i < total; i++) {
      sum += c[i];
    }
    checksum += sum;
  }

  printf("%.6f\n", checksum);
  free(a);
  free(b);
  free(c);
  return 0;
}

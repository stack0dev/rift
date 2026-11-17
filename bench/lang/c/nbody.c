// 200,000 steps of a five-body simulation, then the total energy, as
// `bench/lang/rift/nbody.rift`. The floating-point operations are in the same order.

#include <math.h>
#include <stdio.h>

typedef struct {
  double x, y, z, vx, vy, vz, mass;
} Body;

int main(void) {
  double pi = 3.141592653589793;
  double solar = 4.0 * pi * pi;
  double days = 365.24;
  Body bodies[5] = {
      {0.0, 0.0, 0.0, 0.0, 0.0, 0.0, solar},
      {4.84143144246472090, -1.16032004402742839, -0.103622044471123109,
       0.00166007664274403694 * days, 0.00769901118419740425 * days,
       -0.0000690460016972063023 * days, 0.000954791938424326609 * solar},
      {8.34336671824457987, 4.12479856412430479, -0.403523417114321381,
       -0.00276742510726862411 * days, 0.00499852801234917238 * days,
       0.0000230417297573763929 * days, 0.000285885980666130812 * solar},
      {12.8943695621391310, -15.1111514016986312, -0.223307578892655734,
       0.00296460137564761618 * days, 0.00237847173959480950 * days,
       -0.0000296589568540237556 * days, 0.0000436624404335156298 * solar},
      {15.3796971148509165, -25.9193146099879641, 0.179258772950371181,
       0.00268067772490389322 * days, 0.00162824170038242295 * days,
       -0.0000951592254519715870 * days, 0.0000515138902046611451 * solar},
  };
  for (int step = 0; step < 200000; step += 1) {
    for (int i = 0; i < 5; i += 1) {
      for (int j = i + 1; j < 5; j += 1) {
        Body a = bodies[i];
        Body b = bodies[j];
        double dx = a.x - b.x;
        double dy = a.y - b.y;
        double dz = a.z - b.z;
        double d2 = dx * dx + dy * dy + dz * dz;
        double mag = 0.01 / (d2 * sqrt(d2));
        double bm = b.mass;
        double am = a.mass;
        Body *p = &bodies[i];
        p->vx = p->vx - dx * bm * mag;
        p->vy = p->vy - dy * bm * mag;
        p->vz = p->vz - dz * bm * mag;
        Body *q = &bodies[j];
        q->vx = q->vx + dx * am * mag;
        q->vy = q->vy + dy * am * mag;
        q->vz = q->vz + dz * am * mag;
      }
    }
    for (int i = 0; i < 5; i += 1) {
      Body *r = &bodies[i];
      r->x = r->x + 0.01 * r->vx;
      r->y = r->y + 0.01 * r->vy;
      r->z = r->z + 0.01 * r->vz;
    }
  }
  double e = 0.0;
  for (int i = 0; i < 5; i += 1) {
    Body a = bodies[i];
    e = e + 0.5 * a.mass * (a.vx * a.vx + a.vy * a.vy + a.vz * a.vz);
    for (int j = i + 1; j < 5; j += 1) {
      Body b = bodies[j];
      double dx = a.x - b.x;
      double dy = a.y - b.y;
      double dz = a.z - b.z;
      e = e - a.mass * b.mass / sqrt(dx * dx + dy * dy + dz * dz);
    }
  }
  printf("%.9f\n", e);
  return 0;
}

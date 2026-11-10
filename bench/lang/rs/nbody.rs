//! 200,000 steps of a five-body simulation, then the total energy, as
//! `bench/lang/rift/nbody.rift`. The floating-point operations are in the same order.

#[derive(Clone, Copy)]
struct Body {
    x: f64,
    y: f64,
    z: f64,
    vx: f64,
    vy: f64,
    vz: f64,
    mass: f64,
}

fn main() {
    let pi = 3.141592653589793;
    let solar = 4.0 * pi * pi;
    let days = 365.24;
    let mut bodies = vec![
        Body { x: 0.0, y: 0.0, z: 0.0, vx: 0.0, vy: 0.0, vz: 0.0, mass: solar },
        Body {
            x: 4.84143144246472090,
            y: -1.16032004402742839,
            z: -0.103622044471123109,
            vx: 0.00166007664274403694 * days,
            vy: 0.00769901118419740425 * days,
            vz: -0.0000690460016972063023 * days,
            mass: 0.000954791938424326609 * solar,
        },
        Body {
            x: 8.34336671824457987,
            y: 4.12479856412430479,
            z: -0.403523417114321381,
            vx: -0.00276742510726862411 * days,
            vy: 0.00499852801234917238 * days,
            vz: 0.0000230417297573763929 * days,
            mass: 0.000285885980666130812 * solar,
        },
        Body {
            x: 12.8943695621391310,
            y: -15.1111514016986312,
            z: -0.223307578892655734,
            vx: 0.00296460137564761618 * days,
            vy: 0.00237847173959480950 * days,
            vz: -0.0000296589568540237556 * days,
            mass: 0.0000436624404335156298 * solar,
        },
        Body {
            x: 15.3796971148509165,
            y: -25.9193146099879641,
            z: 0.179258772950371181,
            vx: 0.00268067772490389322 * days,
            vy: 0.00162824170038242295 * days,
            vz: -0.0000951592254519715870 * days,
            mass: 0.0000515138902046611451 * solar,
        },
    ];
    for _ in 0..200_000 {
        for i in 0..5 {
            for j in i + 1..5 {
                let a = bodies[i];
                let b = bodies[j];
                let dx = a.x - b.x;
                let dy = a.y - b.y;
                let dz = a.z - b.z;
                let d2 = dx * dx + dy * dy + dz * dz;
                let mag = 0.01 / (d2 * d2.sqrt());
                let bm = b.mass;
                let am = a.mass;
                let p = &mut bodies[i];
                p.vx = p.vx - dx * bm * mag;
                p.vy = p.vy - dy * bm * mag;
                p.vz = p.vz - dz * bm * mag;
                let q = &mut bodies[j];
                q.vx = q.vx + dx * am * mag;
                q.vy = q.vy + dy * am * mag;
                q.vz = q.vz + dz * am * mag;
            }
        }
        for r in bodies.iter_mut() {
            r.x = r.x + 0.01 * r.vx;
            r.y = r.y + 0.01 * r.vy;
            r.z = r.z + 0.01 * r.vz;
        }
    }
    let mut e = 0.0;
    for i in 0..5 {
        let a = bodies[i];
        e = e + 0.5 * a.mass * (a.vx * a.vx + a.vy * a.vy + a.vz * a.vz);
        for j in i + 1..5 {
            let b = bodies[j];
            let dx = a.x - b.x;
            let dy = a.y - b.y;
            let dz = a.z - b.z;
            e = e - a.mass * b.mass / (dx * dx + dy * dy + dz * dz).sqrt();
        }
    }
    println!("{e:.9}");
}

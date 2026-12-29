// The levels of the picture that far.wgsl makes, one after another in a buffer. The first has 512 by 256 squares.

const HIDDEN_LEVELS = 9u;

fn hidden_size(level: u32) -> vec2u { return vec2u(512u, 256u) >> vec2u(level); }

fn hidden_start(level: u32) -> u32 {
  var sum = 0u;
  for (var i = 0u; i < level; i++) { sum += (512u >> i) * (256u >> i); }
  return sum;
}

// Each vector owns a complete tree. Index zero is a leaf.
type Tree = Vec<(usize, usize)>;

fn make(nodes: &mut Tree, depth: usize) -> usize {
    if depth == 0 {
        return 0;
    }
    let left = make(nodes, depth - 1);
    let right = make(nodes, depth - 1);
    nodes.push((left, right));
    nodes.len()
}

fn check(nodes: &Tree, root: usize) -> usize {
    if root == 0 {
        return 1;
    }
    let (left, right) = nodes[root - 1];
    1 + check(nodes, left) + check(nodes, right)
}

fn main() {
    let mut long = Vec::with_capacity(65535);
    let root = make(&mut long, 16);
    let mut total = 0;
    let mut nodes = Vec::with_capacity(65535);
    for depth in (4..=16).step_by(4) {
        for _ in 0..64 {
            nodes.clear();
            let short = make(&mut nodes, depth);
            total += check(&nodes, short);
        }
    }
    println!("{total} {}", check(&long, root));
}

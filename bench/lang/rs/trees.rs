//! Build and walk binary trees at depth 16, as `bench/lang/rift/trees.rift`. A leaf
//! needs no allocation. A node is one allocation that holds both children.

enum Tree {
    Leaf,
    Node(Box<(Tree, Tree)>),
}

fn make(depth: i64) -> Tree {
    if depth == 0 {
        return Tree::Leaf;
    }
    Tree::Node(Box::new((make(depth - 1), make(depth - 1))))
}

fn check(t: &Tree) -> i64 {
    match t {
        Tree::Leaf => 1,
        Tree::Node(children) => 1 + check(&children.0) + check(&children.1),
    }
}

fn main() {
    let max_depth = 16;
    let long_lived = make(max_depth);
    let mut total: i64 = 0;
    let mut depth = 4;
    while depth <= max_depth {
        for _ in 0..64 {
            total += check(&make(depth));
        }
        depth += 4;
    }
    println!("{} {}", total, check(&long_lived));
}

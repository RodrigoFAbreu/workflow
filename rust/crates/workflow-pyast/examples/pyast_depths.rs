//! Print `<peak rule depth> <AST depth> <path>` for each file named on the
//! command line (or `ERROR <path>`): how far real sources are from the depth
//! limits. Development aid for the divergence entries of docs/PYAST.md.

use workflow_pyast::ast::{Ast, NodeId, F};

fn ast_depth(ast: &Ast, root: NodeId) -> usize {
    let mut best = 0;
    let mut stack = vec![(root, 1usize)];
    while let Some((id, d)) = stack.pop() {
        best = best.max(d);
        for f in &ast.node(id).fields {
            match f {
                F::Node(c) => stack.push((*c, d + 1)),
                F::Simple(_) => best = best.max(d + 1),
                F::Seq(items) => {
                    for x in items {
                        match x {
                            F::Node(c) => stack.push((*c, d + 1)),
                            F::Simple(_) => best = best.max(d + 1),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }
    best
}

fn main() {
    for path in std::env::args().skip(1) {
        let Ok(src) = std::fs::read_to_string(&path) else {
            println!("UNREADABLE {path}");
            continue;
        };
        match workflow_pyast::parse(&src, &path, workflow_pyast::Options::default()) {
            Ok(p) => println!("{} {} {path}", p.peak_rule_depth, ast_depth(&p.ast, p.root)),
            Err(f) => println!("ERROR {path}: {}", f.err),
        }
    }
}

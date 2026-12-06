//! Parse a file and print what `ast.walk` visits (development aid).

fn main() {
    let path = std::env::args().nth(1).expect("path");
    let src = std::fs::read_to_string(&path).expect("read");
    match workflow_pyast::parse(&src, &path, workflow_pyast::Options::default()) {
        Ok(p) => {
            for item in p.ast.walk(p.root) {
                println!("{}", item.kind(&p.ast).name());
            }
        }
        Err(f) => println!("{}: {}", f.err.class_name(), f.err),
    }
}

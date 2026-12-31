use std::path::Path;
use std::{env, fs};

const GROUPS: usize = 4;

fn main() {
    println!("cargo::rerun-if-changed=tests");
    let tests = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("tests");
    let files = fs::read_dir(tests)
        .unwrap()
        .map(|file| file.unwrap().path());
    let mut files: Vec<_> = files
        .filter(|file| file.extension().is_some_and(|kind| kind == "rs"))
        .collect();
    files.sort();
    let mut groups = vec![String::new(); GROUPS];
    for (number, file) in files.iter().enumerate() {
        let name = file.file_stem().unwrap().to_str().unwrap();
        groups[number % GROUPS] += &format!("#[path = {file:?}]\nmod {name};\n");
    }
    for (number, group) in groups.iter().enumerate() {
        let path = Path::new(&env::var("OUT_DIR").unwrap()).join(format!("{}.rs", number + 1));
        fs::write(path, group).unwrap();
    }
}

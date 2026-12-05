//! `cargo run -p oxilift-core --example inspect -- file.AppImage`
fn main() {
    for arg in std::env::args().skip(1) {
        match oxilift_core::appimage::inspect(std::path::Path::new(&arg)) {
            Ok(info) => println!("{info:#?}"),
            Err(e) => eprintln!("{arg}: {e}"),
        }
    }
}

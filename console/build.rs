use std::{fs, path::Path};
fn main() {
    for name in ["prints/afterglow.jpg", "prints/scenes.jpg", "icon.ico"] {
        let source = Path::new("../desktop/ui").join(name);
        let dest = Path::new("ui").join(name);
        println!("cargo:rerun-if-changed={}", source.display());
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let input = fs::read(source).unwrap();
        if fs::read(&dest).ok().as_ref() != Some(&input) {
            fs::write(dest, input).unwrap();
        }
    }
    tauri_build::build()
}

//! Bake white, tintable SVGs as a single alpha plane per icon.
#[path = "src/icons.rs"]
mod icons;

/// Must match `icon_loader::EDGE`: the mask array's type checks the length.
const EDGE: u32 = 128;

fn main() {
    let mut masks = Vec::new();
    for icon in icons::Icon::ALL {
        let tree = resvg::usvg::Tree::from_data(icon.bytes(), &Default::default())
            .unwrap_or_else(|_| panic!("invalid icon: {}", icon.uri()));
        let mut pixmap = resvg::tiny_skia::Pixmap::new(EDGE, EDGE).expect("icon mask");
        let scale = EDGE as f32 / tree.size().width();
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        for pixel in pixmap.pixels() {
            assert_eq!(
                [pixel.red(), pixel.green(), pixel.blue()],
                [pixel.alpha(); 3],
                "{} is not white",
                icon.uri()
            );
            masks.push(pixel.alpha());
        }
    }
    let out =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
    std::fs::write(out.join("icons.alpha"), masks).expect("write icon masks");
}

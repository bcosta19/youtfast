import unittest
from pathlib import Path

import allocation_check

APP = "crates/youtfast-app/src/state.rs"
FRAME = "crates/youtfast-app/src/frame.rs"
VIEW = "crates/youtfast-ui/src/watch.rs"
RENDER = "crates/youtfast-mpv/src/render/gl_surface.rs"
METAL_RENDER = "crates/youtfast-mpv/src/render/metal.rs"

STATE = """
pub struct State {
    pub query: String,
    pub feed: Listing<Video>,
    pub queue: Vec<Video>,
    pub resolutions: Vec<Resolution>,
    pub library: Library,
    pub download_status: HashMap<String, DownloadStatus>,
    pub watching: Option<Video>,
}
"""
FRAME_IMPL = """
impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context) {}
    fn ui(&mut self, ui: &mut egui::Ui) {}
}
"""
RENDER_PASS = "impl Inner {\n    fn draw(&mut self, gl: &glow::Context) {}\n}\n"
METAL_RENDER_PASS = "impl MetalInner {\n    fn prepare_draw(&mut self) {}\n}\n"


def run(view="", app=STATE, frame=FRAME_IMPL, render=RENDER_PASS, metal_render=METAL_RENDER_PASS, **files):
    sources = {APP: app, FRAME: frame, RENDER: render, METAL_RENDER: metal_render, VIEW: view}
    sources.update(files)
    return list(allocation_check.check(Path("."), sources))


def lines(found):
    return [d.split(":")[1] for d in found]


class UploadAndIdTests(unittest.TestCase):
    def test_texture_uploads_image_decoding_and_font_rebuilds_in_a_view_are_reported(self):
        found = run(view="""fn show(ui: &mut egui::Ui) {
    let t = ui.ctx().load_texture("x", image, Default::default());
    let i = egui::ColorImage::from_rgba_unmultiplied(size, &pixels);
    let d = image::load_from_memory(&bytes);
    ui.ctx().set_fonts(egui::FontDefinitions::default());
}
""")
        self.assertEqual(lines(found), ["2", "3", "4", "5", "5"])
        self.assertTrue(found[0].startswith(f"{VIEW}:2: `load_texture(` uploads a texture"), found[0])

    def test_the_image_loader_and_texture_types_pass(self):
        self.assertEqual(run(view="""fn show(ctx: &egui::Context, handle: &egui::TextureHandle) {
    let _ = ctx.try_load_texture(uri, Default::default(), SizeHint::Width(240));
}
"""), [])

    def test_the_frame_loop_is_checked_but_the_rest_of_the_app_is_not(self):
        app = FRAME_IMPL.replace("fn ui(&mut self, ui: &mut egui::Ui) {}",
                            "fn ui(&mut self, ui: &mut egui::Ui) { ui.ctx().load_texture(a, b, c); }")
        app += "fn cache(ctx: &egui::Context) { ctx.load_texture(a, b, c); }\n"
        found = run(frame=app)
        self.assertEqual(len(found), 1)
        self.assertTrue(found[0].startswith(f"{FRAME}:4:"), found[0])

    def test_ids_from_formatted_or_owned_strings_are_reported(self):
        found = run(view="""fn show(ui: &mut egui::Ui, name: &str, index: usize) {
    ui.push_id(format!("row{index}"), |ui| {});
    let id = egui::Id::new(name.to_owned());
    let menu = ui.id().with(String::from("menu"));
    ui.push_id(("row", index), |ui| {});
    let id = egui::Id::new(name).with(index);
    egui::ScrollArea::vertical().id_salt("results");
}
""")
        self.assertEqual(lines(found), ["2", "3", "4"])
        self.assertIn("hash a tuple", found[0])

    def test_push_id_closure_body_and_non_id_with_do_not_false_positive(self):
        self.assertEqual(run(view="""fn show(ui: &mut egui::Ui, n: usize) {
    ui.push_id("static", |ui| {
        ui.label(format!("count: {n}"));
        let s = n.to_string();
    });
    let req = Builder::new().with(String::from("value"));
}
"""), [])
        found = run(view=(
            'fn show(id: egui::Id, n: usize) {\n'
            '    let _ = id.with(1).with(format!("k{n}"));\n'
            '    let _ = egui::Id::new("row").with(format!("c{n}"));\n'
            '}\n'
        ))
        self.assertEqual(lines(found), ["2", "3"])


class StateCloneTests(unittest.TestCase):
    def test_growing_state_data_cloned_in_a_view_is_reported(self):
        found = run(view="""fn show(state: &State) {
    let feed = state.feed.clone();
    let queue = state.queue.to_vec();
    let library = state.library.clone();
    let status = state.download_status.clone();
}
""")
        self.assertEqual(lines(found), ["2", "3", "4", "5"])
        self.assertIn("`state.feed` is cloned", found[0])

    def test_small_or_scalar_state_clones_borrows_and_tests_pass(self):
        self.assertEqual(run(view="""fn show(state: &State) {
    let query = state.query.clone();
    let offered = state.resolutions.clone();
    let watching = state.watching.clone();
    let feed = &state.feed;
    let count = state.feed.len();
}
#[cfg(test)]
mod tests {
    fn t(state: &State) { let _ = state.feed.clone(); }
}
"""), [])

    def test_a_missing_state_struct_is_reported(self):
        found = run(view="fn show() {}\n", app="pub struct Other {}\n")
        self.assertEqual(found, [f"{APP}:1: `pub struct State` not found; update tools/allocation_check.py"])

    def test_a_moved_frame_loop_is_reported(self):
        found = list(allocation_check.check(Path("."), {APP: STATE}))
        self.assertEqual(found, [f"{FRAME}:1: `App::logic` not found; update tools/allocation_check.py",
                                 f"{FRAME}:1: `App::ui` not found; update tools/allocation_check.py"])


class RepaintTests(unittest.TestCase):
    def test_an_unconditional_repaint_is_reported(self):
        found = run(view="fn show(ctx: &egui::Context) {\n    draw(ctx);\n    ctx.request_repaint();\n}\n")
        self.assertEqual(lines(found), ["3"])

    def test_conditional_delayed_and_closure_repaints_pass(self):
        self.assertEqual(run(view="""fn show(ctx: &egui::Context, clicked: bool) {
    if clicked {
        ctx.request_repaint();
    }
    match state { State::Busy => ctx.request_repaint(), _ => {} }
    ctx.request_repaint_after(Duration::from_millis(250));
    button.on_click(|| { ctx.request_repaint(); });
}
"""), [])


class RenderPassTests(unittest.TestCase):
    def test_allocations_in_the_render_pass_are_reported_but_logging_is_not(self):
        found = run(render="""impl Inner {
    fn draw(&mut self, gl: &glow::Context) {
        let params = vec![1, 2];
        let name = format!("fbo {}", self.id);
        if let Err(error) = self.render() {
            log::warn!("mpv could not draw a frame: {}", error.to_string());
        }
        let inner = Arc::clone(&self.inner);
    }
    fn new() -> Self { let params = vec![1]; Self }
}
""")
        self.assertEqual(lines(found), ["3", "4"])
        self.assertIn("video render pass", found[0])

    def test_a_renamed_render_pass_is_reported(self):
        found = run(render="impl Inner {\n    fn paint_frame(&mut self) {}\n}\n")
        self.assertEqual(found, [f"{RENDER}:1: `Inner::draw` not found; update tools/allocation_check.py"])

    def test_allocations_in_the_metal_render_pass_are_reported(self):
        found = run(metal_render="""impl MetalInner {
    fn prepare_draw(&mut self) {
        let scratch = vec![1, 2];
    }
}
""")
        self.assertEqual(lines(found), ["3"])
        self.assertIn("video render pass", found[0])

    def test_test_only_view_modules_are_skipped(self):
        self.assertEqual(run(**{
            "crates/youtfast-ui/src/lib.rs": "#[cfg(test)]\nmod bench;\n",
            "crates/youtfast-ui/src/bench.rs": "fn b(state: &State) { let _ = state.feed.clone(); }\n"}), [])

    def test_multiline_pub_crate_and_option_bulk_fields_and_frame_loop_checks(self):
        state = """
pub struct State {
    pub(crate) cached_feed:
        Listing<Video>,
    pub optional_library: Option<Library>,
}
"""
        frame = """
impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context) {
        let _ = self.state.optional_library.clone();
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
    fn ui(&mut self, ui: &mut egui::Ui) {
        let _ = self.state.cached_feed.clone();
    }
}
"""
        found = run(app=state, frame=frame)
        self.assertEqual(lines(found), ["4", "5", "8"])


if __name__ == "__main__":
    unittest.main()

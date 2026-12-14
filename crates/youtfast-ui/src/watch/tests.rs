use super::comments::comment_row;
use super::layout::SIDEBAR_WIDTH;
use super::menus::save_menu;
use super::*;
use youtfast_core::model::Span;

mod comments;
mod layout;
mod page;

fn row(id: &str, replies: u32) -> CommentRow {
    CommentRow {
        id: id.to_owned(),
        author: Some("@someone".to_owned()),
        author_id: Some("UCx".to_owned()),
        author_avatar: None,
        text: vec![Span::Text("a comment ".repeat(40))],
        image: None,
        published: "1 day ago".to_owned(),
        likes: Some(3),
        replies,
        replies_token: None,
        pinned: false,
        by_owner: false,
        hearted: true,
    }
}

fn largest_black_rect(shape: &egui::Shape) -> Option<Rect> {
    match shape {
        egui::Shape::Rect(rect) if rect.fill == Color32::BLACK => Some(rect.rect),
        egui::Shape::Vec(shapes) => shapes
            .iter()
            .filter_map(largest_black_rect)
            .max_by(|a, b| (a.width() * a.height()).total_cmp(&(b.width() * b.height()))),
        _ => None,
    }
}

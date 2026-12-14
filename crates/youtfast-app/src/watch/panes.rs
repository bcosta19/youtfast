//! The watch page's details and comments panes.

use super::{App, Command, CommentRow, CommentsKey, Details, Fetch, HashSet, State, Video, util};

impl State {
    /// A failed details request: a downloaded video's saved details stand
    /// in for it, else the failure shows.
    pub(super) fn details_failed(&mut self, error: String) {
        if let Some(offline) = self
            .watching
            .as_ref()
            .and_then(|video| self.offline_details_for(&video.id))
        {
            if self.details.ready().is_none() {
                self.details = Fetch::Ready(offline);
            }
            self.offline_details = true;
        } else {
            self.offline_details = false;
            self.details = Fetch::Failed(error);
        }
    }

    /// Takes in a comments or replies page that `token` asked for,
    /// remembering that page for the attachments it holds. Returns whether
    /// it was a page of the video's own comments that arrived.
    pub(super) fn accept_comments(
        &mut self,
        key: CommentsKey,
        token: String,
        result: Result<(Vec<CommentRow>, Option<String>), String>,
    ) -> bool {
        if !matches!(key, CommentsKey::ImageRefresh { .. })
            && let Ok((rows, _)) = &result
        {
            for row in rows.iter().filter(|row| row.image.is_some()) {
                self.comment_pages.insert(row.id.clone(), token.clone());
            }
        }
        let top = key == CommentsKey::Top && result.is_ok();
        self.fill_comments(key, result);
        top
    }

    /// The comment whose attachment is `old_url`, and the page to ask again
    /// for a fresh one, when it may still be renewed.
    pub(super) fn comment_image_request(
        &mut self,
        old_url: &str,
        manual: bool,
    ) -> Option<(String, String)> {
        let comment = self
            .comments
            .ready()
            .into_iter()
            .flatten()
            .chain(
                self.replies
                    .values()
                    .filter_map(|rows| rows.ready())
                    .flatten(),
            )
            .find(|row| row.image.as_deref() == Some(old_url))
            .map(|row| row.id.clone())?;
        if !self.renew_comment_image(&comment, manual) {
            return None;
        }
        let token = self.comment_pages.get(&comment)?.clone();
        Some((comment, token))
    }

    /// The token of the next comments page, marking it on its way. The
    /// token is taken, so a second click asks for the same page again only
    /// after a retry; `kept` holds it for that retry.
    pub(super) fn next_comments_page(&mut self, kept: &mut Option<String>) -> Option<String> {
        if matches!(self.comments_more, Fetch::Loading) {
            return None;
        }
        let token = self.comments_next.take().or_else(|| kept.clone())?;
        *kept = Some(token.clone());
        self.comments_more = Fetch::Loading;
        Some(token)
    }

    /// Opens a comment's replies or closes them. Returns the token to ask
    /// for them with; without one, the replies show as failed.
    pub(super) fn toggle_replies(&mut self, id: &str) -> Option<String> {
        if self.replies.remove(id).is_some() {
            return None;
        }
        let token = self
            .comments
            .ready()
            .and_then(|comments| comments.iter().find(|row| row.id == id))
            .and_then(|row| row.replies_token.clone());
        let fetch = if token.is_some() {
            Fetch::Loading
        } else {
            Fetch::Failed("the replies' token is missing".to_owned())
        };
        self.replies.insert(id.to_owned(), fetch);
        token
    }

    pub(super) fn renew_comment_image(&mut self, comment: &str, manual: bool) -> bool {
        // Bound the entire renewal chain, even if each refused request produces
        // a different signed URL. A deliberate retry starts one new attempt.
        let first = self.comment_image_refreshes.insert(comment.to_owned());
        manual || first
    }

    pub(super) fn fill_comments(
        &mut self,
        key: CommentsKey,
        result: Result<(Vec<CommentRow>, Option<String>), String>,
    ) {
        match (key, result) {
            (CommentsKey::Top, Ok((rows, next))) => {
                let mut comments = match std::mem::take(&mut self.comments) {
                    Fetch::Ready(comments) => comments,
                    _ => Vec::new(),
                };
                let mut known: HashSet<String> =
                    comments.iter().map(|row| row.id.clone()).collect();
                comments.extend(rows.into_iter().filter(|row| known.insert(row.id.clone())));
                self.comments = Fetch::Ready(comments);
                self.comments_next = next;
                self.comments_more = Fetch::Idle;
            }
            (CommentsKey::Top, Err(error)) if matches!(self.comments_more, Fetch::Loading) => {
                self.comments_more = Fetch::Failed(error);
            }
            (CommentsKey::Top, Err(error)) => self.comments = Fetch::Failed(error),
            (CommentsKey::Replies(id), Ok((rows, _))) => {
                self.replies.insert(id, Fetch::Ready(rows));
            }
            (CommentsKey::Replies(id), Err(error)) => {
                self.replies.insert(id, Fetch::Failed(error));
            }
            (CommentsKey::ImageRefresh { comment, old_url }, result) => {
                let fresh = result
                    .ok()
                    .and_then(|(rows, _)| rows.into_iter().find(|row| row.id == comment))
                    .and_then(|row| row.image);
                let Some(fresh) = fresh.filter(|url| url != &old_url) else {
                    log::warn!("image: source refresh failed");
                    return;
                };
                let replace = |rows: &mut Fetch<Vec<CommentRow>>| {
                    if let Fetch::Ready(rows) = rows {
                        for row in rows.iter_mut().filter(|row| {
                            row.id == comment && row.image.as_deref() == Some(&old_url)
                        }) {
                            row.image = Some(fresh.clone());
                        }
                    }
                };
                replace(&mut self.comments);
                for replies in self.replies.values_mut() {
                    replace(replies);
                }
                log::debug!("image: source refreshed");
            }
        }
    }

    /// Fills what a link-opened video lacks from stored history without
    /// overriding fields already supplied by the caller.
    pub(crate) fn complete_from_history(&self, video: &mut Video) {
        if let Some(known) = self
            .library
            .history()
            .iter()
            .find(|watched| watched.video.id == video.id)
        {
            video.complete_from(&known.video);
        }
    }

    /// Merges freshly fetched watch-page `Details` into `watching`, open tabs,
    /// and the stored library. An authoritative membership flag replaces any
    /// stale value from history.
    pub(crate) fn apply_watching_details(&mut self, details: &Details) -> bool {
        let Some(watching) = self.watching.as_mut() else {
            return false;
        };
        if watching.id != details.id {
            return false;
        }
        let filled = Video {
            id: details.id.clone(),
            title: details.title.clone(),
            channel: Some(details.channel.name.clone()),
            channel_id: Some(details.channel.id.clone()),
            channel_avatar: details.channel.avatar.clone(),
            duration: None,
            views: Some(details.views),
            live: details.live,
            members_only: details.members_only,
            published_at: None,
            published: details.published.clone(),
            short: false,
        };
        watching.complete_from(&filled);
        if let Some(members_only) = details.members_only {
            watching.members_only = Some(members_only);
        }
        let watching = watching.clone();
        self.video_tabs.update(&watching);
        self.library.update_video(&watching);
        true
    }
}

impl App {
    /// Empties the details and comments panes, and drops the answers to
    /// their requests in flight.
    pub(crate) fn reset_watch_panes(&mut self) {
        self.state.reset_watch_fetches();
        self.more_comments_token = None;
        self.generation += 1;
        self.details_generation = self.generation;
    }

    /// Asks again for the details of the video being watched.
    pub(crate) fn refresh_details(&mut self, video: Video, allow_probe: bool) {
        self.reset_watch_panes();
        self.backend.send(Command::LoadDetails {
            generation: self.details_generation,
            id: video.id,
            allow_probe,
        });
    }

    /// Takes in a video's details, unless another video was opened since.
    pub(crate) fn on_details(&mut self, generation: u64, result: Result<Details, String>) {
        if generation != self.details_generation {
            return;
        }
        match result {
            Ok(details) => {
                self.state.offline_details = false;
                self.details_cache
                    .put(details.id.clone(), util::now(), details.clone());
                self.show_details(details);
            }
            Err(error) => self.state.details_failed(error),
        }
    }

    /// Takes in a comments or replies page, unless another video was opened
    /// since.
    pub(crate) fn on_comments(
        &mut self,
        generation: u64,
        key: CommentsKey,
        token: String,
        result: Result<(Vec<CommentRow>, Option<String>), String>,
    ) {
        if generation != self.details_generation {
            return;
        }
        if self.state.accept_comments(key, token, result) {
            self.more_comments_token = None;
        }
    }

    /// Re-request exactly the page which produced this attachment. A failed or
    /// unchanged source leaves the comment intact and stops automatic renewal.
    pub(crate) fn refresh_comment_image(&mut self, old_url: String, manual: bool) {
        let Some(video_id) = self.watching_id().map(str::to_owned) else {
            return;
        };
        if let Some((comment, token)) = self.state.comment_image_request(&old_url, manual) {
            self.backend.send(Command::LoadComments {
                generation: self.details_generation,
                key: CommentsKey::ImageRefresh { comment, old_url },
                video_id,
                token,
                allow_probe: false,
                visitor_data: self.state.comments_visitor_data.clone(),
            });
        }
    }

    /// Asks for the next comments page.
    pub(crate) fn load_more_comments(&mut self) {
        let Some(video_id) = self.watching_id().map(str::to_owned) else {
            return;
        };
        if let Some(token) = self.state.next_comments_page(&mut self.more_comments_token) {
            self.backend.send(Command::LoadComments {
                generation: self.details_generation,
                key: CommentsKey::Top,
                video_id,
                token,
                allow_probe: true,
                visitor_data: self.state.comments_visitor_data.clone(),
            });
        }
    }

    /// Opens a comment's replies, asking for them, or closes them.
    pub(crate) fn toggle_replies(&mut self, id: String) {
        let Some(video_id) = self.watching_id().map(str::to_owned) else {
            return;
        };
        if let Some(token) = self.state.toggle_replies(&id) {
            self.backend.send(Command::LoadComments {
                generation: self.details_generation,
                key: CommentsKey::Replies(id),
                video_id,
                token,
                allow_probe: false,
                visitor_data: self.state.comments_visitor_data.clone(),
            });
        }
    }

    /// Shows a video's details on the watch page, fresh or from the cache,
    /// and asks for its first comments page.
    pub(super) fn show_details(&mut self, details: Details) {
        if let Some(subscribers) = details.subscribers {
            self.state.merge_channel_meta(
                details.channel.id.clone(),
                youtfast_core::model::ChannelMeta {
                    subscribers: Some(subscribers),
                    ..Default::default()
                },
            );
        }
        // Complete what the watch page and the library know.
        if self.state.apply_watching_details(&details) {
            self.recheck_topic_search_history();
            self.save_library();
            self.sync_started_video_speed();
        }
        // The first comments page comes right behind it.
        if let Some(token) = details.comments_token.clone() {
            self.state.comments = Fetch::Loading;
            self.state.comments_visitor_data = details.visitor_data.clone();
            self.backend.send(Command::LoadComments {
                generation: self.details_generation,
                key: CommentsKey::Top,
                video_id: details.id.clone(),
                token,
                allow_probe: false,
                visitor_data: details.visitor_data.clone(),
            });
        }
        self.state.details = Fetch::Ready(details);
    }
}

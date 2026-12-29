//! The account's home page: YouTube's own recommendations. The first page
//! is a signed-in web-client `browse` of `FEwhat_to_watch`, read here; the
//! pages after it are an ordinary `browse` continuation
//! ([`super::more_videos`]).

use serde_json::{Value, json};

use super::More;
use super::client::{Client, ContinuationEndpoint};
use super::edit::{Lookup as _, collect, post};
use super::items::{from_lockup, from_renderer};
use youtfast_core::model::Video;

/// What YouTube recommends to the account, and the next page. An account
/// with its history paused gets an empty page, not an error.
pub async fn recommended(rp: &Client) -> Result<(Vec<Video>, Option<More>), String> {
    let page = post(rp, "browse", &json!({ "browseId": "FEwhat_to_watch" })).await?;
    let (videos, ctoken) = read(&page);
    let more = ctoken.map(|ctoken| More {
        ctoken,
        endpoint: ContinuationEndpoint::Browse,
        visitor_data: page
            .at("/responseContext/visitorData")
            .and_then(Value::as_str)
            .map(str::to_owned),
        authenticated: true,
        ours: false,
        owner: None,
    });
    Ok((videos, more))
}

/// The videos on a home page, in order and once each, and its
/// continuation token. Ads, Shorts shelves and playlists are left out.
fn read(page: &Value) -> (Vec<Video>, Option<String>) {
    let mut videos: Vec<Video> = Vec::new();
    let mut ctoken = None;
    collect(page, &mut |value| {
        let video = if let Some(renderer) = value.get("videoRenderer") {
            from_renderer(renderer)
        } else if let Some(lockup) = value.get("lockupViewModel") {
            from_lockup(lockup)
        } else {
            if ctoken.is_none()
                && let Some(token) = value
                    .at("/continuationItemRenderer/continuationEndpoint/continuationCommand/token")
                    .and_then(Value::as_str)
            {
                ctoken = Some(token.to_owned());
            }
            None
        };
        if let Some(video) = video
            && !videos.iter().any(|known| known.id == video.id)
        {
            videos.push(video);
        }
    });
    (videos, ctoken)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_card_kinds_are_read_once_each_with_the_next_page() {
        let page: Value = serde_json::from_str(
            r#"{ "contents": { "twoColumnBrowseResultsRenderer": { "tabs": [{
            "tabRenderer": { "content": { "richGridRenderer": { "contents": [
                { "richItemRenderer": { "content": { "videoRenderer": {
                    "videoId": "aaaaaaaaaaa",
                    "title": { "runs": [{ "text": "Old card" }] },
                    "channelThumbnailSupportedRenderers": { "channelThumbnailWithLinkRenderer": {
                        "thumbnail": { "thumbnails": [
                            { "url": "//yt3.ggpht.com/old=s48", "width": 48, "height": 48 },
                            { "url": "//yt3.ggpht.com/old=s68", "width": 68, "height": 68 }
                        ] } } },
                    "ownerText": { "runs": [{ "text": "Chan", "navigationEndpoint":
                        { "browseEndpoint": { "browseId": "UCold" } } }] },
                    "lengthText": { "simpleText": "1:02:03" },
                    "viewCountText": { "simpleText": "1,234 views" },
                    "publishedTimeText": { "simpleText": "2 days ago" }
                } } } },
                { "richItemRenderer": { "content": { "lockupViewModel": {
                    "contentId": "bbbbbbbbbbb",
                    "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
                    "contentImage": { "thumbnailViewModel": { "overlays": [
                        { "thumbnailOverlayBadgeViewModel": { "thumbnailBadges": [
                            { "thumbnailBadgeViewModel": { "text": "12:34" } }
                        ] } }
                    ] } },
                    "metadata": { "lockupMetadataViewModel": {
                        "title": { "content": "New card" },
                        "image": { "decoratedAvatarViewModel": { "avatar": { "avatarViewModel": {
                            "image": { "sources": [
                                { "url": "https://yt3.ggpht.com/new=s68", "width": 68, "height": 68 }
                            ] } } } } },
                        "metadata": { "contentMetadataViewModel": { "metadataRows": [
                            { "metadataParts": [{ "text": { "content": "Other",
                                "commandRuns": [{ "onTap": { "innertubeCommand":
                                    { "browseEndpoint": { "browseId": "UCnew" } } } }] } }] },
                            { "metadataParts": [
                                { "text": { "content": "1.2M views" } },
                                { "text": { "content": "3 weeks ago" } }
                            ] }
                        ] } }
                    } }
                } } } },
                { "richItemRenderer": { "content": { "lockupViewModel": {
                    "contentId": "PLx", "contentType": "LOCKUP_CONTENT_TYPE_PLAYLIST"
                } } } },
                { "richItemRenderer": { "content": { "videoRenderer": {
                    "videoId": "aaaaaaaaaaa"
                } } } },
                { "continuationItemRenderer": { "continuationEndpoint": {
                    "continuationCommand": { "token": "next-page" }
                } } }
            ] } } }
        }] } } }"#,
        )
        .unwrap();
        let (videos, ctoken) = read(&page);
        assert_eq!(ctoken.as_deref(), Some("next-page"));
        assert_eq!(videos.len(), 2);
        let old = &videos[0];
        assert_eq!(
            (old.id.as_str(), old.title.as_str(), old.channel.as_deref()),
            ("aaaaaaaaaaa", "Old card", Some("Chan"))
        );
        assert_eq!(old.channel_id.as_deref(), Some("UCold"));
        assert_eq!(old.duration, Some(3723.0));
        assert_eq!(old.views, Some(1234));
        assert_eq!(old.published.as_deref(), Some("2 days ago"));
        assert!(old.published_at.is_some());
        assert_eq!(
            old.channel_avatar.as_deref(),
            Some("https://yt3.ggpht.com/old=s68")
        );
        let new = &videos[1];
        assert_eq!(
            (new.id.as_str(), new.title.as_str(), new.channel.as_deref()),
            ("bbbbbbbbbbb", "New card", Some("Other"))
        );
        assert_eq!(new.channel_id.as_deref(), Some("UCnew"));
        assert_eq!(new.duration, Some(754.0));
        assert_eq!(new.views, Some(1_200_000));
        assert_eq!(new.published.as_deref(), Some("3 weeks ago"));
        assert_eq!(
            new.channel_avatar.as_deref(),
            Some("https://yt3.ggpht.com/new=s68")
        );
    }

    #[test]
    fn a_card_without_an_avatar_keeps_the_initial() {
        let lockup: Value = serde_json::from_str(
            r#"{ "contentId": "ccccccccccc", "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
                "metadata": { "lockupMetadataViewModel": { "title": { "content": "No avatar" } } } }"#,
        )
        .unwrap();
        assert_eq!(from_lockup(&lockup).unwrap().channel_avatar, None);
        let renderer: Value = serde_json::from_str(
            r#"{ "videoId": "ddddddddddd", "channelThumbnail": { "thumbnails": [] } }"#,
        )
        .unwrap();
        assert_eq!(from_renderer(&renderer).unwrap().channel_avatar, None);
    }
}

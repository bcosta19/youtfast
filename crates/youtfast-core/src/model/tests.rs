use super::{FeedFilter, Video};

#[test]
fn the_feed_chips_keep_what_they_say() {
    let now = crate::util::now();
    let today = crate::util::Today::at(now);
    let mut fresh = Video::from_id("a".to_owned());
    fresh.published_at = Some(now);
    let mut old = Video::from_id("b".to_owned());
    old.published_at = Some(now - 30 * 86_400);
    let mut live = Video::from_id("c".to_owned());
    live.live = true;

    assert!(FeedFilter::All.keeps(&old, true, &today));
    assert!(FeedFilter::Today.keeps(&fresh, false, &today));
    assert!(!FeedFilter::Today.keeps(&old, false, &today));
    assert!(!FeedFilter::Today.keeps(&live, false, &today));
    assert!(FeedFilter::Unwatched.keeps(&old, false, &today));
    assert!(!FeedFilter::Unwatched.keeps(&fresh, true, &today));
    assert!(FeedFilter::Live.keeps(&live, false, &today));
    assert!(!FeedFilter::Live.keeps(&fresh, false, &today));
}

#[test]
fn sponsor_categories_defaults_and_setters() {
    use super::{SegmentAction, SponsorBehavior, SponsorCategories, SponsorCategory};

    let mut categories = SponsorCategories::default();
    assert_eq!(
        categories.behavior_for("sponsor"),
        SponsorBehavior::AutoSkip
    );
    assert_eq!(
        categories.behavior_for("selfpromo"),
        SponsorBehavior::AutoSkip
    );
    assert_eq!(
        categories.behavior_for("interaction"),
        SponsorBehavior::AutoSkip
    );
    for cat in ["intro", "outro", "preview", "music_offtopic", "filler"] {
        assert_eq!(categories.behavior_for(cat), SponsorBehavior::ManualSkip);
    }
    assert_eq!(
        categories.behavior_for("unknown"),
        SponsorBehavior::ManualSkip
    );

    categories.set(SponsorCategory::Sponsor, SponsorBehavior::Ignore);
    categories.set(SponsorCategory::Intro, SponsorBehavior::AutoSkip);
    assert_eq!(
        categories.get(SponsorCategory::Sponsor),
        SponsorBehavior::Ignore
    );
    assert_eq!(
        categories.get(SponsorCategory::Intro),
        SponsorBehavior::AutoSkip
    );
    assert_eq!(SegmentAction::default(), SegmentAction::Skip);
}

#[test]
fn complete_from_preserves_confirmed_public_and_fills_unknown_membership() {
    let mut confirmed_public = Video::from_id("a".into());
    confirmed_public.members_only = Some(false);
    let mut stale_members = Video::from_id("a".into());
    stale_members.members_only = Some(true);
    let unknown = Video::from_id("a".into());

    // A fresh confirmed-public card does not inherit stale members-only from history.
    let mut opened = confirmed_public.clone();
    opened.complete_from(&stale_members);
    assert_eq!(opened.members_only, Some(false));
    assert!(!opened.is_members_only());

    // An id-only open (`None`) fills from history (`Some(true)`).
    let mut from_link = unknown.clone();
    from_link.complete_from(&stale_members);
    assert_eq!(from_link.members_only, Some(true));
    assert!(from_link.is_members_only());

    // An unknown source (`None`) does not clear `Some(true)`.
    let mut kept = stale_members;
    kept.complete_from(&unknown);
    assert_eq!(kept.members_only, Some(true));
}

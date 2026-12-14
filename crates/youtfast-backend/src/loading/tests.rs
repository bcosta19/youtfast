use super::*;

#[tokio::test]
async fn a_load_that_panics_still_answers_with_a_controlled_failure() {
    let answer: Result<(), String> = watched(
        async { panic!("a synthetic panic") },
        Some(Instant::now() + Duration::from_secs(1)),
    )
    .await;
    assert_eq!(answer.unwrap_err(), LOAD_NO_ANSWER);
}

#[tokio::test]
async fn an_overdue_load_answers_with_the_deadline_failure() {
    let answer = watched(
        std::future::pending::<Result<(), String>>(),
        Some(Instant::now() + Duration::from_millis(5)),
    )
    .await;
    assert_eq!(answer.unwrap_err(), LOAD_OVERDUE);
}

#[tokio::test]
async fn a_normal_load_passes_its_answer_through() {
    let answer = watched(
        async { Ok::<u8, String>(7) },
        Some(Instant::now() + Duration::from_secs(1)),
    )
    .await;
    assert_eq!(answer, Ok(7));
}

#[tokio::test]
async fn a_failing_load_keeps_its_own_controlled_text() {
    let answer = watched(
        async { Err::<u8, String>("the feed is gone".into()) },
        Some(Instant::now() + Duration::from_secs(1)),
    )
    .await;
    assert_eq!(answer.unwrap_err(), "the feed is gone");
}

#[tokio::test]
async fn a_load_without_deadline_still_answers_a_panic() {
    let answer: Result<(), String> = watched(async { panic!("a synthetic panic") }, None).await;
    assert_eq!(answer.unwrap_err(), LOAD_NO_ANSWER);
}

#[test]
fn only_the_feed_loads_without_deadline() {
    let feed = Request::Feed {
        channels: Vec::new(),
        account: false,
    };
    assert_eq!(deadline_of(&feed), None);
    assert_eq!(deadline_of(&Request::Subscriptions), Some(LOAD_DEADLINE));
}

#[tokio::test]
async fn dropping_the_watcher_stops_the_load_it_watches() {
    let task = tokio::spawn(std::future::pending::<()>());
    let watcher = AbortOnDrop(task.abort_handle());
    drop(watcher);
    // A task of `pending` can only end aborted.
    assert!(task.await.is_err());
}

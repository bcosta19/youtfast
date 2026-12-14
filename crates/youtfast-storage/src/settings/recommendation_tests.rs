use super::*;

#[test]
fn topic_search_is_opt_in_for_custom_terms_bounded_and_never_uses_muted_terms() {
    let mut preferences = Recommendations {
        interests: " , ciência, rust, filmes, história ".into(),
        muted: "private".into(),
        ..Recommendations::default()
    };
    assert!(preferences.topic_queries(false).is_empty());
    preferences.search_interests = true;
    assert_eq!(
        preferences.topic_queries(false),
        ["ciência", "rust", "filmes"]
    );

    preferences.topics = vec![
        RecommendationTopic::Computing,
        RecommendationTopic::Computing,
        RecommendationTopic::Science,
        RecommendationTopic::Gaming,
        RecommendationTopic::Music,
        RecommendationTopic::History,
    ];
    let sanitized = preferences.clone().sanitized();
    assert_eq!(
        sanitized.topics,
        [
            RecommendationTopic::Computing,
            RecommendationTopic::Science,
            RecommendationTopic::Gaming,
            RecommendationTopic::Music,
            RecommendationTopic::History,
        ]
    );
    // Up to 4 preset topics plus custom terms capped at 5 total, never muted.
    let queries = sanitized.topic_queries(false);
    assert_eq!(queries.len(), Recommendations::MAX_TOPIC_QUERIES);
    assert_eq!(queries[0], RecommendationTopic::Computing.search_query());
    assert_eq!(queries[3], RecommendationTopic::Music.search_query());
    assert_eq!(queries[4], "ciência");
    assert!(!queries.contains(&"private"));

    assert_eq!(
        serde_json::from_str::<Recommendations>("{}").unwrap(),
        Recommendations::default()
    );
}

#[test]
fn recommendation_topics_deserialize_tolerantly_and_deduplicate_terms() {
    let settings: Settings = serde_json::from_str(
        r#"{"recommendations":{"topics":["computing","future_topic",42,"computing","science"],"interests":"rust, Rust, python, linux","search_interests":true}}"#,
    )
    .unwrap();
    assert_eq!(
        settings.recommendations.topics,
        [RecommendationTopic::Computing, RecommendationTopic::Science,]
    );
    assert_eq!(
        settings.recommendations.topic_queries(false),
        [
            RecommendationTopic::Computing.search_query(),
            RecommendationTopic::Science.search_query(),
            "rust",
            "python",
            "linux",
        ]
    );

    let mut dup = Recommendations {
        topics: vec![
            RecommendationTopic::Computing,
            RecommendationTopic::Science,
            RecommendationTopic::Computing,
        ],
        ..Recommendations::default()
    };
    dup.toggle_topic(RecommendationTopic::Computing);
    assert_eq!(dup.topics, [RecommendationTopic::Science]);
}

#[test]
fn non_array_recommendation_topics_do_not_discard_other_settings() {
    for topics in [serde_json::Value::Null, serde_json::json!("science")] {
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "hide_watched": true,
            "recommendations": {"topics": topics, "interests": "rust"}
        }))
        .unwrap();
        assert!(settings.hide_watched);
        assert_eq!(settings.recommendations.interests, "rust");
        assert!(settings.recommendations.topics.is_empty());
    }
}

#[test]
fn legacy_custom_search_consent_only_applies_without_eligible_history() {
    let mut settings: Settings = serde_json::from_str(
        r#"{"recommendations":{"topics":["computing"],"interests":"rust","search_interests":true}}"#,
    )
    .unwrap();
    let preferences = &mut settings.recommendations;
    let preset = RecommendationTopic::Computing.search_query();
    assert_eq!(preferences.topic_queries(false), [preset, "rust"]);
    assert_eq!(preferences.topic_queries(true), [preset]);
    preferences.search_interests_with_history = true;
    assert_eq!(preferences.topic_queries(true), [preset, "rust"]);
}

#[test]
fn recommendation_text_keeps_multibyte_characters_up_to_the_editor_limit() {
    let text = format!("{}ciência", "🦀".repeat(293));
    let oversized = format!("{text}x");
    let preferences = Recommendations {
        interests: oversized.clone(),
        muted: oversized,
        search_interests: true,
        ..Recommendations::default()
    };
    assert_eq!(preferences.topic_queries(false), [text.as_str()]);
    assert_eq!(
        recommendation_terms(&preferences.muted).next(),
        Some(text.as_str())
    );
    let sanitized = preferences.sanitized();
    assert_eq!(sanitized.interests, text);
    assert_eq!(sanitized.muted, text);
}

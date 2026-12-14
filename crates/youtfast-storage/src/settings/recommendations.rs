//! Local recommendation preferences and preset discovery topics.

use serde::{Deserialize, Serialize};

use super::truncate_chars;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Recommendations {
    pub prefer_local: bool,
    pub duration: RecommendationDuration,
    pub channels: RecommendationChannels,
    pub priority: RecommendationPriority,
    #[serde(default, deserialize_with = "read_recommendation_topics")]
    pub topics: Vec<RecommendationTopic>,
    pub interests: String,
    pub muted: String,
    pub search_interests: bool,
    pub search_interests_with_history: bool,
}

fn read_recommendation_topics<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<RecommendationTopic>, D::Error> {
    let serde_json::Value::Array(values) = serde_json::Value::deserialize(deserializer)? else {
        return Ok(Vec::new());
    };
    let mut unique = Vec::with_capacity(values.len());
    for value in values {
        if let Ok(topic) = serde_json::from_value::<RecommendationTopic>(value)
            && !unique.contains(&topic)
        {
            unique.push(topic);
        }
    }
    Ok(unique)
}

/// Preset topic categories users can toggle for local recommendation discovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecommendationTopic {
    Computing,
    Science,
    Gaming,
    Music,
    FilmAndTv,
    News,
    History,
    Finance,
    Education,
    DesignAndArt,
    Sports,
    Podcasts,
}

impl RecommendationTopic {
    pub const ALL: &'static [Self] = &[
        Self::Computing,
        Self::Science,
        Self::Gaming,
        Self::Music,
        Self::FilmAndTv,
        Self::News,
        Self::History,
        Self::Finance,
        Self::Education,
        Self::DesignAndArt,
        Self::Sports,
        Self::Podcasts,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Computing => "Computing & Tech",
            Self::Science => "Science",
            Self::Gaming => "Gaming",
            Self::Music => "Music",
            Self::FilmAndTv => "Film & TV",
            Self::News => "News & World",
            Self::History => "History & Culture",
            Self::Finance => "Finance & Business",
            Self::Education => "Education",
            Self::DesignAndArt => "Design & Art",
            Self::Sports => "Sports",
            Self::Podcasts => "Podcasts & Talks",
        }
    }

    /// Public YouTube search query used when this preset topic is active.
    pub fn search_query(self) -> &'static str {
        match self {
            Self::Computing => "computer science programming technology",
            Self::Science => "science physics astronomy documentary",
            Self::Gaming => "video games review analysis gameplay",
            Self::Music => "music live session album review",
            Self::FilmAndTv => "film cinema movie review video essay",
            Self::News => "world news analysis geopolitics",
            Self::History => "history documentary civilization",
            Self::Finance => "finance economics investing business",
            Self::Education => "educational lecture explainer course",
            Self::DesignAndArt => "design illustration photography art",
            Self::Sports => "sports analysis highlights",
            Self::Podcasts => "podcast interview conversation",
        }
    }

    /// Lowercase keywords used locally to boost matching titles and channels.
    pub fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::Computing => &[
                "tech",
                "comput",
                "program",
                "coding",
                "software",
                "linux",
                "rust",
                "python",
                "javascript",
                "typescript",
                "hardware",
                "cpu",
                "gpu",
                "ai",
                "dev",
                "server",
                "cyber",
                "algorithm",
                "kernel",
                "open source",
                "tecnologia",
                "desenvolvimento",
            ],
            Self::Science => &[
                "science",
                "ciência",
                "ciencia",
                "physics",
                "física",
                "fisica",
                "astronomy",
                "biology",
                "chemistry",
                "quantum",
                "cosmos",
                "nasa",
                "engineering",
                "engenharia",
                "space",
            ],
            Self::Gaming => &[
                "game",
                "gaming",
                "gameplay",
                "jogo",
                "jogos",
                "esports",
                "speedrun",
                "playthrough",
                "nintendo",
                "playstation",
                "xbox",
                "steam",
                "rpg",
                "indie",
            ],
            Self::Music => &[
                "music",
                "música",
                "musica",
                "song",
                "album",
                "guitar",
                "piano",
                "synth",
                "concert",
                "band",
                "live session",
                "soundtrack",
                "audio",
            ],
            Self::FilmAndTv => &[
                "movie",
                "film",
                "cinema",
                "filme",
                "série",
                "series",
                "anime",
                "documentary",
                "director",
                "screenplay",
                "trailer",
                "video essay",
            ],
            Self::News => &[
                "news",
                "notícia",
                "noticia",
                "journal",
                "geopolitic",
                "politics",
                "política",
                "atualidades",
                "breaking",
                "report",
            ],
            Self::History => &[
                "history",
                "história",
                "historia",
                "ancient",
                "medieval",
                "empire",
                "civilization",
                "archaeology",
                "historical",
                "war",
            ],
            Self::Finance => &[
                "finance", "finança", "invest", "economy", "economia", "business", "market",
                "stock", "startup", "money", "negócio",
            ],
            Self::Education => &[
                "lecture",
                "course",
                "curso",
                "aula",
                "tutorial",
                "explained",
                "explicado",
                "education",
                "educação",
                "how it works",
                "learn",
            ],
            Self::DesignAndArt => &[
                "design",
                "art",
                "arte",
                "drawing",
                "illustration",
                "photo",
                "ui",
                "ux",
                "architecture",
                "animation",
                "3d",
                "blender",
            ],
            Self::Sports => &[
                "sport",
                "esporte",
                "football",
                "futebol",
                "soccer",
                "basketball",
                "nba",
                "f1",
                "formula 1",
                "tennis",
                "ufc",
                "mma",
                "olympic",
                "cycling",
            ],
            Self::Podcasts => &[
                "podcast",
                "interview",
                "entrevista",
                "conversation",
                "debate",
                "episode",
                "roundtable",
                "keynote",
                "talk",
            ],
        }
    }
}

macro_rules! recommendation_choices {
    ($name:ident { $default:ident, $($choice:ident),+ }) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            #[default]
            $default,
            $($choice),+
        }
    };
}

recommendation_choices!(RecommendationDuration {
    Any,
    Short,
    Medium,
    Long
});
recommendation_choices!(RecommendationChannels {
    Balanced,
    Discover,
    Familiar
});
recommendation_choices!(RecommendationPriority {
    Balanced,
    Recent,
    FewerViews
});

impl Recommendations {
    /// Maximum Unicode scalar values per text field, as in the editor.
    pub const MAX_TEXT_CHARS: usize = 300;
    /// Maximum selected preset topics sent as public searches per refresh.
    pub const MAX_PRESET_TOPIC_QUERIES: usize = 4;
    /// Maximum opted-in custom interest terms sent as public searches.
    pub const MAX_CUSTOM_INTEREST_QUERIES: usize = 3;
    /// Overall cap on public topic searches per refresh.
    pub const MAX_TOPIC_QUERIES: usize = 5;

    /// Clamps user-edited text fields to [`Self::MAX_TEXT_CHARS`] and
    /// deduplicates selected preset topics while preserving selection order.
    pub fn sanitized(mut self) -> Self {
        for value in [&mut self.interests, &mut self.muted] {
            value.truncate(truncate_chars(value, Self::MAX_TEXT_CHARS).len());
        }
        let mut unique = Vec::with_capacity(self.topics.len());
        for topic in self.topics {
            if !unique.contains(&topic) {
                unique.push(topic);
            }
        }
        self.topics = unique;
        self
    }

    /// Toggles a preset topic in place, removing all occurrences if present.
    pub fn toggle_topic(&mut self, topic: RecommendationTopic) {
        let before = self.topics.len();
        self.topics.retain(|&item| item != topic);
        if self.topics.len() == before {
            self.topics.push(topic);
        }
    }

    /// Public YouTube search queries from selected preset topics and, when
    /// opted in, unique custom interests. Muted terms are never included.
    pub fn topic_queries(&self, has_eligible_history: bool) -> Vec<&str> {
        let mut seen = Vec::new();
        let mut queries = Vec::new();
        for &topic in &self.topics {
            if seen.len() >= Self::MAX_PRESET_TOPIC_QUERIES {
                break;
            }
            if !seen.contains(&topic) {
                seen.push(topic);
                queries.push(topic.search_query());
            }
        }
        let search_interests = if has_eligible_history {
            self.search_interests_with_history
        } else {
            self.search_interests
        };
        if search_interests {
            let mut seen_terms = Vec::new();
            let limit =
                Self::MAX_CUSTOM_INTEREST_QUERIES.min(Self::MAX_TOPIC_QUERIES - queries.len());
            queries.extend(
                recommendation_terms(&self.interests)
                    .filter(|term| {
                        let key = term.to_lowercase();
                        if seen_terms.contains(&key) {
                            return false;
                        }
                        seen_terms.push(key);
                        true
                    })
                    .take(limit),
            );
        }
        queries
    }
}

/// Reads the nonempty, comma-separated terms within the editor's text limit.
pub fn recommendation_terms(input: &str) -> impl Iterator<Item = &str> {
    truncate_chars(input, Recommendations::MAX_TEXT_CHARS)
        .split(',')
        .map(str::trim)
        .filter(|term| !term.is_empty())
        .take(12)
}

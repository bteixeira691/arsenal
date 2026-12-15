//! Prompt-to-skill routing suggestions.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use crate::asset::{Asset, Kind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub index: usize,
    pub score: i64,
    pub matched: Vec<String>,
}

const STOPWORDS: &[&str] = &[
    "a",
    "about",
    "above",
    "after",
    "again",
    "against",
    "all",
    "also",
    "am",
    "an",
    "and",
    "any",
    "are",
    "as",
    "at",
    "be",
    "because",
    "been",
    "before",
    "being",
    "below",
    "between",
    "both",
    "but",
    "by",
    "can",
    "could",
    "did",
    "do",
    "does",
    "doing",
    "down",
    "during",
    "each",
    "few",
    "for",
    "from",
    "further",
    "had",
    "has",
    "have",
    "having",
    "he",
    "her",
    "here",
    "hers",
    "herself",
    "him",
    "himself",
    "his",
    "how",
    "i",
    "if",
    "in",
    "into",
    "is",
    "it",
    "its",
    "itself",
    "just",
    "let",
    "lets",
    "may",
    "me",
    "might",
    "more",
    "most",
    "must",
    "my",
    "myself",
    "need",
    "no",
    "nor",
    "not",
    "now",
    "of",
    "off",
    "on",
    "once",
    "only",
    "or",
    "other",
    "our",
    "ours",
    "ourselves",
    "out",
    "over",
    "own",
    "per",
    "please",
    "same",
    "shall",
    "she",
    "should",
    "so",
    "some",
    "such",
    "than",
    "that",
    "the",
    "their",
    "theirs",
    "them",
    "themselves",
    "then",
    "there",
    "these",
    "they",
    "this",
    "those",
    "through",
    "to",
    "too",
    "under",
    "until",
    "up",
    "us",
    "use",
    "using",
    "very",
    "was",
    "we",
    "were",
    "what",
    "when",
    "where",
    "which",
    "while",
    "who",
    "whom",
    "why",
    "will",
    "with",
    "would",
    "you",
    "your",
    "yours",
    "yourself",
    "yourselves",
    "help",
    "want",
];

fn is_stopword(token: &str) -> bool {
    STOPWORDS.contains(&token)
}

const SYNONYM_GROUPS: &[&[&str]] = &[
    &["create", "make", "build", "generate", "author"],
    &["fix", "repair", "debug", "resolve"],
    &["deploy", "release", "ship", "publish"],
    &["review", "audit", "inspect", "check"],
    &["convert", "transform", "export", "render"],
    &["image", "picture", "photo", "graphic"],
    &["docs", "documentation", "document"],
    &["setup", "install", "configure"],
    &["remove", "delete", "clean"],
    &["theme", "color", "palette", "style"],
    &["crash", "segfault", "abort"],
];

/// Lowercase alphanumeric tokens, dropping punctuation, stopwords, and
/// single-character tokens.
fn tokenize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| token.chars().count() > 1 && !is_stopword(token))
        .map(str::to_string)
        .collect()
}

fn has_vowel(word: &str) -> bool {
    word.chars()
        .any(|c| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y'))
}

fn collapse_double_consonant(word: &mut String) {
    let mut chars: Vec<char> = word.chars().collect();
    if chars.len() >= 2 {
        let last = chars[chars.len() - 1];
        let prev = chars[chars.len() - 2];
        if last == prev && last.is_alphabetic() && !matches!(last, 'l' | 's' | 'z') {
            chars.pop();
            *word = chars.into_iter().collect();
        }
    }
}

/// Crude stemming for common plural, gerund, past-tense, and trailing-`e`
/// variants. Short tokens (three characters or fewer) are left untouched so
/// terms such as `pdf` and `ci` stay intact.
fn stem(token: &str) -> String {
    if token.chars().count() <= 3 {
        return token.to_string();
    }
    let mut word = token.to_string();

    if word.ends_with("ies") && word.chars().count() > 4 {
        word.truncate(word.len() - 3);
        word.push('y');
    } else if word.ends_with("sses")
        || word.ends_with("shes")
        || word.ends_with("ches")
        || word.ends_with("xes")
        || word.ends_with("zes")
    {
        word.truncate(word.len() - 2);
    } else if word.ends_with('s')
        && !word.ends_with("ss")
        && !word.ends_with("us")
        && !word.ends_with("is")
        && word.chars().count() > 3
    {
        word.truncate(word.len() - 1);
    }

    if word.ends_with("ing") && word.chars().count() > 5 {
        let base = &word[..word.len() - 3];
        if has_vowel(base) {
            word.truncate(word.len() - 3);
            collapse_double_consonant(&mut word);
        }
    } else if word.ends_with("ed") && word.chars().count() > 4 {
        let base = &word[..word.len() - 2];
        if has_vowel(base) {
            word.truncate(word.len() - 2);
            collapse_double_consonant(&mut word);
        }
    }

    if word.chars().count() > 3 && word.ends_with('e') {
        word.truncate(word.len() - 1);
    }

    word
}

static SYNONYM_STEMS: LazyLock<BTreeMap<String, usize>> = LazyLock::new(|| {
    let mut map = BTreeMap::new();
    for (index, group) in SYNONYM_GROUPS.iter().enumerate() {
        for word in *group {
            map.insert(stem(word), index);
        }
    }
    map
});

fn synonym_group_for(stemmed: &str) -> Option<usize> {
    SYNONYM_STEMS.get(stemmed).copied()
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct NormToken {
    raw: String,
    stem: String,
    group: Option<usize>,
}

impl NormToken {
    fn new(raw: String) -> Self {
        let stem = stem(&raw);
        let group = synonym_group_for(&stem);
        Self { raw, stem, group }
    }
}

fn normalized_tokens(text: &str) -> Vec<NormToken> {
    tokenize(text).into_iter().map(NormToken::new).collect()
}

fn exact_token_match(tokens: &[NormToken], prompt: &NormToken) -> bool {
    tokens.iter().any(|token| token.stem == prompt.stem)
}

fn synonym_token_matches(
    tokens: &[NormToken],
    prompt: &NormToken,
    reasons: &mut BTreeSet<String>,
) -> bool {
    let Some(group) = prompt.group else {
        return false;
    };
    let mut matched = false;
    for token in tokens {
        if token.group == Some(group) && token.stem != prompt.stem {
            reasons.insert(format!("synonym:{}~{}", prompt.raw, token.raw));
            matched = true;
        }
    }
    matched
}

/// Lowercase non-alphanumeric separators collapsed to single spaces, keeping
/// all words (including stopwords) for phrase matching.
fn plain_words(text: &str) -> String {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn contains_phrase(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() || haystack.is_empty() {
        return false;
    }
    let padded_haystack = format!(" {haystack} ");
    let padded_needle = format!(" {needle} ");
    padded_haystack.contains(&padded_needle)
}

fn substring_contains(haystack: &str, needle: &str) -> bool {
    needle.chars().count() >= 3 && haystack.contains(needle)
}

fn score_asset(
    asset: &Asset,
    prompt_tokens: &[NormToken],
    prompt_plain: &str,
) -> (i64, Vec<String>) {
    let name_tokens = normalized_tokens(&asset.name);
    let name_plain = plain_words(&asset.name);
    let desc_tokens = normalized_tokens(&asset.description);
    let desc_plain = plain_words(&asset.description);

    let mut score: i64 = 0;
    let mut reasons: BTreeSet<String> = BTreeSet::new();

    let prompt_unique: BTreeSet<&NormToken> = prompt_tokens.iter().collect();

    // Exact name match (whole name appears as a bounded phrase in the prompt,
    // or the prompt is exactly the name).
    if !name_plain.is_empty()
        && (prompt_plain == name_plain || contains_phrase(prompt_plain, &name_plain))
    {
        score += 1000;
        reasons.insert(format!("name:{name_plain}"));
    }

    // Name token matches.
    for token in &prompt_unique {
        if exact_token_match(&name_tokens, token) {
            score += 60;
            reasons.insert(format!("name:{}", token.raw));
        } else if name_tokens
            .iter()
            .any(|name_token| substring_contains(&name_token.raw, &token.raw))
        {
            score += 20;
            reasons.insert(format!("name:{}", token.raw));
        } else if synonym_token_matches(&name_tokens, token, &mut reasons) {
            score += 8;
        }
    }

    // Tag matches.
    for raw_tag in &asset.tags {
        let tag = raw_tag.trim().trim_start_matches('#').to_lowercase();
        if tag.is_empty() {
            continue;
        }
        let tag_tokens = normalized_tokens(&tag);
        let tag_plain = plain_words(&tag);
        let tag_phrase = contains_phrase(prompt_plain, &tag_plain) && tag_plain.contains(' ');
        for token in &prompt_unique {
            if token.raw == tag || exact_token_match(&tag_tokens, token) {
                score += 50;
                reasons.insert(format!("tag:{tag}"));
            } else if substring_contains(&tag_plain, &token.raw) {
                score += 25;
                reasons.insert(format!("tag:{tag}"));
            } else if synonym_token_matches(&tag_tokens, token, &mut reasons) {
                score += 6;
            }
        }
        if tag_phrase && tag_plain.split(' ').count() >= 2 {
            score += 30;
            reasons.insert(format!("tag:{tag}"));
        }
    }

    // Description token overlaps.
    for token in &prompt_unique {
        if exact_token_match(&desc_tokens, token) {
            score += 10;
            reasons.insert(format!("description:{}", token.raw));
        } else if substring_contains(&desc_plain, &token.raw) {
            score += 5;
            reasons.insert(format!("description:{}", token.raw));
        } else if synonym_token_matches(&desc_tokens, token, &mut reasons) {
            score += 4;
        }
    }

    // Phrase bonus: adjacent prompt word pairs found in the description.
    for pair in prompt_tokens.windows(2) {
        let phrase = format!("{} {}", pair[0].raw, pair[1].raw);
        if contains_phrase(&desc_plain, &phrase) {
            score += 15;
            reasons.insert(format!("description:{phrase}"));
        }
    }

    (score, reasons.into_iter().collect())
}

pub fn rank(assets: &[Asset], prompt: &str, kind: Option<Kind>, limit: usize) -> Vec<Suggestion> {
    if limit == 0 {
        return Vec::new();
    }

    let prompt_tokens = normalized_tokens(prompt);
    if prompt_tokens.is_empty() {
        return Vec::new();
    }
    let prompt_plain = plain_words(prompt);

    let mut suggestions: Vec<Suggestion> = assets
        .iter()
        .enumerate()
        .filter(|(_, asset)| kind.is_none_or(|k| asset.kind == k))
        .filter_map(|(index, asset)| {
            let (score, matched) = score_asset(asset, &prompt_tokens, &prompt_plain);
            if score > 0 {
                Some(Suggestion {
                    index,
                    score,
                    matched,
                })
            } else {
                None
            }
        })
        .collect();

    suggestions.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| {
                assets[a.index]
                    .name
                    .to_lowercase()
                    .cmp(&assets[b.index].name.to_lowercase())
            })
            .then_with(|| assets[a.index].name.cmp(&assets[b.index].name))
            .then_with(|| {
                assets[a.index]
                    .path
                    .to_string_lossy()
                    .cmp(&assets[b.index].path.to_string_lossy())
            })
    });

    suggestions.truncate(limit);
    suggestions
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    fn asset(name: &str, kind: Kind, tags: &[&str], description: &str) -> Asset {
        Asset {
            path: PathBuf::from(format!("/skills/{name}/SKILL.md")),
            kind,
            source: "skill".into(),
            name: name.into(),
            description: description.into(),
            tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
            fields: BTreeMap::new(),
            body: String::new(),
            modified: None,
            size: None,
            fingerprint: 0,
        }
    }

    #[test]
    fn exact_name_and_trigger_match() {
        let assets = vec![
            asset("pdf", Kind::Skill, &[], "Work with PDFs."),
            asset("convert", Kind::Skill, &["pdf"], "Convert files."),
        ];

        let ranked = rank(&assets, "summarize this pdf document", None, 10);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].index, 0);
        assert!(ranked[0].matched.contains(&"name:pdf".to_string()));
        assert!(ranked[0].score > ranked[1].score);
        assert!(ranked[1].matched.contains(&"tag:pdf".to_string()));
    }

    #[test]
    fn tag_only_match() {
        let assets = vec![
            asset("writer", Kind::Skill, &["convert"], "Write prose."),
            asset("unrelated", Kind::Skill, &["audio"], "Mix sound."),
        ];

        let ranked = rank(&assets, "convert this", None, 10);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].index, 0);
        assert!(ranked[0].matched.contains(&"tag:convert".to_string()));
    }

    #[test]
    fn description_overlap() {
        let assets = vec![
            asset("alpha", Kind::Skill, &[], "Review pull requests carefully."),
            asset("beta", Kind::Skill, &[], "Manage databases."),
        ];

        let ranked = rank(&assets, "review my pull request", None, 10);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].index, 0);
        assert!(ranked[0].matched.iter().any(|r| r == "description:review"));
        assert!(
            ranked[0]
                .matched
                .iter()
                .any(|r| r.starts_with("description:"))
        );
    }

    #[test]
    fn kind_filter() {
        let assets = vec![
            asset("pdf", Kind::Skill, &[], "PDF tools."),
            asset("pdf", Kind::Command, &[], "PDF command."),
        ];

        let ranked = rank(&assets, "pdf", Some(Kind::Command), 10);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].index, 1);

        let skills = rank(&assets, "pdf", Some(Kind::Skill), 10);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].index, 0);
    }

    #[test]
    fn no_match_returns_empty() {
        let assets = vec![asset("pdf", Kind::Skill, &["convert"], "PDF tools.")];
        assert!(rank(&assets, "zzzyyyxxx", None, 10).is_empty());
        // Prompt made only of stopwords and one-char tokens.
        assert!(rank(&assets, "the a I", None, 10).is_empty());
        // Empty prompt.
        assert!(rank(&assets, "", None, 10).is_empty());
    }

    #[test]
    fn deterministic_tie_break() {
        let assets = vec![
            asset("zebra", Kind::Skill, &["shared"], "shared"),
            asset("alpha", Kind::Skill, &["shared"], "shared"),
            asset("mid", Kind::Skill, &["shared"], "shared"),
        ];

        let ranked = rank(&assets, "shared", None, 10);
        let indices: Vec<usize> = ranked.iter().map(|s| s.index).collect();
        assert_eq!(indices, vec![1, 2, 0]);

        // Equal scores must be sorted by name ascending.
        for pair in ranked.windows(2) {
            assert_eq!(pair[0].score, pair[1].score);
            assert!(assets[pair[0].index].name < assets[pair[1].index].name);
        }
    }

    #[test]
    fn limit_truncates_and_zero_returns_empty() {
        let assets = vec![
            asset("pdf", Kind::Skill, &[], "PDF."),
            asset("pdf-two", Kind::Skill, &[], "PDF."),
            asset("pdf-three", Kind::Skill, &[], "PDF."),
        ];

        let ranked = rank(&assets, "pdf", None, 2);
        assert_eq!(ranked.len(), 2);
        assert!(rank(&assets, "pdf", None, 0).is_empty());
    }

    #[test]
    fn matched_reasons_are_sorted_and_deduped() {
        let assets = vec![asset(
            "pdf",
            Kind::Skill,
            &["convert"],
            "PDF conversion tools.",
        )];
        let ranked = rank(&assets, "pdf convert", None, 10);
        assert_eq!(ranked.len(), 1);
        let reasons = &ranked[0].matched;
        let mut sorted = reasons.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(reasons, &sorted);
        assert!(!reasons.is_empty());
    }

    #[test]
    fn synonym_only_match_scores_below_exact() {
        let assets = vec![
            asset("generate", Kind::Skill, &[], "Unrelated helper."),
            asset("create", Kind::Skill, &[], "Unrelated helper."),
        ];

        let ranked = rank(&assets, "create", None, 10);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].index, 1);
        assert_eq!(ranked[1].index, 0);
        assert!(ranked[0].score > ranked[1].score);
        assert!(ranked[0].matched.contains(&"name:create".to_string()));
        assert!(
            ranked[1]
                .matched
                .contains(&"synonym:create~generate".to_string())
        );
    }

    #[test]
    fn plural_and_gerund_normalization_matches() {
        let assets = vec![asset("convert", Kind::Skill, &["document"], "Image tools.")];

        let ranked = rank(&assets, "converting documents images", None, 10);
        assert_eq!(ranked.len(), 1);
        assert!(ranked[0].matched.contains(&"name:converting".to_string()));
        assert!(ranked[0].matched.contains(&"tag:document".to_string()));
        assert!(
            ranked[0]
                .matched
                .contains(&"description:images".to_string())
        );
    }

    #[test]
    fn unrelated_prompt_does_not_match_synonyms() {
        let assets = vec![
            asset("generate", Kind::Skill, &["create"], "Build images."),
            asset("convert", Kind::Skill, &["document"], "Transform files."),
        ];

        assert!(rank(&assets, "bake sourdough bread", None, 10).is_empty());
    }

    #[test]
    fn synonym_reasons_are_deterministic() {
        let assets = vec![asset("generate", Kind::Skill, &[], "Build create helpers.")];

        let first = rank(&assets, "create generate", None, 10);
        let second = rank(&assets, "create generate", None, 10);
        assert_eq!(first, second);
        assert_eq!(first.len(), 1);
        let reasons = &first[0].matched;
        let mut sorted = reasons.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(reasons, &sorted);
        assert!(reasons.iter().any(|reason| reason.starts_with("synonym:")));
    }

    #[test]
    fn synonym_matches_respect_kind_and_limit() {
        let assets = vec![
            asset("generate", Kind::Skill, &[], "Unrelated helper."),
            asset("build", Kind::Skill, &[], "Unrelated helper."),
            asset("create", Kind::Command, &[], "Unrelated helper."),
        ];

        let ranked = rank(&assets, "create", Some(Kind::Skill), 1);
        assert_eq!(ranked.len(), 1);
        assert_eq!(assets[ranked[0].index].kind, Kind::Skill);
        assert!(
            ranked[0]
                .matched
                .iter()
                .any(|reason| reason.starts_with("synonym:create~"))
        );

        assert!(rank(&assets, "create", Some(Kind::Skill), 0).is_empty());
    }
}

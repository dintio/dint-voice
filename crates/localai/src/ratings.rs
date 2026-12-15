//! How well the local chat models do each AI task, from the public LMArena
//! text leaderboard (people vote on answers side by side; higher is better).
//!
//! The leaderboard is published as the `lmarena-ai/leaderboard-dataset`
//! dataset on Hugging Face. We read the open-weight rows of one category per
//! task through the Hugging Face datasets server (no account needed), match
//! them to our models by name and cache the result in `<root>/ratings.json`,
//! refreshed together with the model list (daily).
//!
//! Task → category ([`TASK_CATEGORIES`]):
//! * cleanup: "Writing, literature and language" (rewriting text well);
//! * autocorrect: "Instruction following" (change only what was asked);
//! * summary: "Longer query" (long input, like a meeting transcript).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Hugging Face datasets server (public, no account).
pub const DATASETS_SERVER: &str = "https://datasets-server.huggingface.co";
pub const DATASET: &str = "lmarena-ai/leaderboard-dataset";
/// Human-readable source, shown under the ratings.
pub const SOURCE: &str = "LMArena text leaderboard";
pub const SOURCE_URL: &str = "https://lmarena.ai/leaderboard/text";
/// AI task → leaderboard category.
pub const TASK_CATEGORIES: [(&str, &str); 3] = [
    ("cleanup", "industry_writing_and_literature_and_language"),
    ("autocorrect", "instruction_following"),
    ("summary", "longer_query"),
];
/// Ratings are fetched again when older than this.
pub const MAX_AGE_SECS: u64 = 24 * 3600;
const CACHE_FILE: &str = "ratings.json";
const PAGE: u32 = 100;
/// Pages per category at most (a category has a few hundred open models).
const MAX_PAGES: u32 = 10;
/// A cold query on the datasets server can take close to a minute.
const TIMEOUT: Duration = Duration::from_secs(60);
/// A whole fetch gives up after this long (it runs in the background).
const DEADLINE: Duration = Duration::from_secs(300);
/// Name words that only say "chat/instruct build" and differ per publisher.
const NOISE: [&str; 5] = ["it", "instruct", "chat", "hf", "gguf"];

/// One model's place in one category.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rating {
    /// Leaderboard score (Elo-like, ~1000–1500).
    pub score: f64,
    /// Place among the open-weight models of this category (1 = best).
    pub rank: u32,
    /// Open-weight models in this category.
    pub of: u32,
    pub votes: u64,
    /// Name on the leaderboard.
    pub name: String,
}

/// The cached ratings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Ratings {
    /// Unix seconds of the fetch.
    pub fetched_at: u64,
    /// Leaderboard publish date (`2026-11-22`).
    pub published: String,
    /// Category → model key ([`model_key`]) → rating.
    pub categories: BTreeMap<String, BTreeMap<String, Rating>>,
}

impl Ratings {
    pub fn is_stale(&self, now: u64) -> bool {
        self.fetched_at > now || now - self.fetched_at >= MAX_AGE_SECS
    }

    /// Ratings of the model called `name` (or `id`), per task in
    /// [`TASK_CATEGORIES`] order; tasks without a rating are left out.
    pub fn for_model(&self, name: &str, id: &str) -> Vec<(&'static str, Rating)> {
        let keys = [model_key(name), model_key(id)];
        TASK_CATEGORIES
            .iter()
            .filter_map(|(task, cat)| {
                let c = self.categories.get(*cat)?;
                keys.iter().find_map(|k| c.get(k)).map(|r| (*task, r.clone()))
            })
            .collect()
    }
}

/// Name → match key: lower case, words without "instruct"/"it"/…, joined.
/// `gemma-4-26B-A4B-it` and `Gemma 4 26B A4B` both give `gemma426ba4b`.
pub fn model_key(name: &str) -> String {
    name.to_ascii_lowercase()
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
        .filter(|w| !w.is_empty() && !NOISE.contains(w))
        .collect()
}

pub fn cache_path(root: &Path) -> PathBuf {
    root.join(CACHE_FILE)
}

pub fn load(root: &Path) -> Option<Ratings> {
    serde_json::from_str(&std::fs::read_to_string(cache_path(root)).ok()?).ok()
}

pub fn save(root: &Path, r: &Ratings) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    let path = cache_path(root);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(r).map_err(std::io::Error::other)?)?;
    std::fs::rename(tmp, path)
}

/// Rows of one category (datasets-server `rows[].row`) → ratings by model key.
/// Places are counted among these rows (open-weight models); when two
/// leaderboard names give the same key, the one with more votes wins.
pub fn rank_rows(rows: &[Value]) -> BTreeMap<String, Rating> {
    let mut scored: Vec<(String, f64, u64)> = rows
        .iter()
        .filter_map(|r| {
            let name = r.get("model_name")?.as_str()?.trim();
            let score = r.get("rating")?.as_f64().filter(|s| s.is_finite())?;
            let votes = r.get("vote_count").and_then(Value::as_f64).unwrap_or(0.0).max(0.0) as u64;
            (!name.is_empty()).then(|| (name.to_owned(), score, votes))
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    let of = scored.len() as u32;
    let mut out: BTreeMap<String, Rating> = BTreeMap::new();
    for (name, score, votes) in &scored {
        let rank = 1 + scored.iter().filter(|o| o.1 > *score).count() as u32;
        let r = Rating { score: *score, rank, of, votes: *votes, name: name.clone() };
        let key = model_key(name);
        if out.get(&key).is_none_or(|o| o.votes < r.votes) {
            out.insert(key, r);
        }
    }
    out
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(TIMEOUT))
        .user_agent(concat!("dint-voice/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// One page of open-weight rows of `category`.
fn page(agent: &ureq::Agent, base_url: &str, category: &str, offset: u32) -> Result<Value, String> {
    let filter = format!("\"license\"<>'Proprietary' AND \"category\"='{category}'");
    let mut resp = agent
        .get(format!("{base_url}/filter"))
        .query("dataset", DATASET)
        .query("config", "text")
        .query("split", "latest")
        .query("where", filter)
        .query("offset", offset.to_string())
        .query("length", PAGE.to_string())
        .header("Accept", "application/json")
        .call()
        .map_err(|e| format!("{e}"))?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(format!("the leaderboard answered HTTP {status}"));
    }
    let text =
        resp.body_mut().with_config().limit(8 * 1024 * 1024).read_to_string().map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("unexpected leaderboard answer: {e}"))
}

/// Fetch every task's category from `base_url` (normally [`DATASETS_SERVER`]).
pub fn fetch(base_url: &str, now: u64) -> Result<Ratings, String> {
    let base_url = base_url.trim_end_matches('/');
    let agent = agent();
    let started = std::time::Instant::now();
    let mut out = Ratings { fetched_at: now, ..Default::default() };
    for (_, category) in TASK_CATEGORIES {
        let mut rows: Vec<Value> = Vec::new();
        for p in 0..MAX_PAGES {
            if started.elapsed() > DEADLINE {
                return Err("the leaderboard is too slow; try again later".into());
            }
            // One retry: a cold query may time out and then answer fast.
            let v = page(&agent, base_url, category, p * PAGE)
                .or_else(|_| page(&agent, base_url, category, p * PAGE))?;
            let got: Vec<Value> = v
                .get("rows")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|r| r.get("row").cloned()).collect())
                .unwrap_or_default();
            let n = got.len() as u32;
            rows.extend(got);
            // Without a total, read on until a page is not full.
            let total = v.get("num_rows_total").and_then(Value::as_u64);
            if n < PAGE || total.is_some_and(|t| u64::from((p + 1) * PAGE) >= t) {
                break;
            }
        }
        if out.published.is_empty()
            && let Some(d) = rows.iter().find_map(|r| r.get("leaderboard_publish_date")?.as_str())
        {
            out.published = d.chars().take(10).collect();
        }
        if rows.is_empty() {
            tracing::warn!(category, "the leaderboard has no open models in this category");
        }
        out.categories.insert(category.to_owned(), rank_rows(&rows));
    }
    if out.categories.values().all(BTreeMap::is_empty) {
        return Err("the leaderboard listed no open models".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(name: &str, rating: f64, votes: f64, cat: &str) -> Value {
        json!({"model_name": name, "license": "Apache 2.0", "rating": rating, "vote_count": votes,
               "category": cat, "leaderboard_publish_date": "2026-11-22"})
    }

    #[test]
    fn names_from_hugging_face_and_the_leaderboard_match() {
        for (hf, arena) in [
            ("gemma-4-26B-A4B-it", "Gemma 4 26B A4B"),
            ("Inkling-2-Mini", "Inkling 2 Mini"),
            ("Qwen3.8-27B", "Qwen3.8-27B"),
            ("Qwen3.5 9B", "Qwen3.5-9B"),
            ("Llama 3.2 3B", "Llama 3.2 3B Instruct"),
            ("gemma-3-12b-it", "Gemma 3 12B IT"),
            ("gpt-oss-20b", "gpt-oss-20b"),
        ] {
            assert_eq!(model_key(hf), model_key(arena), "{hf} vs {arena}");
        }
        // Different sizes / versions stay apart.
        assert_ne!(model_key("Qwen3.5-27B"), model_key("Qwen3.8-27B"));
        assert_ne!(model_key("Gemma 4 26B A4B"), model_key("Gemma 4 31B"));
        assert_ne!(model_key("Qwen3-4B-Instruct-2507"), model_key("Qwen3-30B-A3B-Instruct (2507)"));
    }

    #[test]
    fn rows_are_ranked_among_open_models_and_matched_per_task() {
        let cat = "instruction_following";
        let rows = vec![
            row("Big 400B", 1480.0, 9000.0, cat),
            row("Gemma 4 26B A4B", 1434.4, 6000.0, cat),
            row("Qwen3.8-27B", 1437.7, 37000.0, cat),
            // Same key, fewer votes: ignored.
            row("Qwen3.8 27B", 1300.0, 10.0, cat),
            json!({"model_name": "broken"}),
        ];
        let ranked = rank_rows(&rows);
        let q = &ranked["qwen3.827b"];
        assert_eq!((q.rank, q.of, q.votes), (2, 4, 37000));
        assert_eq!(q.name, "Qwen3.8-27B");
        assert_eq!(ranked["gemma426ba4b"].rank, 3);

        let mut r = Ratings { fetched_at: 5, ..Default::default() };
        r.categories.insert(cat.into(), ranked);
        let got = r.for_model("gemma-4-26B-A4B-it", "gemma-4-26b-a4b-it");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, "autocorrect");
        assert_eq!(got[0].1.rank, 3);
        assert!(r.for_model("Qwen3.5 4B", "qwen3.5-4b").is_empty(), "not on the leaderboard");
        assert!(!r.is_stale(5 + MAX_AGE_SECS - 1));
        assert!(r.is_stale(5 + MAX_AGE_SECS));
        assert!(r.is_stale(1), "fetched in the future");
    }

    #[test]
    fn fetch_reads_each_category_page_by_page() {
        use dint_net::testing::{MockServer, Reply};
        let page = |rows: Vec<Value>, total: u64| {
            let rows: Vec<Value> = rows.into_iter().map(|r| json!({"row_idx": 0, "row": r})).collect();
            Reply::json(200, &json!({"rows": rows, "num_rows_total": total}).to_string())
        };
        let full: Vec<Value> =
            (0..PAGE).map(|i| row(&format!("M{i}"), 1000.0 + f64::from(i), 1.0, "x")).collect();
        let srv = MockServer::start(vec![
            // A failed page is asked once more.
            Reply::new(504, "cold"),
            // cleanup: two pages
            page(full, 101),
            page(vec![row("Inkling 2 Mini", 1343.7, 1793.0, "x")], 101),
            // autocorrect, summary: one page each
            page(vec![row("Qwen3.8-27B", 1433.0, 9.0, "y")], 1),
            page(vec![], 0),
        ]);
        let r = fetch(&srv.base(), 42).unwrap();
        assert_eq!(r.fetched_at, 42);
        assert_eq!(r.published, "2026-11-22");
        let ink = &r.categories["industry_writing_and_literature_and_language"]["inkling2mini"];
        assert_eq!((ink.rank, ink.of), (1, 101), "best of both pages");
        assert_eq!(r.categories["industry_writing_and_literature_and_language"]["m99"].rank, 2);
        assert_eq!(r.categories["instruction_following"]["qwen3.827b"].rank, 1);
        assert!(r.categories["longer_query"].is_empty());

        let reqs = srv.requests();
        assert_eq!(reqs.len(), 5);
        assert_eq!(reqs[0].path, reqs[1].path, "retried");
        let reqs = &reqs[1..];
        assert!(
            reqs[0].path.starts_with("/filter?dataset=lmarena-ai%2Fleaderboard-dataset"),
            "{}",
            reqs[0].path
        );
        assert!(reqs[0].path.contains("Proprietary"), "{}", reqs[0].path);
        assert!(reqs[0].path.contains("industry_writing_and_literature_and_language"));
        assert!(reqs[1].path.contains("offset=100"), "{}", reqs[1].path);
        assert!(reqs[2].path.contains("instruction_following"));

        let down = MockServer::start(vec![Reply::new(500, "down")]);
        assert!(fetch(&down.base(), 1).unwrap_err().contains("HTTP 500"));
        let empty = MockServer::start(vec![page(vec![], 0)]);
        assert!(fetch(&empty.base(), 1).is_err(), "nothing listed");
    }

    #[test]
    fn pages_are_read_until_one_is_not_full_when_the_total_is_missing() {
        use dint_net::testing::{MockServer, Reply};
        let page = |n: u32| {
            let rows: Vec<Value> =
                (0..n).map(|i| json!({"row": row(&format!("M{i}"), 1000.0, 1.0, "x")})).collect();
            Reply::json(200, &json!({ "rows": rows }).to_string())
        };
        let srv = MockServer::start(vec![page(PAGE), page(PAGE), page(3), page(1), page(1)]);
        let r = fetch(&srv.base(), 1).unwrap();
        // 3 pages for cleanup, then one each.
        assert_eq!(srv.requests().len(), 5);
        let c = &r.categories["industry_writing_and_literature_and_language"];
        assert_eq!(c["m0"].of, 2 * PAGE + 3);
    }

    #[test]
    fn cache_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).is_none());
        let mut r = Ratings { fetched_at: 9, published: "2026-11-22".into(), ..Default::default() };
        r.categories.insert("longer_query".into(), rank_rows(&[row("A 1B", 1200.0, 3.0, "longer_query")]));
        save(dir.path(), &r).unwrap();
        assert_eq!(load(dir.path()), Some(r));
    }
}

#[cfg(test)]
mod live {
    /// Real request: `cargo test -p dint-localai ratings::live -- --ignored --nocapture`.
    #[test]
    #[ignore = "network"]
    fn fetches_the_real_leaderboard() {
        let r = super::fetch(super::DATASETS_SERVER, 1).unwrap();
        println!("published {}", r.published);
        for name in ["Qwen3.8-27B", "Inkling-2-Mini", "gemma-4-26B-A4B-it", "gpt-oss-20b", "Qwen3.5 9B"] {
            println!("{name}: {:?}", r.for_model(name, ""));
        }
        assert!(r.categories.values().all(|c| c.len() > 50));
    }
}

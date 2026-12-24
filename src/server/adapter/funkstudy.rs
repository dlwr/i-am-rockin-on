use crate::domain::recommendation::NewRecommendation;
use crate::server::adapter::source::{CandidateRef, MediaSource};
use crate::server::error::{AppError, AppResult};
use crate::server::scrape_log::ScrapeLog;
use async_trait::async_trait;
use chrono::{NaiveDate, Utc};
use regex::Regex;
use reqwest::Client;
use serde::Deserialize;
use std::sync::LazyLock;
use std::time::Duration;

const DEFAULT_BASE_URL: &str = "https://api.x.com";

static SPOTIFY_ALBUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"https?://open\.spotify\.com/album/[A-Za-z0-9]+").unwrap());

pub struct FunkstudyAdapter {
    client: Client,
    base_url: String,
    bearer_token: String,
    screen_name: String,
    backfill_days: i64,
    /// 取り込む `#yetanother…study` 系ハッシュタグ（`#` 抜き）。 複数なら OR 検索。
    hashtags: Vec<String>,
    /// 429 バックオフの基準。 search/all は 1 リクエスト/秒の制限がある。
    /// exponential backoff (base, 2x, 4x) でしのぐ。
    retry_base: Duration,
    max_retries: u32,
    /// 増分取得アンカー。 配線されていれば前回成功時点まで検索窓を縮める。
    /// 手動リペア（bin/scrape）では配線せず、 env の backfill_days がそのまま効く。
    scrape_log: Option<std::sync::Arc<ScrapeLog>>,
}

/// 1 回の検索で辿るページ数の上限。 1 ページ最大 100 件なので通常は 1 ページで終わる。
const MAX_SEARCH_PAGES: u32 = 10;

impl FunkstudyAdapter {
    pub fn new(bearer_token: String, screen_name: String, backfill_days: i64) -> Self {
        Self {
            client: Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap(),
            base_url: DEFAULT_BASE_URL.into(),
            bearer_token,
            screen_name,
            backfill_days,
            hashtags: vec![
                "yetanotherfunkstudy".into(),
                "yetanotherbachstudy".into(),
                "FUNKStudy".into(),
            ],
            retry_base: Duration::from_secs(3),
            max_retries: 3,
            scrape_log: None,
        }
    }

    /// 増分取得アンカーを配線する。 スケジューラ経路（main.rs）専用。
    pub fn with_scrape_log(mut self, log: std::sync::Arc<ScrapeLog>) -> Self {
        self.scrape_log = Some(log);
        self
    }

    pub fn with_base_url(mut self, base_url: String) -> Self {
        self.base_url = base_url;
        self
    }

    /// 取り込むハッシュタグ集合を差し替える（`#` 抜きの語）。 空 Vec は無視して既定を保つ。
    pub fn with_hashtags(mut self, hashtags: Vec<String>) -> Self {
        if !hashtags.is_empty() {
            self.hashtags = hashtags;
        }
        self
    }

    /// テスト用に 429 バックオフ間隔を短縮する。
    #[cfg(test)]
    pub fn with_retry_base(mut self, retry_base: Duration) -> Self {
        self.retry_base = retry_base;
        self
    }

    /// 全期間検索。 recent search は 7 日分しか遡れず、 増分窓（8 日）にも足りない。
    /// 空や短いページでも続きがありうるので、 終端は next_token の有無だけで判定する。
    async fn search(&self, query: &str, since: NaiveDate) -> AppResult<Vec<Post>> {
        let start_time = since.format("%Y-%m-%dT00:00:00Z").to_string();
        let mut posts = Vec::new();
        let mut next_token: Option<String> = None;
        for _ in 0..MAX_SEARCH_PAGES {
            let mut params = vec![
                ("query", query),
                ("start_time", start_time.as_str()),
                ("max_results", "100"),
                ("post.fields", "created_at,entities"),
            ];
            if let Some(token) = &next_token {
                params.push(("next_token", token));
            }
            let page = self.search_page(&params).await?;
            posts.extend(page.data);
            next_token = page.meta.next_token;
            if next_token.is_none() {
                return Ok(posts);
            }
        }
        tracing::warn!(
            query,
            count = posts.len(),
            "X API search hit the page limit; older posts are not fetched"
        );
        Ok(posts)
    }

    /// 429 は exponential backoff で max_retries 回までリトライする。 それ以外の
    /// ステータスは error_for_status に委ねる (呼び出し側で transient 判定)。
    async fn search_page(&self, params: &[(&str, &str)]) -> AppResult<SearchResponse> {
        let url = format!("{}/2/tweets/search/all", self.base_url);
        let mut attempt = 0u32;
        loop {
            let resp = self
                .client
                .get(&url)
                .bearer_auth(&self.bearer_token)
                .query(params)
                .send()
                .await?;
            if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS && attempt < self.max_retries
            {
                let wait = self.retry_base * 2u32.pow(attempt);
                tracing::info!(
                    attempt,
                    wait_ms = wait.as_millis() as u64,
                    url,
                    "X API 429; backing off and retrying"
                );
                tokio::time::sleep(wait).await;
                attempt += 1;
                continue;
            }
            return Ok(resp.error_for_status()?.json().await?);
        }
    }
}

/// `text` に `#<tag>` が含まれる最初の設定タグを、 設定側の正準表記で返す。
/// `#` アンカー + case-insensitive 一致。 `#` を前置することで `#funkstudy` が
/// `#yetanotherfunkstudy` に誤マッチしない（直前が `#` でないと一致しないため）。
fn match_configured_hashtag(text: &str, configured: &[String]) -> Option<String> {
    let lower = text.to_lowercase();
    configured
        .iter()
        .find(|tag| lower.contains(&format!("#{}", tag.to_lowercase())))
        .cloned()
}

/// 増分取得のマージン。 前回成功時点より前のポストでも、 Spotify 返信がまだ付かず
/// Retryable で保留中の候補がある。 返信ラグを吸収するため成功時点から 7 日遡って
/// 検索窓に入れ続ける（= 返信が 7 日以上付かない候補はここで諦める）。
const RESCAN_MARGIN_DAYS: i64 = 7;

/// 検索窓の開始日を決める。 前回成功アンカーがあれば
/// 「アンカー − マージン」まで縮めてクレジット消費を抑え、 無ければ（または
/// アンカーが古すぎれば）backfill_days を上限とする従来の窓に落とす。
fn compute_since(today: NaiveDate, last_success: Option<NaiveDate>, backfill_days: i64) -> NaiveDate {
    let floor = today - chrono::Duration::days(backfill_days);
    match last_success {
        Some(anchor) => (anchor - chrono::Duration::days(RESCAN_MARGIN_DAYS)).max(floor),
        None => floor,
    }
}

/// 候補検索のクエリを組む。 ハッシュタグが複数なら
/// `(#a OR #b)` で OR 検索する（funk / bach 等を 1 ソースでまとめて拾う）。
fn build_query(screen_name: &str, hashtags: &[String]) -> String {
    let clause = match hashtags {
        [one] => format!("#{one}"),
        many => {
            let joined = many
                .iter()
                .map(|h| format!("#{h}"))
                .collect::<Vec<_>>()
                .join(" OR ");
            format!("({joined})")
        }
    };
    format!("from:{screen_name} {clause} -is:retweet")
}

/// X API の `created_at`（例: "2026-05-30T12:00:00.000Z"）を JST 日付に変換する。
fn created_at_to_jst_date(s: &str) -> Option<NaiveDate> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| (dt.with_timezone(&Utc) + chrono::Duration::hours(9)).date_naive())
}

/// テキスト/URL 群から最初の Spotify album URL を取り出す。
fn first_spotify_album_url(candidates: &[String]) -> Option<String> {
    candidates
        .iter()
        .find_map(|s| SPOTIFY_ALBUM_RE.find(s).map(|m| m.as_str().to_string()))
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    /// 0 件のときはキーごと省略される。
    #[serde(default)]
    data: Vec<Post>,
    meta: SearchMeta,
}

#[derive(Debug, Deserialize)]
struct SearchMeta {
    next_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Post {
    id: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    created_at: String,
    entities: Option<Entities>,
}

#[derive(Debug, Deserialize)]
struct Entities {
    urls: Option<Vec<UrlEntity>>,
}

#[derive(Debug, Deserialize)]
struct UrlEntity {
    expanded_url: Option<String>,
}

#[async_trait]
impl MediaSource for FunkstudyAdapter {
    fn id(&self) -> &'static str {
        "funkstudy"
    }

    async fn list_candidates(&self) -> AppResult<Vec<CandidateRef>> {
        let last_success = match &self.scrape_log {
            Some(log) => match log.last_success_at(self.id()).await {
                Ok(v) => v.map(|dt| dt.date_naive()),
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "failed to read last success anchor; falling back to full backfill window"
                    );
                    None
                }
            },
            None => None,
        };
        let since = compute_since(Utc::now().date_naive(), last_success, self.backfill_days);
        let query = build_query(&self.screen_name, &self.hashtags);
        let posts = self.search(&query, since).await?;
        Ok(posts
            .into_iter()
            .map(|p| CandidateRef {
                source_url: format!("https://x.com/{}/status/{}", self.screen_name, p.id),
                source_id_override: match_configured_hashtag(&p.text, &self.hashtags),
                source_external_id: p.id,
            })
            .collect())
    }

    async fn fetch_and_extract(
        &self,
        candidate: &CandidateRef,
    ) -> AppResult<Option<NewRecommendation>> {
        let query = format!(
            "in_reply_to_tweet_id:{} from:{}",
            candidate.source_external_id, self.screen_name
        );
        // start_time を省くと直近 30 日に限られるので、 候補の検索窓の上限に揃える。
        let since = compute_since(Utc::now().date_naive(), None, self.backfill_days);

        for reply in self.search(&query, since).await? {
            let mut urls: Vec<String> = reply
                .entities
                .and_then(|e| e.urls)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|u| u.expanded_url)
                .collect();
            urls.push(reply.text);
            if let Some(album_url) = first_spotify_album_url(&urls) {
                let featured_at = created_at_to_jst_date(&reply.created_at)
                    .unwrap_or_else(|| (Utc::now() + chrono::Duration::hours(9)).date_naive());
                return Ok(Some(NewRecommendation {
                    source_id: candidate
                        .source_id_override
                        .clone()
                        .unwrap_or_else(|| "funkstudy".to_string()),
                    source_url: candidate.source_url.clone(),
                    source_external_id: candidate.source_external_id.clone(),
                    featured_at,
                    artist_name: String::new(),
                    album_name: None,
                    track_name: None,
                    spotify_url: Some(album_url),
                    spotify_image_url: None,
                    youtube_url: None,
                }));
            }
        }

        // 本体は見つかったが Spotify 返信がまだ無い。 transient として次回リトライさせる
        // （None だと mark_scraped されて後追い返信を永久に取り逃す）。
        Err(AppError::Retryable(format!(
            "spotify album reply not found for tweet {}",
            candidate.source_external_id
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("tests/fixtures/funkstudy/{name}")).unwrap()
    }

    #[test]
    fn created_at_parses_to_jst_date() {
        // 2026-05-30 23:30 UTC は JST で 2026-05-31
        let d = created_at_to_jst_date("2026-05-30T23:30:00.000Z").unwrap();
        assert_eq!(d, NaiveDate::from_ymd_opt(2026, 5, 31).unwrap());
    }

    #[test]
    fn compute_since_falls_back_to_backfill_window_without_anchor() {
        let today = NaiveDate::from_ymd_opt(2026, 7, 16).unwrap();
        assert_eq!(
            compute_since(today, None, 30),
            NaiveDate::from_ymd_opt(2026, 6, 16).unwrap()
        );
    }

    #[test]
    fn compute_since_uses_anchor_minus_margin_when_recent() {
        let today = NaiveDate::from_ymd_opt(2026, 7, 16).unwrap();
        let anchor = NaiveDate::from_ymd_opt(2026, 7, 15).unwrap();
        // 昨日成功していれば 7 日マージンだけ遡る（30 日ではなく）
        assert_eq!(
            compute_since(today, Some(anchor), 30),
            NaiveDate::from_ymd_opt(2026, 7, 8).unwrap()
        );
    }

    #[test]
    fn compute_since_never_widens_beyond_backfill_days() {
        let today = NaiveDate::from_ymd_opt(2026, 7, 16).unwrap();
        let anchor = NaiveDate::from_ymd_opt(2026, 4, 1).unwrap();
        // アンカーが古すぎても窓は backfill_days で頭打ち（コスト上限）
        assert_eq!(
            compute_since(today, Some(anchor), 30),
            NaiveDate::from_ymd_opt(2026, 6, 16).unwrap()
        );
    }

    #[test]
    fn build_query_with_single_hashtag() {
        assert_eq!(
            build_query("taizooo", &["yetanotherfunkstudy".into()]),
            "from:taizooo #yetanotherfunkstudy -is:retweet"
        );
    }

    #[test]
    fn build_query_joins_multiple_hashtags_with_or() {
        assert_eq!(
            build_query(
                "taizooo",
                &[
                    "yetanotherfunkstudy".into(),
                    "yetanotherbachstudy".into(),
                    "FUNKStudy".into()
                ]
            ),
            "from:taizooo (#yetanotherfunkstudy OR #yetanotherbachstudy OR #FUNKStudy) -is:retweet"
        );
    }

    #[test]
    fn first_spotify_album_url_picks_album_links_only() {
        let urls = vec![
            "https://example.com".to_string(),
            "https://open.spotify.com/album/ABC?si=1".to_string(),
        ];
        assert_eq!(
            first_spotify_album_url(&urls),
            Some("https://open.spotify.com/album/ABC".to_string())
        );
        assert_eq!(
            first_spotify_album_url(&["https://open.spotify.com/track/Z".to_string()]),
            None
        );
    }

    #[tokio::test]
    async fn list_candidates_returns_funkstudy_posts() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/2/tweets/search/all"))
            .respond_with(ResponseTemplate::new(200).set_body_string(fixture("search.json")))
            .mount(&server)
            .await;

        let adapter = FunkstudyAdapter::new("key".into(), "taizooo".into(), 30)
            .with_base_url(server.uri());
        let cands = adapter.list_candidates().await.unwrap();
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].source_external_id, "1001");
        assert_eq!(cands[0].source_url, "https://x.com/taizooo/status/1001");
        assert_eq!(
            cands[0].source_id_override.as_deref(),
            Some("yetanotherfunkstudy"),
            "search.json の text '#yetanotherfunkstudy' から検出して載せる"
        );
    }

    // scrape_log を配線すると、 start_time が「前回成功 − マージン」まで縮まって
    // 検索 API に渡ること。 期待値以外は 404 になるので、 成功すれば
    // 縮んだ start_time で呼んだ証明になる。
    #[tokio::test]
    async fn list_candidates_narrows_since_with_scrape_log_anchor() {
        use crate::server::scrape_log::ScrapeLog;
        use sqlx::sqlite::SqlitePoolOptions;

        let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!().run(&pool).await.unwrap();
        let yesterday = Utc::now() - chrono::Duration::days(1);
        let finished_at = yesterday.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        sqlx::query(
            "INSERT INTO scrape_runs (source_id, status, finished_at) VALUES ('funkstudy', 'success', ?)",
        )
        .bind(&finished_at)
        .execute(&pool)
        .await
        .unwrap();

        let expected_start = (yesterday.date_naive() - chrono::Duration::days(7))
            .format("%Y-%m-%dT00:00:00Z")
            .to_string();

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/2/tweets/search/all"))
            .and(wiremock::matchers::query_param("start_time", expected_start.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_string(fixture("search.json")))
            .mount(&server)
            .await;

        let adapter = FunkstudyAdapter::new("key".into(), "taizooo".into(), 30)
            .with_base_url(server.uri())
            .with_hashtags(vec!["yetanotherfunkstudy".into()])
            .with_scrape_log(std::sync::Arc::new(ScrapeLog::new(pool)));
        let cands = adapter.list_candidates().await.unwrap();
        assert_eq!(cands.len(), 1);
    }

    #[tokio::test]
    async fn fetch_and_extract_pulls_spotify_from_self_reply() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/2/tweets/search/all"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(fixture("replies_with_spotify.json")),
            )
            .mount(&server)
            .await;

        let adapter = FunkstudyAdapter::new("key".into(), "taizooo".into(), 30)
            .with_base_url(server.uri());
        let cand = CandidateRef {
            source_external_id: "1001".into(),
            source_url: "https://x.com/taizooo/status/1001".into(),
            source_id_override: None,
        };
        let rec = adapter.fetch_and_extract(&cand).await.unwrap().unwrap();
        assert_eq!(
            rec.spotify_url.as_deref(),
            Some("https://open.spotify.com/album/4aawyAB9vmqN3uQ7FjRGTy")
        );
        assert_eq!(rec.source_external_id, "1001");
        assert_eq!(rec.featured_at, NaiveDate::from_ymd_opt(2026, 5, 31).unwrap());
        assert!(rec.artist_name.is_empty());
    }

    #[tokio::test]
    async fn list_candidates_is_empty_when_search_has_no_results() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/2/tweets/search/all"))
            .respond_with(ResponseTemplate::new(200).set_body_string(fixture("no_results.json")))
            .mount(&server)
            .await;

        let adapter =
            FunkstudyAdapter::new("key".into(), "taizooo".into(), 30).with_base_url(server.uri());
        assert!(adapter.list_candidates().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn list_candidates_follows_next_token_past_empty_page() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/2/tweets/search/all"))
            .and(wiremock::matchers::query_param("next_token", "page2"))
            .respond_with(ResponseTemplate::new(200).set_body_string(fixture("search.json")))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/2/tweets/search/all"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(r#"{"meta":{"result_count":0,"next_token":"page2"}}"#),
            )
            .with_priority(2)
            .mount(&server)
            .await;

        let adapter =
            FunkstudyAdapter::new("key".into(), "taizooo".into(), 30).with_base_url(server.uri());
        let cands = adapter.list_candidates().await.unwrap();
        assert_eq!(cands.len(), 1);
    }

    // 期待するリクエスト以外は 404 になるので、 成功すれば認証・クエリ・窓が正しい証明になる。
    #[tokio::test]
    async fn fetch_and_extract_searches_self_replies_within_backfill_window() {
        let expected_start = (Utc::now().date_naive() - chrono::Duration::days(45))
            .format("%Y-%m-%dT00:00:00Z")
            .to_string();
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/2/tweets/search/all"))
            .and(wiremock::matchers::header("Authorization", "Bearer key"))
            .and(wiremock::matchers::query_param(
                "query",
                "in_reply_to_tweet_id:1001 from:taizooo",
            ))
            .and(wiremock::matchers::query_param("start_time", expected_start.as_str()))
            .and(wiremock::matchers::query_param("post.fields", "created_at,entities"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(fixture("replies_with_spotify.json")),
            )
            .mount(&server)
            .await;

        let adapter =
            FunkstudyAdapter::new("key".into(), "taizooo".into(), 45).with_base_url(server.uri());
        let cand = CandidateRef {
            source_external_id: "1001".into(),
            source_url: "https://x.com/taizooo/status/1001".into(),
            source_id_override: None,
        };
        assert!(adapter.fetch_and_extract(&cand).await.unwrap().is_some());
    }

    // search/all は 1 リクエスト/秒の制限があり、 候補一覧の直後の返信検索が 429 になりうる。
    // backoff リトライで自力回復することを検証する。 1 度 429 → 2 度目で 200。
    #[tokio::test]
    async fn fetch_and_extract_retries_on_429() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/2/tweets/search/all"))
            .respond_with(ResponseTemplate::new(429))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/2/tweets/search/all"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(fixture("replies_with_spotify.json")),
            )
            .with_priority(2)
            .mount(&server)
            .await;

        let adapter = FunkstudyAdapter::new("key".into(), "taizooo".into(), 30)
            .with_base_url(server.uri())
            .with_retry_base(Duration::from_millis(1));
        let cand = CandidateRef {
            source_external_id: "1001".into(),
            source_url: "https://x.com/taizooo/status/1001".into(),
            source_id_override: None,
        };
        let rec = adapter.fetch_and_extract(&cand).await.unwrap().unwrap();
        assert_eq!(
            rec.spotify_url.as_deref(),
            Some("https://open.spotify.com/album/4aawyAB9vmqN3uQ7FjRGTy")
        );
    }

    #[tokio::test]
    async fn fetch_and_extract_errors_retryable_when_no_spotify_reply() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/2/tweets/search/all"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(fixture("no_results.json")),
            )
            .mount(&server)
            .await;

        let adapter = FunkstudyAdapter::new("key".into(), "taizooo".into(), 30)
            .with_base_url(server.uri());
        let cand = CandidateRef {
            source_external_id: "1001".into(),
            source_url: "https://x.com/taizooo/status/1001".into(),
            source_id_override: None,
        };
        let err = adapter.fetch_and_extract(&cand).await.unwrap_err();
        assert!(matches!(err, AppError::Retryable(_)));
    }

    #[tokio::test]
    async fn fetch_and_extract_uses_source_id_override_for_source_id() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/2/tweets/search/all"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(fixture("replies_with_spotify.json")),
            )
            .mount(&server)
            .await;

        let adapter = FunkstudyAdapter::new("key".into(), "taizooo".into(), 30)
            .with_base_url(server.uri());
        let cand = CandidateRef {
            source_external_id: "1001".into(),
            source_url: "https://x.com/taizooo/status/1001".into(),
            source_id_override: Some("yetanotherbachstudy".into()),
        };
        let rec = adapter.fetch_and_extract(&cand).await.unwrap().unwrap();
        assert_eq!(rec.source_id, "yetanotherbachstudy");
    }

    #[tokio::test]
    async fn fetch_and_extract_falls_back_to_funkstudy_when_override_is_none() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/2/tweets/search/all"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(fixture("replies_with_spotify.json")),
            )
            .mount(&server)
            .await;

        let adapter = FunkstudyAdapter::new("key".into(), "taizooo".into(), 30)
            .with_base_url(server.uri());
        let cand = CandidateRef {
            source_external_id: "1001".into(),
            source_url: "https://x.com/taizooo/status/1001".into(),
            source_id_override: None,
        };
        let rec = adapter.fetch_and_extract(&cand).await.unwrap().unwrap();
        assert_eq!(rec.source_id, "funkstudy");
    }

    #[test]
    fn match_configured_hashtag_returns_first_matching_in_config_order() {
        let cfg = vec![
            "yetanotherfunkstudy".to_string(),
            "yetanotherbachstudy".to_string(),
            "FUNKStudy".to_string(),
        ];
        assert_eq!(
            match_configured_hashtag("写真 #yetanotherfunkstudy", &cfg),
            Some("yetanotherfunkstudy".to_string())
        );
        assert_eq!(
            match_configured_hashtag("#yetanotherbachstudy なう", &cfg),
            Some("yetanotherbachstudy".to_string())
        );
    }

    #[test]
    fn match_configured_hashtag_normalizes_casing_to_config_form() {
        let cfg = vec!["FUNKStudy".to_string()];
        // 大文字小文字が違っても設定側の正準表記で返す
        assert_eq!(match_configured_hashtag("#FUNKStudy", &cfg), Some("FUNKStudy".to_string()));
        assert_eq!(match_configured_hashtag("#funkstudy", &cfg), Some("FUNKStudy".to_string()));
    }

    #[test]
    fn match_configured_hashtag_anchors_on_hash_so_funkstudy_does_not_match_inside_yetanother() {
        // "#funkstudy" は "#yetanotherfunkstudy" の部分文字列ではない（直前が '#' でなく 'r'）
        let cfg = vec!["FUNKStudy".to_string(), "yetanotherfunkstudy".to_string()];
        assert_eq!(
            match_configured_hashtag("#yetanotherfunkstudy", &cfg),
            Some("yetanotherfunkstudy".to_string())
        );
    }

    #[test]
    fn match_configured_hashtag_returns_none_when_absent() {
        let cfg = vec!["yetanotherfunkstudy".to_string()];
        assert_eq!(match_configured_hashtag("ただのツイート", &cfg), None);
    }
}
